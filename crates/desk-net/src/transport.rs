use std::net::SocketAddr;
use std::str::FromStr;

use desk_core::{
    ALPN, ConnectTarget, ControlMessage, FRAME_CODEC_JPEG, FrameHeader, TransportKind,
};
use iroh::endpoint::{Connection, RecvStream, SendStream, presets};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayUrl, SecretKey};
use thiserror::Error;

use crate::directory::DirectoryService;
use crate::lan::{LanDiscovery, LanPeer};

#[derive(Debug, Clone)]
pub struct ResolvedTarget {
    pub endpoint_id: String,
    pub device_id: Option<String>,
    pub relay_url: Option<String>,
    pub direct_addrs: Vec<SocketAddr>,
    pub transport: TransportKind,
}

fn is_routable_lan_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            !v4.is_loopback() && !v4.is_unspecified() && !v4.is_link_local()
        }
        std::net::IpAddr::V6(v6) => {
            !v6.is_loopback()
                && !v6.is_unspecified()
                && (v6.segments()[0] & 0xffc0) != 0xfe80
        }
    }
}

fn parse_lan_addrs(peer: &LanPeer) -> Vec<SocketAddr> {
    let mut out = Vec::new();
    for raw in &peer.direct_addrs {
        if let Ok(sa) = raw.parse::<SocketAddr>()
            && is_routable_lan_ip(sa.ip())
            && !out.contains(&sa)
        {
            out.push(sa);
        }
    }
    if let (Some(ip_str), Some(port)) = (&peer.source_ip, peer.quic_port)
        && let Ok(ip) = ip_str.parse::<std::net::IpAddr>()
        && is_routable_lan_ip(ip)
    {
        let sa = SocketAddr::new(ip, port);
        if !out.contains(&sa) {
            out.insert(0, sa);
        }
    }
    // Prefer IPv4 ahead of IPv6 so LAN dialing connects cleanly without IPv6 scope issues.
    out.sort_by_key(|sa| if sa.is_ipv4() { 0u8 } else { 1u8 });
    out
}

const MAX_CONTROL_MSG_BYTES: usize = 2 * 1024 * 1024;
const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
const HTTP_USER_AGENT: &str = "MYL-AI-DESK/0.1 (Windows NT 10.0; Win64; x64)";

/// Walks an error and all nested `source()` errors so root causes (OS 10013, TLS CA, DNS, proxy 407)
/// are never hidden behind `reqwest`'s generic `"error sending request for url (...)"` message.
pub fn format_error_chain(err: &(dyn std::error::Error + 'static)) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut cur: Option<&(dyn std::error::Error + 'static)> = Some(err);
    while let Some(e) = cur {
        let s = e.to_string();
        let trimmed = s.trim();
        if !trimmed.is_empty() && parts.last().map(|p| p.as_str()) != Some(trimmed) {
            parts.push(trimmed.to_string());
        }
        cur = e.source();
    }
    if parts.is_empty() {
        "Bilinmeyen ağ hatası".to_string()
    } else if parts.len() > 1 && parts[0].starts_with("error sending request for url") {
        parts[1..].join(" -> ")
    } else {
        parts.join(" -> ")
    }
}

/// Builds a corporate-firewall-friendly HTTP/1.1 client that uses Windows Native Schannel TLS
/// (trusting corporate/hospital Root CAs installed in Windows) and respects detected system proxies.
pub fn build_http_client(timeout: std::time::Duration) -> Result<reqwest::Client, reqwest::Error> {
    let mut builder = reqwest::Client::builder()
        .timeout(timeout)
        .connect_timeout(std::time::Duration::from_secs(6))
        .http1_only()
        .user_agent(HTTP_USER_AGENT);
    #[cfg(windows)]
    {
        builder = builder.tls_backend_native();
    }
    if let Some(proxy_str) = detect_system_proxy_url()
        && let Ok(proxy) = reqwest::Proxy::all(&proxy_str)
    {
        builder = builder.proxy(proxy);
    }
    builder.build()
}

#[derive(Debug, Error)]
pub enum NetError {
    #[error("Ağ uç noktası başlatılamadı: {0}")]
    Bind(String),
    #[error("Hedef cihaz bulunamadı veya çevrimdışı: {0}")]
    NotFound(String),
    #[error("Bağlantı kurulamadı: {0}")]
    Connect(String),
    #[error("Akış hatası: {0}")]
    Stream(String),
    #[error("Protokol hatası: {0}")]
    Protocol(String),
}

