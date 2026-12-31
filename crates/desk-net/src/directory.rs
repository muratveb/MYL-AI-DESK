use std::time::{Duration, SystemTime, UNIX_EPOCH};

use desk_core::{DeviceAlias, DeviceId};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use pkarr::{Client, Keypair, ResolvePolicy, SignedPacket};
use serde::{Deserialize, Serialize};
use tokio::task::JoinSet;
use tracing::{debug, info, warn};

const TXT_NAME: &str = "_myl";
const RECORD_TTL_SECS: u32 = 1800;
const USER_AGENT: &str = "MYL-AI-DESK/0.1 (Windows NT 10.0; Win64; x64)";

/// Diagnostic result for a single internet or Pkarr relay probe.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelayDiagResult {
    pub name: String,
    pub url: String,
    pub ok: bool,
    pub status: Option<u16>,
    pub latency_ms: u64,
    pub error: Option<String>,
}

/// Public HTTPS Pkarr relays (standard port 443 — bypasses corporate UDP/DHT blocks).
pub const PUBLIC_PKARR_RELAYS: &[&str] = &[
    "https://dns.iroh.link/pkarr",
    "https://pkarr.pubky.app",
    "https://pkarr.pubky.org",
    "https://relay.pkarr.org",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolvedPeer {
    pub endpoint_id: String,
    pub device_id: String,
    #[serde(default)]
    pub relay_url: Option<String>,
    pub timestamp: u64,
    pub verified: bool,
}

/// Deterministically derives a Pkarr DHT slot keypair from namespace (`"id"` or `"alias"`) and key.
pub fn derive_slot_keypair(namespace: &str, key: &str) -> Keypair {
    let input = format!("myl-ai-desk:dir:v1:{namespace}:{}", key.trim().to_ascii_lowercase());
    let hash = blake3::hash(input.as_bytes());
    Keypair::from_secret_key(hash.as_bytes())
}

fn canonical_payload(endpoint_id: &str, device_id: &str, ts: u64, relay_url: Option<&str>) -> String {
    match relay_url.map(str::trim).filter(|r| !r.is_empty()) {
        Some(r) => format!("v=1;eid={endpoint_id};id={device_id};ts={ts};r={r}"),
        None => format!("v=1;eid={endpoint_id};id={device_id};ts={ts}"),
    }
}

/// Produces a signed TXT record string bound to the device's Ed25519 private key.
pub fn sign_record_payload(
    device_secret: &[u8; 32],
    endpoint_id: &str,
    device_id: &str,
    ts: u64,
    relay_url: Option<&str>,
) -> String {
    let signing_key = SigningKey::from_bytes(device_secret);
    let payload = canonical_payload(endpoint_id, device_id, ts, relay_url);
    let sig = signing_key.sign(payload.as_bytes());
    format!("{payload};sig={}", hex::encode(sig.to_bytes()))
}

/// Verifies that the resolved TXT record's signature matches the advertised `eid` Ed25519 public key.
pub fn verify_record_payload(txt: &str) -> Option<ResolvedPeer> {
    let mut version = None;
    let mut eid = None;
    let mut id = None;
    let mut ts = None;
    let mut relay_url = None;
    let mut sig_hex = None;

    for part in txt.split(';') {
        if let Some((k, v)) = part.split_once('=') {
            match k.trim() {
                "v" => version = Some(v.trim()),
                "eid" => eid = Some(v.trim().to_ascii_lowercase()),
                "id" => id = Some(v.trim().to_string()),
                "ts" => ts = v.trim().parse::<u64>().ok(),
                "r" => {
                    let trimmed = v.trim();
                    if !trimmed.is_empty() {
                        relay_url = Some(trimmed.to_string());
                    }
                }
                "sig" => sig_hex = Some(v.trim()),
                _ => {}
            }
        }
    }

    if version != Some("1") {
        return None;
    }
    let endpoint_id = eid?;
    let device_id = id?;
    let timestamp = ts?;
    let sig_hex = sig_hex?;

    let pk_bytes: [u8; 32] = hex::decode(&endpoint_id).ok()?.try_into().ok()?;
    let sig_bytes: [u8; 64] = hex::decode(sig_hex).ok()?.try_into().ok()?;
    let verifying_key = VerifyingKey::from_bytes(&pk_bytes).ok()?;
    let signature = Signature::from_bytes(&sig_bytes);

    let payload = canonical_payload(&endpoint_id, &device_id, timestamp, relay_url.as_deref());
    verifying_key.verify(payload.as_bytes(), &signature).ok()?;

    Some(ResolvedPeer {
        endpoint_id,
        device_id,
        relay_url,
        timestamp,
        verified: true,
    })
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn extract_peer_from_packet(packet: &SignedPacket) -> Option<ResolvedPeer> {
    for rr in packet.resource_records(TXT_NAME) {
        if let pkarr::dns::rdata::RData::TXT(txt) = &rr.rdata {
            if let Ok(s) = String::try_from(txt.clone())
                && let Some(peer) = verify_record_payload(&s)
            {
                return Some(peer);
            }
            for (k, v) in txt.attributes() {
                let combined = match v {
                    Some(val) => format!("{k}={val}"),
                    None => k,
                };
                if let Some(peer) = verify_record_payload(&combined) {
                    return Some(peer);
                }
            }
        }
    }
    None
}

/// Fast multi-relay HTTPS Pkarr directory with non-blocking Mainline DHT fallback.
/// Works over standard port 443 even behind strict corporate/hospital firewalls.
#[derive(Clone)]
pub struct DirectoryService {
    http: reqwest::Client,
    relays: Vec<String>,
    dht_client: Option<Client>,
}

impl DirectoryService {
    pub fn new() -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(12))
            .user_agent(USER_AGENT)
            .build()
            .map_err(|e| format!("HTTPS dizin istemcisi oluşturulamadı: {e}"))?;
        let relays = PUBLIC_PKARR_RELAYS
            .iter()
            .map(|s| s.trim_end_matches('/').to_string())
            .collect();
        // Pure DHT fallback (no relays) — always used asynchronously so it never blocks HTTPS.
        let dht_client = Client::builder().no_relays().build().ok();
        Ok(Self {
            http,
            relays,
            dht_client,
        })
    }

    pub fn with_relays(relays: Vec<String>, include_dht: bool) -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(12))
            .user_agent(USER_AGENT)
            .build()
            .map_err(|e| format!("HTTPS dizin istemcisi oluşturulamadı: {e}"))?;
        let dht_client = if include_dht {
            Client::builder().no_relays().build().ok()
        } else {
            None
        };
        Ok(Self {
            http,
            relays: relays
                .into_iter()
                .map(|s| s.trim_end_matches('/').to_string())
                .collect(),
            dht_client,
        })
    }

    /// Runs live HTTPS internet + Pkarr relay PUT/GET probes to pinpoint firewall, proxy, or relay issues.
    pub async fn diagnose(&self) -> Vec<RelayDiagResult> {
        let mut set: JoinSet<RelayDiagResult> = JoinSet::new();

        // 1. General HTTPS internet reachability check (detects simplewall / firewall blocks immediately).
        let http_inet = self.http.clone();
        set.spawn(async move {
            let url = "https://www.google.com/generate_204".to_string();
            let start = std::time::Instant::now();
            match http_inet
                .get(&url)
                .timeout(Duration::from_secs(6))
                .send()
                .await
            {
                Ok(resp) => {
                    let code = resp.status().as_u16();
                    let ok = resp.status().is_success();
                    RelayDiagResult {
                        name: "Genel İnternet (HTTPS)".to_string(),
                        url,
                        ok,
                        status: Some(code),
                        latency_ms: start.elapsed().as_millis() as u64,
                        error: if ok {
                            None
                        } else {
                            Some(format!("HTTP {code}"))
                        },
                    }
                }
                Err(e) => RelayDiagResult {
                    name: "Genel İnternet (HTTPS)".to_string(),
                    url,
                    ok: false,
                    status: None,
                    latency_ms: start.elapsed().as_millis() as u64,
                    error: Some(format_reqwest_err(&e)),
                },
            }
        });

        // 2. Real tiny signed PUT probe against every configured Pkarr relay.
        let kp = Keypair::random();
        let probe_packet = SignedPacket::builder()
            .txt(
                TXT_NAME.try_into().unwrap(),
                "v=1;probe=1".try_into().unwrap(),
                60,
            )
            .sign(&kp);

        if let Ok(packet) = probe_packet {
            let z32 = packet.public_key().to_z32();
            let payload = packet.to_relay_payload();
            for relay in &self.relays {
                let http = self.http.clone();
                let relay_url = relay.clone();
                let put_url = format!("{relay_url}/{z32}");
                let body = payload.clone();
                set.spawn(async move {
                    let start = std::time::Instant::now();
                    let name = relay_url
                        .strip_prefix("https://")
                        .or_else(|| relay_url.strip_prefix("http://"))
                        .unwrap_or(&relay_url)
                        .to_string();
                    match http
                        .put(&put_url)
                        .timeout(Duration::from_secs(8))
                        .body(body)
                        .send()
                        .await
                    {
                        Ok(resp) => {
                            let code = resp.status().as_u16();
                            let ok = resp.status().is_success();
                            RelayDiagResult {
                                name,
                                url: relay_url,
                                ok,
                                status: Some(code),
                                latency_ms: start.elapsed().as_millis() as u64,
                                error: if ok {
                                    None
                                } else {
                                    Some(format!("HTTP {code}"))
                                },
                            }
                        }
                        Err(e) => RelayDiagResult {
                            name,
                            url: relay_url,
                            ok: false,
                            status: None,
                            latency_ms: start.elapsed().as_millis() as u64,
                            error: Some(format_reqwest_err(&e)),
                        },
                    }
                });
            }
        }

        let mut results = Vec::new();
        while let Some(joined) = set.join_next().await {
            if let Ok(r) = joined {
                results.push(r);
            }
        }
        // Keep General Internet first, then relays sorted by name.
        results.sort_by(|a, b| {
            let a_inet = a.name.starts_with("Genel");
            let b_inet = b.name.starts_with("Genel");
            b_inet.cmp(&a_inet).then_with(|| a.name.cmp(&b.name))
        });
        results
    }

    /// Publishes both the 16-digit ID slot and optional `kullanici@myldesk` alias slot concurrently.
    pub async fn publish_identity(
        &self,
        device_secret: [u8; 32],
        device_id: &DeviceId,
        alias: Option<&DeviceAlias>,
        endpoint_id: &str,
        relay_url: Option<&str>,
    ) -> Result<(), String> {
        let ts = unix_now();
        let value = sign_record_payload(&device_secret, endpoint_id, device_id.as_str(), ts, relay_url);

        let id_kp = derive_slot_keypair("id", device_id.as_str());
        if let Some(alias) = alias {
            let alias_kp = derive_slot_keypair("alias", alias.as_str());
            let (id_res, alias_res) = tokio::join!(
                self.publish_slot(&id_kp, &value),
                self.publish_slot(&alias_kp, &value)
            );
            let id_relay = id_res?;
            debug!("Published ID slot for {} via {id_relay}", device_id.formatted());
            match alias_res {
                Ok(al_relay) => {
                    debug!("Published alias slot for {} via {al_relay}", alias.as_str());
                }
                Err(e) => {
                    warn!("Alias slot publish warning for {} (ID succeeded): {e}", alias.as_str());
                }
            }
            Ok(())
        } else {
            let relay = self.publish_slot(&id_kp, &value).await?;
            debug!("Published ID slot for {} via {relay}", device_id.formatted());
            Ok(())
        }
    }

    async fn publish_slot(&self, slot_kp: &Keypair, value: &str) -> Result<String, String> {
        let name = TXT_NAME
            .try_into()
            .map_err(|e| format!("Geçersiz TXT adı: {e}"))?;
        let txt_val = value
            .try_into()
            .map_err(|e| format!("Geçersiz TXT değeri: {e}"))?;
        let packet = SignedPacket::builder()
            .txt(name, txt_val, RECORD_TTL_SECS)
            .sign(slot_kp)
            .map_err(|e| format!("Pkarr paketi imzalanamadı: {e}"))?;

        let z32 = packet.public_key().to_z32();
        let payload = packet.to_relay_payload();

        // Fire-and-forget Mainline DHT publish so strict firewalls never block HTTPS.
        if let Some(dht) = self.dht_client.clone() {
            let dht_pkt = packet.clone();
            tokio::spawn(async move {
                let _ = dht.publish(&dht_pkt).await;
            });
        }

        // Publish concurrently across all HTTPS relays; succeed on the first HTTP 2xx
        // while letting remaining relays complete replication in the background.
        let mut set: JoinSet<(String, Result<u16, String>)> = JoinSet::new();
        for relay in &self.relays {
            let http = self.http.clone();
            let relay_url = relay.clone();
            let url = format!("{relay_url}/{z32}");
            let body = payload.clone();
            set.spawn(async move {
                match http.put(&url).body(body).send().await {
                    Ok(resp) => {
                        let status = resp.status();
                        if status.is_success() {
                            (relay_url, Ok(status.as_u16()))
                        } else {
                            (relay_url, Err(format!("HTTP {}", status.as_u16())))
                        }
                    }
                    Err(e) => (relay_url, Err(format_reqwest_err(&e))),
                }
            });
        }

        let mut errors = Vec::new();
        while let Some(joined) = set.join_next().await {
            match joined {
                Ok((relay, Ok(code))) => {
                    info!("Pkarr relay publish OK: {relay} (HTTP {code})");
                    // Detach remaining relay tasks so they keep replicating in the background.
                    tokio::spawn(async move {
                        while let Some(res) = set.join_next().await {
                            if let Ok((r, Ok(c))) = res {
                                debug!("Pkarr background replication OK: {r} (HTTP {c})");
                            }
                        }
                    });
                    return Ok(relay);
                }
                Ok((relay, Err(err))) => {
                    warn!("Pkarr relay publish failed: {relay} -> {err}");
                    errors.push(format!("{relay}: {err}"));
                }
                Err(e) => {
                    errors.push(format!("task: {e}"));
                }
            }
        }

        Err(if errors.is_empty() {
            "Hiçbir Pkarr relay tanımlı değil".to_string()
        } else {
            errors.join(" | ")
        })
    }

    /// Resolves a peer from all HTTPS relays + Mainline DHT concurrently and returns on
    /// the very first valid, Ed25519-verified response.
    pub async fn resolve(&self, namespace: &str, key: &str) -> Option<ResolvedPeer> {
        let kp = derive_slot_keypair(namespace, key);
        let pubkey = kp.public_key();
        let z32 = pubkey.to_z32();

        let mut set: JoinSet<Option<ResolvedPeer>> = JoinSet::new();

        for relay in &self.relays {
            let http = self.http.clone();
            let url = format!("{relay}/{z32}");
            let pk = pubkey.clone();
            let relay_dbg = relay.clone();
            set.spawn(async move {
                let resp = http
                    .get(&url)
                    .header("Cache-Control", "no-cache")
                    .send()
                    .await
                    .ok()?;
                if !resp.status().is_success() {
                    debug!("Pkarr relay resolve miss {relay_dbg}: HTTP {}", resp.status());
                    return None;
                }
                let bytes = resp.bytes().await.ok()?;
                let packet = SignedPacket::from_relay_payload(&pk, &bytes).ok()?;
                let peer = extract_peer_from_packet(&packet)?;
                info!("Pkarr relay resolve HIT via {relay_dbg}");
                Some(peer)
            });
        }

        if let Some(dht) = self.dht_client.clone() {
            let pk = pubkey.clone();
            set.spawn(async move {
                let packet = dht.resolve(&pk, ResolvePolicy::NetworkOnly).await.ok()?;
                extract_peer_from_packet(&packet)
            });
        }

        let deadline = tokio::time::sleep(Duration::from_secs(10));
        tokio::pin!(deadline);

        loop {
            tokio::select! {
                _ = &mut deadline => {
                    warn!("Pkarr resolve timeout for {namespace}:{key}");
                    set.abort_all();
                    return None;
                }
                next = set.join_next() => {
                    match next {
                        Some(Ok(Some(peer))) => {
                            set.abort_all();
                            return Some(peer);
                        }
                        Some(_) => {}
                        None => return None,
                    }
                }
            }
        }
    }
}

