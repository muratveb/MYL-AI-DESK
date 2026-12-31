use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use socket2::{Domain, Protocol, Socket, Type};
use tokio::net::UdpSocket;
use tracing::debug;

const LAN_MAGIC: &[u8; 4] = b"MYL1";
pub const LAN_PORT: u16 = 47821;
const PEER_TTL_SECS: u64 = 15;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LanPeer {
    pub device_id: String,
    pub alias: Option<String>,
    pub endpoint_id: String,
    pub hostname: String,
    #[serde(default)]
    pub last_seen_ms: u64,
}

#[derive(Clone)]
pub struct LanDiscovery {
    peers: Arc<RwLock<HashMap<String, LanPeer>>>,
    self_beacon: Arc<RwLock<LanPeer>>,
    local_endpoint_id: String,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn bind_shared_udp(port: u16) -> std::io::Result<UdpSocket> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_reuse_address(true)?;
    socket.set_broadcast(true)?;
    socket.set_nonblocking(true)?;
    let addr = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port);
    socket.bind(&addr.into())?;
    let std_sock: std::net::UdpSocket = socket.into();
    UdpSocket::from_std(std_sock)
}

impl LanDiscovery {
    pub fn new(initial: LanPeer) -> Self {
        let local_eid = initial.endpoint_id.clone();
        Self {
            peers: Arc::new(RwLock::new(HashMap::new())),
            self_beacon: Arc::new(RwLock::new(initial)),
            local_endpoint_id: local_eid,
        }
    }

    pub fn update_alias(&self, alias: Option<String>) {
        if let Ok(mut b) = self.self_beacon.write() {
            b.alias = alias;
        }
    }

    pub fn list_peers(&self) -> Vec<LanPeer> {
        let cutoff = now_ms().saturating_sub(PEER_TTL_SECS * 1000);
        let Ok(mut map) = self.peers.write() else {
            return Vec::new();
        };
        map.retain(|_, p| p.last_seen_ms >= cutoff);
        let mut out: Vec<LanPeer> = map.values().cloned().collect();
        out.sort_by(|a, b| a.hostname.cmp(&b.hostname));
        out
    }

    pub fn resolve_by_id(&self, device_id: &str) -> Option<LanPeer> {
        let cutoff = now_ms().saturating_sub(PEER_TTL_SECS * 1000);
        let map = self.peers.read().ok()?;
        map.values()
            .find(|p| p.device_id == device_id && p.last_seen_ms >= cutoff)
            .cloned()
    }

    pub fn resolve_by_alias(&self, alias: &str) -> Option<LanPeer> {
        let lower = alias.trim().to_ascii_lowercase();
        let cutoff = now_ms().saturating_sub(PEER_TTL_SECS * 1000);
        let map = self.peers.read().ok()?;
        map.values()
            .find(|p| {
                p.last_seen_ms >= cutoff
                    && p.alias
                        .as_deref()
                        .map(|a| a.eq_ignore_ascii_case(&lower))
                        .unwrap_or(false)
            })
            .cloned()
    }

    /// Spawns background UDP beacon broadcaster and listener on `0.0.0.0:47821`.
    pub fn spawn(&self) {
        let Ok(socket) = bind_shared_udp(LAN_PORT) else {
            debug!("Could not bind LAN discovery UDP port {LAN_PORT}");
            return;
        };
        let sock = Arc::new(socket);

        // Listener task
        let listen_sock = Arc::clone(&sock);
        let peers = Arc::clone(&self.peers);
        let self_eid = self.local_endpoint_id.clone();
        tokio::spawn(async move {
            let mut buf = [0u8; 1500];
            loop {
                let Ok((len, _addr)) = listen_sock.recv_from(&mut buf).await else {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    continue;
                };
                if len <= LAN_MAGIC.len() || &buf[..4] != LAN_MAGIC {
                    continue;
                }
                let Ok(mut peer) = serde_json::from_slice::<LanPeer>(&buf[4..len]) else {
                    continue;
                };
                if peer.endpoint_id == self_eid || peer.endpoint_id.len() != 64 {
                    continue;
                }
                peer.last_seen_ms = now_ms();
                if let Ok(mut map) = peers.write() {
                    map.insert(peer.endpoint_id.clone(), peer);
                }
            }
        });

        // Broadcaster task (broadcast + localhost loopback so 2 instances on 1 PC discover instantly).
        let send_sock = Arc::clone(&sock);
        let self_beacon = Arc::clone(&self.self_beacon);
        tokio::spawn(async move {
            let bcast: SocketAddr = SocketAddrV4::new(Ipv4Addr::BROADCAST, LAN_PORT).into();
            let loopback: SocketAddr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, LAN_PORT).into();
            loop {
                if let Some(pkt) = self_beacon
                    .read()
                    .ok()
                    .and_then(|b| serde_json::to_vec(&*b).ok())
                {
                    let mut frame = Vec::with_capacity(4 + pkt.len());
                    frame.extend_from_slice(LAN_MAGIC);
                    frame.extend_from_slice(&pkt);
                    let _ = send_sock.send_to(&frame, bcast).await;
                    let _ = send_sock.send_to(&frame, loopback).await;
                }
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
        });
    }
}
