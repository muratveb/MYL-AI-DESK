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

impl DeskEndpoint {
    /// Binds an `iroh` QUIC endpoint using the default free `n0` relay & discovery preset.
    pub async fn bind(secret_key_bytes: [u8; 32]) -> Result<Self, NetError> {
        let sk = SecretKey::from_bytes(&secret_key_bytes);
        let endpoint = Endpoint::builder(presets::N0)
            .secret_key(sk)
            .alpns(vec![ALPN.to_vec()])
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

    pub async fn wait_online(&self, timeout_secs: u64) {
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(timeout_secs),
            self.endpoint.online(),
        )
        .await;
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