fn format_reqwest_err(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "Zaman aşımı".to_string()
    } else if e.is_connect() {
        format!("Bağlantı engellendi / kurulamadı ({e})")
    } else {
        e.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_and_verify_directory_payload() {
        let secret = [7u8; 32];
        let sk = SigningKey::from_bytes(&secret);
        let eid = hex::encode(sk.verifying_key().to_bytes());
        let txt = sign_record_payload(
            &secret,
            &eid,
            "4829103759208412",
            1_735_600_000,
            Some("https://euc1-1.relay.n0.iroh-canary.iroh.link/"),
        );
        let peer = verify_record_payload(&txt).expect("valid signature");
        assert_eq!(peer.endpoint_id, eid);
        assert_eq!(peer.device_id, "4829103759208412");
        assert_eq!(
            peer.relay_url.as_deref(),
            Some("https://euc1-1.relay.n0.iroh-canary.iroh.link/")
        );
        assert!(peer.verified);

        // Backwards compatibility without relay_url.
        let txt_no_r = sign_record_payload(&secret, &eid, "4829103759208412", 1_735_600_000, None);
        let peer_no_r = verify_record_payload(&txt_no_r).expect("valid signature without relay");
        assert!(peer_no_r.relay_url.is_none());

        // Tampering with device_id must invalidate signature.
        let tampered = txt.replace("4829103759208412", "9999999999999999");
        assert!(verify_record_payload(&tampered).is_none());
    }

    #[test]
    fn slot_keypair_is_deterministic() {
        let a = derive_slot_keypair("alias", "Murat@MYLDESK");
        let b = derive_slot_keypair("alias", "murat@myldesk");
        assert_eq!(a.public_key().to_string(), b.public_key().to_string());
    }

    #[tokio::test]
    #[ignore]
    async fn live_relay_publish_and_resolve() {
        let secret = [42u8; 32];
        let sk = SigningKey::from_bytes(&secret);
        let eid = hex::encode(sk.verifying_key().to_bytes());
        let dev_id = DeviceId::generate_random().unwrap();
        let alias_raw = format!("myltest{}", &dev_id.as_str()[..6]);
        let alias = DeviceAlias::normalize(&alias_raw).unwrap();
        let relay = "https://euw1-1.relay.n0.iroh-canary.iroh.link/";

        let val = sign_record_payload(&secret, &eid, dev_id.as_str(), unix_now(), Some(relay));
        let kp = derive_slot_keypair("id", dev_id.as_str());
        let packet = SignedPacket::builder()
            .txt(TXT_NAME.try_into().unwrap(), val.as_str().try_into().unwrap(), RECORD_TTL_SECS)
            .sign(&kp)
            .unwrap();
        let z32 = packet.public_key().to_z32();
        let payload = packet.to_relay_payload();

        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(12))
            .build()
            .unwrap();
        for r in PUBLIC_PKARR_RELAYS {
            let start = std::time::Instant::now();
            let res = http.put(format!("{r}/{z32}")).body(payload.clone()).send().await;
            match res {
                Ok(resp) => println!("PUT {r} -> HTTP {} ({:?})", resp.status(), start.elapsed()),
                Err(e) => println!("PUT {r} -> ERR {e} ({:?})", start.elapsed()),
            }
        }

        let publisher = DirectoryService::new().unwrap();
        let pub_start = std::time::Instant::now();
        publisher
            .publish_identity(secret, &dev_id, Some(&alias), &eid, Some(relay))
            .await
            .expect("publish_identity failed");
        println!("publish_identity OK in {:?}", pub_start.elapsed());

        let resolver = DirectoryService::new().unwrap();
        let r1_start = std::time::Instant::now();
        let got_id = resolver.resolve("id", dev_id.as_str()).await.expect("resolve id failed");
        println!("resolve id OK in {:?} relay={:?}", r1_start.elapsed(), got_id.relay_url);
        assert_eq!(got_id.endpoint_id, eid);
        assert_eq!(got_id.relay_url.as_deref(), Some(relay));

        let r2_start = std::time::Instant::now();
        let got_alias = resolver.resolve("alias", alias.as_str()).await.expect("resolve alias failed");
        println!("resolve alias OK in {:?} relay={:?}", r2_start.elapsed(), got_alias.relay_url);
        assert_eq!(got_alias.endpoint_id, eid);
        assert_eq!(got_alias.relay_url.as_deref(), Some(relay));
    }
}