#[derive(Clone)]
pub struct DeskEndpoint {
    pub endpoint: Endpoint,
    pub endpoint_id_hex: String,
}

/// Detects explicit env proxy, Windows static proxy, or Windows PAC/WPAD proxy (cached once).
pub fn detect_system_proxy_url() -> Option<String> {
    use std::sync::OnceLock;
    static CACHE: OnceLock<Option<String>> = OnceLock::new();
    CACHE.get_or_init(detect_system_proxy_url_uncached).clone()
}

fn parse_proxy_server_value(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.contains('=') {
        let mut picked = None;
        for part in trimmed.split(';') {
            if let Some((k, v)) = part.split_once('=') {
                let k = k.trim();
                let v = v.trim();
                if v.is_empty() {
                    continue;
                }
                if k.eq_ignore_ascii_case("https") {
                    picked = Some(v);
                    break;
                } else if k.eq_ignore_ascii_case("http") && picked.is_none() {
                    picked = Some(v);
                }
            }
        }
        return picked.map(normalize_proxy_url);
    }
    Some(normalize_proxy_url(trimmed))
}

#[cfg(windows)]
fn query_reg_proxy(key: &str) -> Option<String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let enabled = std::process::Command::new("reg")
        .args(["query", key, "/v", "ProxyEnable"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).contains("0x1"))
        .unwrap_or(false);

    if enabled
        && let Ok(out) = std::process::Command::new("reg")
            .args(["query", key, "/v", "ProxyServer"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        && out.status.success()
    {
        let text = String::from_utf8_lossy(&out.stdout);
        for line in text.lines() {
            if let Some(pos) = line.find("REG_SZ") {
                if let Some(parsed) = parse_proxy_server_value(&line[pos + 6..]) {
                    return Some(parsed);
                }
            }
        }
    }
    None
}

#[cfg(windows)]
fn query_winhttp_proxy() -> Option<String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = std::process::Command::new("netsh")
        .args(["winhttp", "show", "proxy"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let lower_all = text.to_ascii_lowercase();
    if lower_all.contains("direct access")
        || text.to_lowercase().contains("doğrudan erişim")
        || text.to_lowercase().contains("dogrudan erisim")
    {
        return None;
    }
    for line in text.lines() {
        let low = line.to_lowercase();
        if (low.contains("proxy server") || low.contains("ara sunucu") || low.contains("proxy"))
            && let Some((_, val)) = line.split_once(':')
        {
            let v = val.trim();
            if !v.is_empty() && !v.eq_ignore_ascii_case("(none)") {
                if let Some(parsed) = parse_proxy_server_value(v) {
                    return Some(parsed);
                }
            }
        }
    }
    None
}

fn detect_system_proxy_url_uncached() -> Option<String> {
    for var in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"] {
        if let Ok(val) = std::env::var(var) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(normalize_proxy_url(trimmed));
            }
        }
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        for key in [
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings",
            r"HKLM\Software\Microsoft\Windows\CurrentVersion\Internet Settings",
        ] {
            if let Some(proxy) = query_reg_proxy(key) {
                return Some(proxy);
            }
        }

        if let Some(proxy) = query_winhttp_proxy() {
            return Some(proxy);
        }

        // Resolve Windows PAC / WPAD AutoConfigURL proxy if configured (common in hospitals/gov networks).
        if let Ok(out) = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                "$p = [System.Net.WebRequest]::GetSystemWebProxy().GetProxy([Uri]'https://muratyalcin.com.tr'); if ($p -and $p.Host -ne 'muratyalcin.com.tr') { $p.AbsoluteUri }",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            && out.status.success()
        {
            let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !text.is_empty() && (text.starts_with("http://") || text.starts_with("https://")) {
                return Some(text.trim_end_matches('/').to_string());
            }
        }
    }

    None
}

fn normalize_proxy_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("socks5://")
    {
        trimmed.to_string()
    } else {
        format!("http://{trimmed}")
    }
}

