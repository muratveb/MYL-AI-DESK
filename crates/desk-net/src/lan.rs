use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use socket2::{Domain, Protocol, Socket, Type};
use tokio::net::UdpSocket;
use tokio::sync::watch;
use tracing::debug;

const LAN_MAGIC: &[u8; 4] = b"MYL1";
pub const LAN_PORT: u16 = 47821;
const PEER_TTL_SECS: u64 = 24;
const IDLE_BROADCAST_SECS: u64 = 8;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LanPeer {
    pub device_id: String,
    pub alias: Option<String>,
    pub endpoint_id: String,
    pub hostname: String,
    #[serde(default)]
    pub last_seen_ms: u64,
    #[serde(default)]
    pub quic_port: Option<u16>,
    #[serde(default)]
    pub direct_addrs: Vec<String>,
    #[serde(default)]
    pub relay_url: Option<String>,
    #[serde(default)]
    pub source_ip: Option<String>,
}

#[derive(Clone)]
pub struct LanDiscovery {
    peers: Arc<RwLock<HashMap<String, LanPeer>>>,
    self_beacon: Arc<RwLock<LanPeer>>,
    encoded_beacon: Arc<RwLock<Vec<u8>>>,
    change_tx: watch::Sender<u64>,
    change_rx: watch::Receiver<u64>,
    burst_notify: Arc<tokio::sync::Notify>,
    local_endpoint_id: String,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn encode_beacon(peer: &LanPeer) -> Vec<u8> {
    let pkt = serde_json::to_vec(peer).unwrap_or_default();
    let mut frame = Vec::with_capacity(4 + pkt.len());
    frame.extend_from_slice(LAN_MAGIC);
    frame.extend_from_slice(&pkt);
    frame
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
        let encoded = encode_beacon(&initial);
        let (change_tx, change_rx) = watch::channel(0u64);
        Self {
            peers: Arc::new(RwLock::new(HashMap::new())),
            self_beacon: Arc::new(RwLock::new(initial)),
            encoded_beacon: Arc::new(RwLock::new(encoded)),
            change_tx,
            change_rx,
            burst_notify: Arc::new(tokio::sync::Notify::new()),
            local_endpoint_id: local_eid,
        }
    }

    pub fn subscribe_changes(&self) -> watch::Receiver<u64> {
        self.change_rx.clone()
    }

    pub fn update_alias(&self, alias: Option<String>) {
        if let Ok(mut b) = self.self_beacon.write() {
            b.alias = alias;
            if let Ok(mut enc) = self.encoded_beacon.write() {
                *enc = encode_beacon(&b);
            }
        }
        self.burst_notify.notify_one();
    }

    pub fn update_network_addrs(
        &self,
        quic_port: Option<u16>,
        direct_addrs: Vec<String>,
        relay_url: Option<String>,
    ) {
        let mut changed = false;
        if let Ok(mut b) = self.self_beacon.write() {
            if b.quic_port != quic_port
                || b.direct_addrs != direct_addrs
                || b.relay_url != relay_url
            {
                b.quic_port = quic_port;
                b.direct_addrs = direct_addrs;
                b.relay_url = relay_url;
                if let Ok(mut enc) = self.encoded_beacon.write() {
                    *enc = encode_beacon(&b);
                }
                changed = true;
            }
        }
        if changed {
            self.burst_notify.notify_one();
        }
    }

