use std::str::FromStr;

use desk_core::{
    ALPN, ConnectTarget, ControlMessage, FRAME_CODEC_JPEG, FrameHeader, TransportKind,
};
use iroh::endpoint::{Connection, RecvStream, SendStream, presets};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayUrl, SecretKey};
use thiserror::Error;

use crate::directory::DirectoryService;
use crate::lan::LanDiscovery;

const MAX_CONTROL_MSG_BYTES: usize = 2 * 1024 * 1024;
const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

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
        let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings";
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
                    let raw = line[pos + 6..].trim();
                    if !raw.is_empty() {
                        if raw.contains('=') {
                            let mut picked = None;
                            for part in raw.split(';') {
                                if let Some((k, v)) = part.split_once('=') {
                                    if k.trim().eq_ignore_ascii_case("https") {
                                        picked = Some(v.trim());
                                        break;
                                    } else if k.trim().eq_ignore_ascii_case("http") && picked.is_none() {
                                        picked = Some(v.trim());
                                    }
                                }
                            }
                            if let Some(p) = picked {
                                return Some(normalize_proxy_url(p));
                            }
                        }
                        return Some(normalize_proxy_url(raw));
                    }
                }
            }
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

    /// Resolves a `ConnectTarget` using LAN cache first, then global Pkarr HTTPS Relays / DHT.
    /// Returns `(endpoint_id_hex, device_id, relay_url, transport)`.
    pub async fn resolve_target(
        target: &ConnectTarget,
        lan: &LanDiscovery,
        dir: Option<&DirectoryService>,
    ) -> Result<(String, Option<String>, Option<String>, TransportKind), NetError> {
        match target {
            ConnectTarget::EndpointId(eid) => Ok((eid.clone(), None, None, TransportKind::P2p)),
            ConnectTarget::EndpointWithRelay {
                endpoint_id,
                relay_url,
            } => Ok((
                endpoint_id.clone(),
                None,
                Some(relay_url.clone()),
                TransportKind::P2p,
            )),
            ConnectTarget::DirectAddr(addr) => Err(NetError::Connect(format!(
                "Doğrudan IP:Port ({addr}) yerine 16 haneli ID veya @myldesk adresi kullanın."
            ))),
            ConnectTarget::DeviceId(id) => {
                if let Some(peer) = lan.resolve_by_id(id.as_str()) {
                    return Ok((peer.endpoint_id, Some(peer.device_id), None, TransportKind::Lan));
                }
                if let Some(dir) = dir
                    && let Some(peer) = dir.resolve("id", id.as_str()).await
                {
                    return Ok((
                        peer.endpoint_id,
                        Some(peer.device_id),
                        peer.relay_url,
                        TransportKind::P2p,
                    ));
                }
                Err(NetError::NotFound(id.formatted()))
            }
            ConnectTarget::Alias(alias) => {
                if let Some(peer) = lan.resolve_by_alias(alias.as_str()) {
                    return Ok((peer.endpoint_id, Some(peer.device_id), None, TransportKind::Lan));
                }
                if let Some(dir) = dir
                    && let Some(peer) = dir.resolve("alias", alias.as_str()).await
                {
                    return Ok((
                        peer.endpoint_id,
                        Some(peer.device_id),
                        peer.relay_url,
                        TransportKind::P2p,
                    ));
                }
                Err(NetError::NotFound(alias.to_string()))
            }
        }
    }

    /// Connects to a remote peer by 64-char hex `EndpointId` (optionally hinted with its `RelayUrl`).
    pub async fn connect_hex_with_relay(
        &self,
        endpoint_id_hex: &str,
        relay_url: Option<&str>,
    ) -> Result<Connection, NetError> {
        let bytes: [u8; 32] = hex::decode(endpoint_id_hex)
            .map_err(|e| NetError::Protocol(format!("Geçersiz EndpointId hex: {e}")))?
            .try_into()
            .map_err(|_| NetError::Protocol("EndpointId 32 byte olmalıdır".into()))?;
        let eid = EndpointId::from_bytes(&bytes)
            .map_err(|e| NetError::Protocol(format!("Geçersiz EndpointId: {e}")))?;

        let conn = if let Some(r_str) = relay_url
            && let Ok(r_url) = RelayUrl::from_str(r_str)
        {
            let addr = EndpointAddr::new(eid).with_relay_url(r_url);
            self.endpoint.connect(addr, ALPN).await
        } else {
            self.endpoint.connect(eid, ALPN).await
        }
        .map_err(|e| NetError::Connect(e.to_string()))?;
        Ok(conn)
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
    send.write_all(&len)
        .await
        .map_err(|e| NetError::Stream(e.to_string()))?;
    send.write_all(&data)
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

pub async fn write_frame(
    send: &mut SendStream,
    width: u16,
    height: u16,
    ts_ms: u64,
    jpeg_bytes: &[u8],
) -> Result<(), NetError> {
    if jpeg_bytes.len() > MAX_FRAME_BYTES {
        return Err(NetError::Protocol("Video karesi çok büyük".into()));
    }
    let header = FrameHeader {
        codec: FRAME_CODEC_JPEG,
        width,
        height,
        ts_ms,
        payload_len: jpeg_bytes.len() as u32,
    };
    send.write_all(&header.encode())
        .await
        .map_err(|e| NetError::Stream(e.to_string()))?;
    send.write_all(jpeg_bytes)
        .await
        .map_err(|e| NetError::Stream(e.to_string()))?;
    Ok(())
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