impl DeskEndpoint {
    /// Binds an `iroh` QUIC endpoint using the default free `n0` relay & discovery preset,
    /// automatically respecting Windows System Proxy and environment proxy settings.
    pub async fn bind(secret_key_bytes: [u8; 32]) -> Result<Self, NetError> {
        let sk = SecretKey::from_bytes(&secret_key_bytes);
        let mut builder = Endpoint::builder(presets::N0)
            .secret_key(sk)
            .alpns(vec![ALPN.to_vec()]);

        if let Some(proxy_str) = detect_system_proxy_url()
            && let Ok(proxy_url) = proxy_str.parse()
        {
            builder = builder.proxy_url(proxy_url);
        } else {
            builder = builder.proxy_from_env();
        }

        let endpoint = builder
            .bind()
            .await
            .map_err(|e| NetError::Bind(e.to_string()))?;
        let eid = endpoint.id();
        let eid_hex = hex::encode(eid.as_bytes());
        Ok(Self {
            endpoint,
            endpoint_id_hex: eid_hex,
        })
    }

    /// Waits up to `timeout_secs` for an `iroh` relay connection and returns the active relay URL if connected.
    pub async fn wait_online(&self, timeout_secs: u64) -> Option<String> {
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(timeout_secs),
            self.endpoint.online(),
        )
        .await;
        self.active_relay_url()
    }

    pub async fn accept(&self) -> Option<Connection> {
        let incoming = self.endpoint.accept().await?;
        incoming.await.ok()
    }

    pub fn active_relay_url(&self) -> Option<String> {
        self.endpoint
            .addr()
            .relay_urls()
            .next()
            .map(|u| u.to_string())
    }

    pub fn local_direct_addrs(&self) -> (Option<u16>, Vec<String>) {
        let mut first_port = None;
        let mut addrs: Vec<SocketAddr> = Vec::new();
        for sa in self.endpoint.addr().ip_addrs() {
            if first_port.is_none() {
                first_port = Some(sa.port());
            }
            if is_routable_lan_ip(sa.ip()) && !addrs.contains(sa) {
                addrs.push(*sa);
            }
        }
        addrs.sort_by_key(|sa| if sa.is_ipv4() { 0u8 } else { 1u8 });
        (first_port, addrs.into_iter().map(|s| s.to_string()).collect())
    }

    /// Resolves a `ConnectTarget` using LAN cache first, then global Pkarr HTTPS Relays / DHT.
    pub async fn resolve_target(
        target: &ConnectTarget,
        lan: &LanDiscovery,
        dir: Option<&DirectoryService>,
    ) -> Result<ResolvedTarget, NetError> {
        match target {
            ConnectTarget::EndpointId(eid) => Ok(ResolvedTarget {
                endpoint_id: eid.clone(),
                device_id: None,
                relay_url: None,
                direct_addrs: Vec::new(),
                transport: TransportKind::P2p,
            }),
            ConnectTarget::EndpointWithRelay {
                endpoint_id,
                relay_url,
            } => Ok(ResolvedTarget {
                endpoint_id: endpoint_id.clone(),
                device_id: None,
                relay_url: Some(relay_url.clone()),
                direct_addrs: Vec::new(),
                transport: TransportKind::P2p,
            }),
            ConnectTarget::DirectAddr(addr) => Err(NetError::Connect(format!(
                "Doğrudan IP:Port ({addr}) yerine 16 haneli ID veya @myldesk adresi kullanın."
            ))),
            ConnectTarget::DeviceId(id) => {
                if let Some(peer) = lan.resolve_by_id(id.as_str()) {
                    let direct_addrs = parse_lan_addrs(&peer);
                    return Ok(ResolvedTarget {
                        endpoint_id: peer.endpoint_id,
                        device_id: Some(peer.device_id),
                        relay_url: peer.relay_url,
                        direct_addrs,
                        transport: TransportKind::Lan,
                    });
                }
                if let Some(dir) = dir
                    && let Some(peer) = dir.resolve("id", id.as_str()).await
                {
                    return Ok(ResolvedTarget {
                        endpoint_id: peer.endpoint_id,
                        device_id: Some(peer.device_id),
                        relay_url: peer.relay_url,
                        direct_addrs: Vec::new(),
                        transport: TransportKind::P2p,
                    });
                }
                Err(NetError::NotFound(id.formatted()))
            }
            ConnectTarget::Alias(alias) => {
                if let Some(peer) = lan.resolve_by_alias(alias.as_str()) {
                    let direct_addrs = parse_lan_addrs(&peer);
                    return Ok(ResolvedTarget {
                        endpoint_id: peer.endpoint_id,
                        device_id: Some(peer.device_id),
                        relay_url: peer.relay_url,
                        direct_addrs,
                        transport: TransportKind::Lan,
                    });
                }
                if let Some(dir) = dir
                    && let Some(peer) = dir.resolve("alias", alias.as_str()).await
                {
                    return Ok(ResolvedTarget {
                        endpoint_id: peer.endpoint_id,
                        device_id: Some(peer.device_id),
                        relay_url: peer.relay_url,
                        direct_addrs: Vec::new(),
                        transport: TransportKind::P2p,
                    });
                }
                Err(NetError::NotFound(alias.to_string()))
            }
        }
    }

    /// Connects to a remote peer by 64-char hex `EndpointId` with optional relay URL and direct LAN socket hints.
    pub async fn connect_hex_with_hints(
        &self,
        endpoint_id_hex: &str,
        relay_url: Option<&str>,
        direct_addrs: &[SocketAddr],
    ) -> Result<Connection, NetError> {
        let bytes: [u8; 32] = hex::decode(endpoint_id_hex)
            .map_err(|e| NetError::Protocol(format!("Geçersiz EndpointId hex: {e}")))?
            .try_into()
            .map_err(|_| NetError::Protocol("EndpointId 32 byte olmalıdır".into()))?;
        let eid = EndpointId::from_bytes(&bytes)
            .map_err(|e| NetError::Protocol(format!("Geçersiz EndpointId: {e}")))?;

        let mut addr = EndpointAddr::new(eid);
        let mut has_hint = false;
        for sa in direct_addrs {
            addr = addr.with_ip_addr(*sa);
            has_hint = true;
        }
        if let Some(r_str) = relay_url
            && let Ok(r_url) = RelayUrl::from_str(r_str)
        {
            addr = addr.with_relay_url(r_url);
            has_hint = true;
        }

        let conn = if has_hint {
            self.endpoint.connect(addr, ALPN).await
        } else {
            self.endpoint.connect(eid, ALPN).await
        }
        .map_err(|e| NetError::Connect(e.to_string()))?;
        Ok(conn)
    }

    /// Connects to a remote peer by 64-char hex `EndpointId` (optionally hinted with its `RelayUrl`).
    pub async fn connect_hex_with_relay(
        &self,
        endpoint_id_hex: &str,
        relay_url: Option<&str>,
    ) -> Result<Connection, NetError> {
        self.connect_hex_with_hints(endpoint_id_hex, relay_url, &[]).await
    }

    /// Connects to a remote peer by 64-char hex `EndpointId` over end-to-end encrypted QUIC.
    pub async fn connect_hex(&self, endpoint_id_hex: &str) -> Result<Connection, NetError> {
        self.connect_hex_with_relay(endpoint_id_hex, None).await
    }

    pub fn parse_endpoint_id_str(s: &str) -> Result<String, NetError> {
        if s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(s.to_ascii_lowercase());
        }
        let eid = EndpointId::from_str(s).map_err(|e| NetError::Protocol(e.to_string()))?;
        Ok(hex::encode(eid.as_bytes()))
    }
}

