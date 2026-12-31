use std::time::{SystemTime, UNIX_EPOCH};

use desk_core::{DeviceAlias, DeviceId};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use pkarr::{Client, Keypair, ResolvePolicy, SignedPacket};
use serde::{Deserialize, Serialize};
use tracing::{debug, warn};

const TXT_NAME: &str = "_myl";
const RECORD_TTL_SECS: u32 = 1800;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolvedPeer {
    pub endpoint_id: String,
    pub device_id: String,
    pub timestamp: u64,
    pub verified: bool,
}

/// Deterministically derives a Pkarr DHT slot keypair from namespace (`"id"` or `"alias"`) and key.
pub fn derive_slot_keypair(namespace: &str, key: &str) -> Keypair {
    let input = format!("myl-ai-desk:dir:v1:{namespace}:{}", key.trim().to_ascii_lowercase());
    let hash = blake3::hash(input.as_bytes());
    Keypair::from_secret_key(hash.as_bytes())
}

fn canonical_payload(endpoint_id: &str, device_id: &str, ts: u64) -> String {
    format!("v=1;eid={endpoint_id};id={device_id};ts={ts}")
}

/// Produces a signed TXT record string bound to the device's Ed25519 private key.
pub fn sign_record_payload(
    device_secret: &[u8; 32],
    endpoint_id: &str,
    device_id: &str,
    ts: u64,
) -> String {
    let signing_key = SigningKey::from_bytes(device_secret);
    let payload = canonical_payload(endpoint_id, device_id, ts);
    let sig = signing_key.sign(payload.as_bytes());
    format!("{payload};sig={}", hex::encode(sig.to_bytes()))
}

/// Verifies that the resolved TXT record's signature matches the advertised `eid` Ed25519 public key.
pub fn verify_record_payload(txt: &str) -> Option<ResolvedPeer> {
    let mut version = None;
    let mut eid = None;
    let mut id = None;
    let mut ts = None;
    let mut sig_hex = None;

    for part in txt.split(';') {
        if let Some((k, v)) = part.split_once('=') {
            match k.trim() {
                "v" => version = Some(v.trim()),
                "eid" => eid = Some(v.trim().to_ascii_lowercase()),
                "id" => id = Some(v.trim().to_string()),
                "ts" => ts = v.trim().parse::<u64>().ok(),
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

    let payload = canonical_payload(&endpoint_id, &device_id, timestamp);
    verifying_key.verify(payload.as_bytes(), &signature).ok()?;

    Some(ResolvedPeer {
        endpoint_id,
        device_id,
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

/// Serverless global directory backed by Mainline DHT (BEP 44) and public Pkarr HTTP relays.
/// Zero cost, zero credit card, zero central database.
#[derive(Clone)]
pub struct DirectoryService {
    client: Client,
}

impl DirectoryService {
    pub fn new() -> Result<Self, String> {
        let client = Client::builder()
            .build()
            .map_err(|e| format!("Pkarr istemcisi oluşturulamadı: {e}"))?;
        Ok(Self { client })
    }

    /// Publishes both the 16-digit ID slot and optional `kullanici@myldesk` alias slot.
    pub async fn publish_identity(
        &self,
        device_secret: [u8; 32],
        device_id: &DeviceId,
        alias: Option<&DeviceAlias>,
        endpoint_id: &str,
    ) -> Result<(), String> {
        let ts = unix_now();
        let value = sign_record_payload(&device_secret, endpoint_id, device_id.as_str(), ts);

        let id_kp = derive_slot_keypair("id", device_id.as_str());
        self.publish_slot(&id_kp, &value).await?;
        debug!("Published DHT id slot for {}", device_id.formatted());

        if let Some(alias) = alias {
            let alias_kp = derive_slot_keypair("alias", alias.as_str());
            self.publish_slot(&alias_kp, &value).await?;
            debug!("Published DHT alias slot for {}", alias.as_str());
        }
        Ok(())
    }

    async fn publish_slot(&self, slot_kp: &Keypair, value: &str) -> Result<(), String> {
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
        self.client
            .publish(&packet)
            .await
            .map_err(|e| format!("Pkarr yayınlama hatası: {e}"))?;
        Ok(())
    }

    /// Resolves a peer from Mainline DHT / Pkarr relays and verifies its Ed25519 signature.
    pub async fn resolve(&self, namespace: &str, key: &str) -> Option<ResolvedPeer> {
        let kp = derive_slot_keypair(namespace, key);
        let pubkey = kp.public_key();
        let packet = match tokio::time::timeout(
            std::time::Duration::from_secs(10),
            self.client.resolve(&pubkey, ResolvePolicy::CacheFirst),
        )
        .await
        {
            Ok(Ok(pkt)) => pkt,
            Ok(Err(e)) => {
                debug!("Pkarr resolve miss for {namespace}:{key}: {e}");
                return None;
            }
            Err(_) => {
                warn!("Pkarr resolve timeout for {namespace}:{key}");
                return None;
            }
        };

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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_and_verify_directory_payload() {
        let secret = [7u8; 32];
        let sk = SigningKey::from_bytes(&secret);
        let eid = hex::encode(sk.verifying_key().to_bytes());
        let txt = sign_record_payload(&secret, &eid, "4829103759208412", 1_735_600_000);
        let peer = verify_record_payload(&txt).expect("valid signature");
        assert_eq!(peer.endpoint_id, eid);
        assert_eq!(peer.device_id, "4829103759208412");
        assert!(peer.verified);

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
}