    pub fn list_peers(&self) -> Vec<LanPeer> {
        let cutoff = now_ms().saturating_sub(PEER_TTL_SECS * 1000);
        let Ok(mut map) = self.peers.write() else {
            return Vec::new();
        };
        let before = map.len();
        map.retain(|_, p| p.last_seen_ms >= cutoff);
        let mut out: Vec<LanPeer> = map.values().cloned().collect();
        out.sort_by(|a, b| a.hostname.cmp(&b.hostname));
        if map.len() != before {
            let next = self.change_tx.borrow().wrapping_add(1);
            let _ = self.change_tx.send(next);
        }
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

    /// Spawns low-overhead event-driven UDP beacon broadcaster & listener on `0.0.0.0:47821`.
    pub fn spawn(&self) {
        let Ok(socket) = bind_shared_udp(LAN_PORT) else {
            debug!("Could not bind LAN discovery UDP port {LAN_PORT}");
            return;
        };
        let sock = Arc::new(socket);

        // Listener task (emits change notification ONLY when peer list actually changes).
        let listen_sock = Arc::clone(&sock);
        let peers = Arc::clone(&self.peers);
        let self_eid = self.local_endpoint_id.clone();
        let change_tx = self.change_tx.clone();
        tokio::spawn(async move {
            let mut buf = [0u8; 1024];
            let mut prune_tick = tokio::time::interval(Duration::from_secs(12));
            prune_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

            loop {
                tokio::select! {
                    recv = listen_sock.recv_from(&mut buf) => {
                        let Ok((len, src_addr)) = recv else {
                            tokio::time::sleep(Duration::from_millis(500)).await;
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
                        let src_ip = src_addr.ip();
                        if !src_ip.is_unspecified() && !src_ip.is_loopback() {
                            peer.source_ip = Some(src_ip.to_string());
                            if let Some(port) = peer.quic_port {
                                let inferred = SocketAddr::new(src_ip, port).to_string();
                                if !peer.direct_addrs.iter().any(|a| a == &inferred) {
                                    peer.direct_addrs.insert(0, inferred);
                                }
                            }
                        }
                        peer.last_seen_ms = now_ms();
                        let changed = if let Ok(mut map) = peers.write() {
                            match map.get_mut(&peer.endpoint_id) {
                                Some(existing) => {
                                    let meta_changed = existing.alias != peer.alias
                                        || existing.hostname != peer.hostname
                                        || existing.device_id != peer.device_id;
                                    existing.alias = peer.alias;
                                    existing.hostname = peer.hostname;
                                    existing.device_id = peer.device_id;
                                    existing.quic_port = peer.quic_port;
                                    existing.direct_addrs = peer.direct_addrs;
                                    existing.relay_url = peer.relay_url;
                                    existing.source_ip = peer.source_ip;
                                    existing.last_seen_ms = peer.last_seen_ms;
                                    meta_changed
                                }
                                None => {
                                    map.insert(peer.endpoint_id.clone(), peer);
                                    true
                                }
                            }
                        } else {
                            false
                        };
                        if changed {
                            let next = change_tx.borrow().wrapping_add(1);
                            let _ = change_tx.send(next);
                        }
                    }
                    _ = prune_tick.tick() => {
                        let cutoff = now_ms().saturating_sub(PEER_TTL_SECS * 1000);
                        let pruned = if let Ok(mut map) = peers.write() {
                            let before = map.len();
                            map.retain(|_, p| p.last_seen_ms >= cutoff);
                            map.len() != before
                        } else {
                            false
                        };
                        if pruned {
                            let next = change_tx.borrow().wrapping_add(1);
                            let _ = change_tx.send(next);
                        }
                    }
                }
            }
        });

        // Broadcaster task: 2 fast bursts on startup, then calm 8s interval using pre-encoded buffer.
        let send_sock = Arc::clone(&sock);
        let encoded_beacon = Arc::clone(&self.encoded_beacon);
        let burst_notify = Arc::clone(&self.burst_notify);
        tokio::spawn(async move {
            let bcast: SocketAddr = SocketAddrV4::new(Ipv4Addr::BROADCAST, LAN_PORT).into();
            let loopback: SocketAddr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, LAN_PORT).into();
            for burst in 0.. {
                let frame = encoded_beacon.read().ok().map(|b| b.clone());
                if let Some(frame) = frame {
                    let _ = send_sock.send_to(&frame, bcast).await;
                    let _ = send_sock.send_to(&frame, loopback).await;
                }
                let wait = if burst < 2 {
                    Duration::from_millis(1500)
                } else {
                    Duration::from_secs(IDLE_BROADCAST_SECS)
                };
                tokio::select! {
                    _ = tokio::time::sleep(wait) => {}
                    _ = burst_notify.notified() => {}
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lan_peer_backward_compat_deserialization() {
        let old_json = r#"{
            "device_id": "1234567890123456",
            "alias": "mac@myldesk",
            "endpoint_id": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            "hostname": "MacBook-Pro"
        }"#;
        let peer: LanPeer = serde_json::from_str(old_json).expect("deserialize old LanPeer");
        assert_eq!(peer.device_id, "1234567890123456");
        assert_eq!(peer.alias.as_deref(), Some("mac@myldesk"));
        assert!(peer.quic_port.is_none());
        assert!(peer.direct_addrs.is_empty());
        assert!(peer.relay_url.is_none());
        assert!(peer.source_ip.is_none());
    }
}