pub async fn write_control_message(
    send: &mut SendStream,
    msg: &ControlMessage,
) -> Result<(), NetError> {
    let data = serde_json::to_vec(msg).map_err(|e| NetError::Protocol(e.to_string()))?;
    if data.len() > MAX_CONTROL_MSG_BYTES {
        return Err(NetError::Protocol("Kontrol mesajı çok büyük".into()));
    }
    let len = (data.len() as u32).to_le_bytes();
    let mut pkt = Vec::with_capacity(4 + data.len());
    pkt.extend_from_slice(&len);
    pkt.extend_from_slice(&data);
    send.write_all(&pkt)
        .await
        .map_err(|e| NetError::Stream(e.to_string()))?;
    Ok(())
}

pub async fn read_control_message(recv: &mut RecvStream) -> Result<ControlMessage, NetError> {
    let mut len_buf = [0u8; 4];
    recv.read_exact(&mut len_buf)
        .await
        .map_err(|e| NetError::Stream(e.to_string()))?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 || len > MAX_CONTROL_MSG_BYTES {
        return Err(NetError::Protocol(format!("Geçersiz mesaj uzunluğu: {len}")));
    }
    let mut buf = vec![0u8; len];
    recv.read_exact(&mut buf)
        .await
        .map_err(|e| NetError::Stream(e.to_string()))?;
    serde_json::from_slice(&buf).map_err(|e| NetError::Protocol(e.to_string()))
}

pub async fn write_frame_codec(
    send: &mut SendStream,
    codec: u8,
    width: u16,
    height: u16,
    ts_ms: u64,
    payload: &[u8],
) -> Result<(), NetError> {
    if payload.len() > MAX_FRAME_BYTES {
        return Err(NetError::Protocol("Video karesi çok büyük".into()));
    }
    let header = FrameHeader {
        codec,
        width,
        height,
        ts_ms,
        payload_len: payload.len() as u32,
    };
    let mut pkt = Vec::with_capacity(FrameHeader::SIZE + payload.len());
    pkt.extend_from_slice(&header.encode());
    pkt.extend_from_slice(payload);
    send.write_all(&pkt)
        .await
        .map_err(|e| NetError::Stream(e.to_string()))?;
    Ok(())
}

pub async fn write_frame(
    send: &mut SendStream,
    width: u16,
    height: u16,
    ts_ms: u64,
    jpeg_bytes: &[u8],
) -> Result<(), NetError> {
    write_frame_codec(send, FRAME_CODEC_JPEG, width, height, ts_ms, jpeg_bytes).await
}

pub async fn read_frame(recv: &mut RecvStream) -> Result<(FrameHeader, Vec<u8>), NetError> {
    let mut hbuf = [0u8; FrameHeader::SIZE];
    recv.read_exact(&mut hbuf)
        .await
        .map_err(|e| NetError::Stream(e.to_string()))?;
    let header = FrameHeader::decode(&hbuf);
    let len = header.payload_len as usize;
    if len == 0 || len > MAX_FRAME_BYTES {
        return Err(NetError::Protocol(format!("Geçersiz kare boyutu: {len}")));
    }
    let mut data = vec![0u8; len];
    recv.read_exact(&mut data)
        .await
        .map_err(|e| NetError::Stream(e.to_string()))?;
    Ok((header, data))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt;

    #[derive(Debug)]
    struct InnerErr(&'static str);
    impl fmt::Display for InnerErr {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(self.0)
        }
    }
    impl std::error::Error for InnerErr {}

    #[derive(Debug)]
    struct OuterErr(&'static str, InnerErr);
    impl fmt::Display for OuterErr {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(self.0)
        }
    }
    impl std::error::Error for OuterErr {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            Some(&self.1)
        }
    }

    #[test]
    fn http_client_builds_cleanly() {
        let client = build_http_client(std::time::Duration::from_secs(8));
        assert!(client.is_ok(), "build_http_client failed: {:?}", client.err());
    }

    #[test]
    fn format_error_chain_unwraps_nested_sources() {
        let nested = OuterErr(
            "error sending request for url (https://example.com)",
            InnerErr("os error 10013: access denied"),
        );
        assert_eq!(format_error_chain(&nested), "os error 10013: access denied");

        let custom = OuterErr("handshake failed", InnerErr("untrusted root CA"));
        assert_eq!(
            format_error_chain(&custom),
            "handshake failed -> untrusted root CA"
        );
    }

    #[test]
    fn parse_proxy_server_handles_scheme_pairs() {
        assert_eq!(
            parse_proxy_server_value("http=10.0.0.1:8080;https=10.0.0.2:8443"),
            Some("http://10.0.0.2:8443".to_string())
        );
        assert_eq!(
            parse_proxy_server_value("10.0.0.3:3128"),
            Some("http://10.0.0.3:3128".to_string())
        );
    }

    #[test]
    fn routable_lan_ip_filters_link_local_and_loopback() {
        use std::net::IpAddr;
        assert!(is_routable_lan_ip("192.168.1.42".parse::<IpAddr>().unwrap()));
        assert!(is_routable_lan_ip("10.0.0.5".parse::<IpAddr>().unwrap()));
        assert!(!is_routable_lan_ip("127.0.0.1".parse::<IpAddr>().unwrap()));
        assert!(!is_routable_lan_ip("0.0.0.0".parse::<IpAddr>().unwrap()));
        assert!(!is_routable_lan_ip("169.254.12.34".parse::<IpAddr>().unwrap()));
        assert!(!is_routable_lan_ip("fe80::1".parse::<IpAddr>().unwrap()));
        assert!(!is_routable_lan_ip("::1".parse::<IpAddr>().unwrap()));
    }
}
