use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use desk_core::{
    AppSettings, DeviceAlias, DeviceId, DeviceIdentity, DiscoveredPeer, SessionPermissions,
    VaultData,
};
use desk_crypto::{VaultMode, decrypt_vault, encrypt_vault, inspect_vault_mode};
use desk_net::{DeskEndpoint, DirectoryService, LanDiscovery, LanPeer};
use serde::Serialize;
use tauri::{AppHandle, Emitter};
use tokio::sync::{Mutex, oneshot, watch};
use tracing::{error, info, warn};

use crate::client::ClientSession;
use crate::host;

pub const IDENTITY_FILE: &str = "identity.json";
pub const VAULT_FILE: &str = "vault.myldesk";
pub const DEVICE_KEY_FILE: &str = "device.key";

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn detect_hostname() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "MYL-PC".to_string())
}

/// Detects the machine's primary local/LAN IPv4 address without sending any network packet.
pub fn detect_internal_ip() -> Option<String> {
    for target in ["1.1.1.1:80", "8.8.8.8:80"] {
        if let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0")
            && sock.connect(target).is_ok()
            && let Ok(addr) = sock.local_addr()
        {
            let ip = addr.ip();
            if !ip.is_loopback() && !ip.is_unspecified() {
                return Some(ip.to_string());
            }
        }
    }
    None
}

#[derive(Debug, Clone, Serialize)]
pub struct IncomingDecision {
    pub accepted: bool,
    pub allow_input: bool,
    pub allow_clipboard: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct NetworkStatus {
    pub online: bool,
    pub server_connected: bool,
    pub dht_ready: bool,
    pub dht_published: bool,
    pub lan_ready: bool,
    pub endpoint_id: String,
    pub relay_url: Option<String>,
    pub proxy_detected: Option<String>,
    pub last_error: Option<String>,
    pub status_text: String,
}

/// Merged online + previously discovered MYL AI DESK peer on the local network.
#[derive(Debug, Clone, Serialize)]
pub struct NetworkPeerView {
    pub device_id: String,
    pub alias: Option<String>,
    pub endpoint_id: String,
    pub hostname: String,
    pub online: bool,
    pub first_seen_ms: u64,
    pub last_seen_ms: u64,
}

pub struct AuthRateLimiter {
    pub failures: u32,
    pub locked_until: Option<Instant>,
}

impl AuthRateLimiter {
    pub fn new() -> Self {
        Self {
            failures: 0,
            locked_until: None,
        }
    }

    pub fn is_locked(&self) -> bool {
        self.locked_until
            .map(|t| Instant::now() < t)
            .unwrap_or(false)
    }

    pub fn record_failure(&mut self) {
        self.failures += 1;
        if self.failures >= 5 {
            self.locked_until = Some(Instant::now() + Duration::from_secs(30));
            self.failures = 0;
        }
    }

    pub fn record_success(&mut self) {
        self.failures = 0;
        self.locked_until = None;
    }
}

pub struct VaultState {
    pub mode: VaultMode,
    pub locked: bool,
    pub secret: Option<Vec<u8>>,
    pub data: VaultData,
}

pub enum FileClipFeedback {
    ChunkAck { file_idx: u32, next_offset: u64 },
    BatchAck { ok: bool, message: String },
}

pub struct AppState {
    pub data_dir: PathBuf,
    pub identity: RwLock<DeviceIdentity>,
    pub vault: RwLock<VaultState>,
    pub endpoint: Mutex<Option<DeskEndpoint>>,
    pub directory: Mutex<Option<DirectoryService>>,
    pub lan: Mutex<Option<LanDiscovery>>,
    pub network_status: RwLock<NetworkStatus>,
    pub client_sessions: Mutex<HashMap<String, ClientSession>>,
    pub pending_incoming: Mutex<HashMap<String, oneshot::Sender<IncomingDecision>>>,
    pub host_sessions: Mutex<HashMap<String, watch::Sender<bool>>>,
    pub auth_limiter: Mutex<AuthRateLimiter>,
    pub heartbeat_notify: Arc<tokio::sync::Notify>,
    pub captive_status: RwLock<crate::captive_portal::CaptivePortalStatus>,
    pub captive_notify: Arc<tokio::sync::Notify>,
    pub local_ws: Mutex<Option<Arc<crate::local_ws::LocalWsHub>>>,
    pub pending_switch_accept: Mutex<Option<(String, Instant)>>,
    pub last_clip_sig: Mutex<HashMap<String, String>>,
    pub remote_clip_suppressed_seq: Mutex<HashMap<String, u64>>,
    pub file_clip_feedback:
        Mutex<HashMap<String, tokio::sync::mpsc::UnboundedSender<FileClipFeedback>>>,
    pub recordings: Mutex<HashMap<String, (std::fs::File, PathBuf)>>,
}

fn migrate_legacy_registry_url(data: &mut VaultData) -> bool {
    let cur = data.settings.registry_url.trim().trim_end_matches('/');
    if cur.is_empty() || cur == "http://127.0.0.1:8787" || cur == "http://localhost:8787" {
        data.settings.registry_url = "https://muratyalcin.com.tr/mylaidesk".to_string();
        return true;
    }
    false
}

fn cleanup_legacy_empty_folders(data: &mut VaultData) -> bool {
    let is_legacy_only = data.devices.is_empty()
        && !data.folders.is_empty()
        && data
            .folders
            .iter()
            .all(|f| matches!(f.name.as_str(), "İş Yeri" | "Ev" | "Müşteriler"));
    if is_legacy_only {
        data.folders.clear();
        return true;
    }
    false
}

pub fn norm_peer_key(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace() && *c != '-' && *c != '_')
        .collect::<String>()
        .to_ascii_lowercase()
}

fn same_recent_peer(
    a: &desk_core::RecentSession,
    target: &str,
    device_id: Option<&str>,
    alias: Option<&str>,
) -> bool {
    let nt = norm_peer_key(target);
    let nid = device_id.map(norm_peer_key).filter(|s| !s.is_empty());
    let nal = alias.map(norm_peer_key).filter(|s| !s.is_empty());

    let a_t = norm_peer_key(&a.target);
    let a_id = a.device_id.as_deref().map(norm_peer_key).filter(|s| !s.is_empty());
    let a_al = a.alias.as_deref().map(norm_peer_key).filter(|s| !s.is_empty());

    if let (Some(id1), Some(id2)) = (&a_id, &nid)
        && id1 == id2
    {
        return true;
    }
    if let (Some(al1), Some(al2)) = (&a_al, &nal)
        && al1 == al2
    {
        return true;
    }
    a_t == nt
        || nid.as_deref().is_some_and(|id| a_t == id)
        || nal.as_deref().is_some_and(|al| a_t == al)
        || a_id.as_deref().is_some_and(|id| id == nt)
        || a_al.as_deref().is_some_and(|al| al == nt)
}

pub fn deduplicate_recent(list: &mut Vec<desk_core::RecentSession>) -> bool {
    let orig_len = list.len();
    list.sort_by(|a, b| b.connected_at_ms.cmp(&a.connected_at_ms));
    let mut kept: Vec<desk_core::RecentSession> = Vec::with_capacity(list.len());
    for item in list.drain(..) {
        if !kept.iter().any(|existing| {
            same_recent_peer(
                existing,
                &item.target,
                item.device_id.as_deref(),
                item.alias.as_deref(),
            )
        }) {
            kept.push(item);
        }
    }
    *list = kept;
    list.len() != orig_len
}

impl AppState {
    pub fn init(data_dir: PathBuf) -> Result<Self, String> {
        fs::create_dir_all(&data_dir).map_err(|e| format!("Veri klasörü oluşturulamadı: {e}"))?;

        let identity = load_or_create_identity(&data_dir)?;
        let device_key = load_or_create_device_key(&data_dir)?;
        let vault_path = data_dir.join(VAULT_FILE);
        let mut need_save = false;

        let vault_state = if vault_path.exists() {
            let bytes = fs::read(&vault_path)
                .map_err(|e| format!("Kasa dosyası okunamadı: {e}"))?;
            match inspect_vault_mode(&bytes) {
                Ok(VaultMode::MasterPassword) => {
                    // Local vault password lock feature has been removed; reset to unlocked device-key vault.
                    warn!("Legacy MasterPassword vault found; resetting to unlocked DeviceKey vault");
                    let data = VaultData::default();
                    let blob = encrypt_vault(&data, &device_key, VaultMode::DeviceKey)
                        .map_err(|er| er.to_string())?;
                    let _ = fs::write(&vault_path, blob);
                    VaultState {
                        mode: VaultMode::DeviceKey,
                        locked: false,
                        secret: Some(device_key),
                        data,
                    }
                }
                Ok(VaultMode::DeviceKey) => match decrypt_vault(&bytes, &device_key) {
                    Ok((mode, mut data)) => {
                        need_save = cleanup_legacy_empty_folders(&mut data)
                            | migrate_legacy_registry_url(&mut data)
                            | deduplicate_recent(&mut data.recent);
                        VaultState {
                            mode,
                            locked: false,
                            secret: Some(device_key),
                            data,
                        }
                    }
                    Err(e) => {
                        warn!("Vault decrypt failed, initializing fresh vault: {e}");
                        let data = VaultData::default();
                        let blob = encrypt_vault(&data, &device_key, VaultMode::DeviceKey)
                            .map_err(|er| er.to_string())?;
                        let _ = fs::write(&vault_path, blob);
                        VaultState {
                            mode: VaultMode::DeviceKey,
                            locked: false,
                            secret: Some(device_key),
                            data,
                        }
                    }
                },
                Err(e) => {
                    warn!("Invalid vault format, recreating: {e}");
                    let data = VaultData::default();
                    let blob = encrypt_vault(&data, &device_key, VaultMode::DeviceKey)
                        .map_err(|er| er.to_string())?;
                    let _ = fs::write(&vault_path, blob);
                    VaultState {
                        mode: VaultMode::DeviceKey,
                        locked: false,
                        secret: Some(device_key),
                        data,
                    }
                }
            }
        } else {
            let data = VaultData::default();
            let blob = encrypt_vault(&data, &device_key, VaultMode::DeviceKey)
                .map_err(|e| e.to_string())?;
            fs::write(&vault_path, blob)
                .map_err(|e| format!("Kasa dosyası yazılamadı: {e}"))?;
            VaultState {
                mode: VaultMode::DeviceKey,
                locked: false,
                secret: Some(device_key),
                data,
            }
        };

        let endpoint_id = identity.endpoint_id.clone();
        let captive_initial =
            crate::captive_portal::CaptivePortalStatus::initial(vault_state.data.captive_portal.enabled);

        let state = Self {
            data_dir,
            identity: RwLock::new(identity),
            vault: RwLock::new(vault_state),
            endpoint: Mutex::new(None),
            directory: Mutex::new(None),
            lan: Mutex::new(None),
            network_status: RwLock::new(NetworkStatus {
                online: false,
                server_connected: false,
                dht_ready: false,
                dht_published: false,
                lan_ready: false,
                endpoint_id,
                relay_url: None,
                proxy_detected: desk_net::detect_system_proxy_url(),
                last_error: None,
                status_text: "Ağ başlatılıyor...".to_string(),
            }),
            client_sessions: Mutex::new(HashMap::new()),
            pending_incoming: Mutex::new(HashMap::new()),
            host_sessions: Mutex::new(HashMap::new()),
            auth_limiter: Mutex::new(AuthRateLimiter::new()),
            heartbeat_notify: Arc::new(tokio::sync::Notify::new()),
            captive_status: RwLock::new(captive_initial),
            captive_notify: Arc::new(tokio::sync::Notify::new()),
            local_ws: Mutex::new(None),
            pending_switch_accept: Mutex::new(None),
            last_clip_sig: Mutex::new(HashMap::new()),
            remote_clip_suppressed_seq: Mutex::new(HashMap::new()),
            file_clip_feedback: Mutex::new(HashMap::new()),
            recordings: Mutex::new(HashMap::new()),
        };

        if need_save {
            let _ = state.save_vault();
        }
        Ok(state)
    }

    pub fn save_identity(&self) -> Result<(), String> {
        let id = self
            .identity
            .read()
            .map_err(|_| "Identity lock error".to_string())?
            .clone();
        let json = serde_json::to_string_pretty(&id).map_err(|e| e.to_string())?;
        fs::write(self.data_dir.join(IDENTITY_FILE), json)
            .map_err(|e| format!("Kimlik kaydedilemedi: {e}"))
    }

    pub fn save_vault(&self) -> Result<(), String> {
        let guard = self
            .vault
            .read()
            .map_err(|_| "Vault lock error".to_string())?;
        if guard.locked {
            return Err("Kasa kilitli.".into());
        }
        let secret = guard
            .secret
            .as_deref()
            .ok_or_else(|| "Kasa anahtarı eksik.".to_string())?;
        let blob = encrypt_vault(&guard.data, secret, guard.mode).map_err(|e| e.to_string())?;
        fs::write(self.data_dir.join(VAULT_FILE), blob)
            .map_err(|e| format!("Kasa kaydedilemedi: {e}"))
    }

    pub fn device_key_bytes(&self) -> Result<Vec<u8>, String> {
        load_or_create_device_key(&self.data_dir)
    }

    pub fn current_settings(&self) -> AppSettings {
        self.vault
            .read()
            .map(|v| v.data.settings.clone())
            .unwrap_or_default()
    }

    pub fn emit_network_status(&self, app: &AppHandle) {
        if let Ok(st) = self.network_status.read() {
            let _ = app.emit("network-status", st.clone());
        }
    }

    /// Merges live LAN peers with persisted `discovered_peers` in vault.
    /// Persists vault only when a peer is newly added or its metadata actually changes.
    pub fn merge_and_list_network_peers(&self, live: &[LanPeer]) -> Vec<NetworkPeerView> {
        let online_ids: HashSet<&str> = live.iter().map(|p| p.endpoint_id.as_str()).collect();
        let mut persist_needed = false;
        let mut views = Vec::new();

        if let Ok(mut v) = self.vault.write() {
            if !v.locked {
                for p in live {
                    match v
                        .data
                        .discovered_peers
                        .iter_mut()
                        .find(|d| d.endpoint_id == p.endpoint_id)
                    {
                        Some(existing) => {
                            let meta_changed = existing.alias != p.alias
                                || existing.hostname != p.hostname
                                || existing.device_id != p.device_id;
                            existing.alias = p.alias.clone();
                            existing.hostname = p.hostname.clone();
                            existing.device_id = p.device_id.clone();
                            existing.last_seen_ms = p.last_seen_ms;
                            if meta_changed {
                                persist_needed = true;
                            }
                        }
                        None => {
                            v.data.discovered_peers.push(DiscoveredPeer {
                                device_id: p.device_id.clone(),
                                alias: p.alias.clone(),
                                endpoint_id: p.endpoint_id.clone(),
                                hostname: p.hostname.clone(),
                                first_seen_ms: p.last_seen_ms,
                                last_seen_ms: p.last_seen_ms,
                            });
                            persist_needed = true;
                        }
                    }
                }
                // Keep at most 64 discovered network peers (most recent first).
                v.data
                    .discovered_peers
                    .sort_by(|a, b| b.last_seen_ms.cmp(&a.last_seen_ms));
                if v.data.discovered_peers.len() > 64 {
                    v.data.discovered_peers.truncate(64);
                    persist_needed = true;
                }

                for d in &v.data.discovered_peers {
                    views.push(NetworkPeerView {
                        device_id: d.device_id.clone(),
                        alias: d.alias.clone(),
                        endpoint_id: d.endpoint_id.clone(),
                        hostname: d.hostname.clone(),
                        online: online_ids.contains(d.endpoint_id.as_str()),
                        first_seen_ms: d.first_seen_ms,
                        last_seen_ms: d.last_seen_ms,
                    });
                }
            } else {
                for p in live {
                    views.push(NetworkPeerView {
                        device_id: p.device_id.clone(),
                        alias: p.alias.clone(),
                        endpoint_id: p.endpoint_id.clone(),
                        hostname: p.hostname.clone(),
                        online: true,
                        first_seen_ms: p.last_seen_ms,
                        last_seen_ms: p.last_seen_ms,
                    });
                }
            }
        }

        if persist_needed {
            let _ = self.save_vault();
        }

        // Online peers first, then most recently seen.
        views.sort_by(|a, b| {
            b.online
                .cmp(&a.online)
                .then_with(|| b.last_seen_ms.cmp(&a.last_seen_ms))
        });
        views
    }

    pub async fn publish_directory_now(&self, app: Option<&AppHandle>) -> bool {
        let dir_opt = self.directory.lock().await.clone();
        let Some(dir) = dir_opt else { return false };
        let relay_url = self
            .endpoint
            .lock()
            .await
            .as_ref()
            .and_then(|ep| ep.active_relay_url());
        let (sk, device_id, alias, eid) = {
            let Ok(id) = self.identity.read() else {
                return false;
            };
            let Ok(sk) = id.secret_key_bytes() else {
                return false;
            };
            (sk, id.device_id.clone(), id.alias.clone(), id.endpoint_id.clone())
        };
        match dir
            .publish_identity(sk, &device_id, alias.as_ref(), &eid, relay_url.as_deref())
            .await
        {
            Ok(()) => {
                info!("Published identity to global Pkarr HTTPS/DHT directory (relay={relay_url:?})");
                if let Ok(mut st) = self.network_status.write() {
                    st.dht_published = true;
                    st.last_error = None;
                    if relay_url.is_some() {
                        st.online = true;
                        st.relay_url = relay_url;
                    }
                    st.status_text = if st.server_connected && st.relay_url.is_some() {
                        "Çevrimiçi · P2P + HTTPS 443 Hazır".to_string()
                    } else if st.server_connected {
                        "Çevrimiçi · HTTPS 443 Relay Hazır".to_string()
                    } else if st.online {
                        "Çevrimiçi · P2P/DHT Yayınlandı".to_string()
                    } else {
                        "Dizin yayınlandı · Relay bekleniyor".to_string()
                    };
                }
                if let Some(handle) = app {
                    self.emit_network_status(handle);
                }
                true
            }
            Err(e) => {
                warn!("Pkarr directory publish warning: {e}");
                let short_err: String = e.chars().take(180).collect();
                if let Ok(mut st) = self.network_status.write()
                    && !st.dht_published
                    && !st.server_connected
                {
                    st.last_error = Some(short_err);
                    st.status_text = "P2P/Dizin yayınlanamadı · Tekrar deneniyor...".to_string();
                }
                if let Some(handle) = app {
                    self.emit_network_status(handle);
                }
                false
            }
        }
    }

    pub async fn start_networking(self: Arc<Self>, app: AppHandle) {
        crate::clipboard_files::cleanup_stale_staging_dirs();
        if let Some(hub) = crate::local_ws::start_local_ws_hub().await {
            *self.local_ws.lock().await = Some(hub);
        }
        let (sk_bytes, device_id, alias, eid, hostname) = {
            let id = self.identity.read().unwrap();
            (
                id.secret_key_bytes().unwrap(),
                id.device_id.clone(),
                id.alias.clone(),
                id.endpoint_id.clone(),
                id.hostname.clone(),
            )
        };

        // 1. Start low-overhead event-driven LAN discovery immediately.
        let lan = LanDiscovery::new(LanPeer {
            device_id: device_id.as_str().to_string(),
            alias: alias.as_ref().map(|a| a.to_string()),
            endpoint_id: eid.clone(),
            hostname,
            last_seen_ms: now_ms(),
            quic_port: None,
            direct_addrs: Vec::new(),
            relay_url: None,
            source_ip: None,
        });
        let mut lan_rx = lan.subscribe_changes();
        lan.spawn();
        *self.lan.lock().await = Some(lan.clone());

        // Event-driven push to UI whenever LAN peer list actually changes (zero polling!).
        let lan_state = Arc::clone(&self);
        let lan_app = app.clone();
        let lan_listen = lan.clone();
        tokio::spawn(async move {
            while lan_rx.changed().await.is_ok() {
                let live = lan_listen.list_peers();
                let merged = lan_state.merge_and_list_network_peers(&live);
                let _ = lan_app.emit("lan-peers-updated", merged);
            }
        });

        {
            let mut st = self.network_status.write().unwrap();
            st.lan_ready = true;
            st.status_text = "LAN hazır · P2P bağlanıyor...".to_string();
        }
        self.emit_network_status(&app);

        // 2. Start captive portal (FortiGate) auto-login monitor, HTTPS-443 tunnel host listener & heartbeat.
        let cp_state = Arc::clone(&self);
        let cp_app = app.clone();
        tokio::spawn(async move {
            crate::captive_portal::run_captive_portal_loop(cp_state, cp_app).await;
        });

        let tun_state = Arc::clone(&self);
        let tun_app = app.clone();
        tokio::spawn(async move {
            crate::http_tunnel::run_tunnel_host_loop(tun_state, tun_app).await;
        });

        let hb_state = Arc::clone(&self);
        let hb_app = app.clone();
        tokio::spawn(async move {
            loop {
                let settings = hb_state.current_settings();
                if !settings.registry_url.trim().is_empty() {
                    let (device_id, eid, hostname, alias) = {
                        let id = hb_state.identity.read().unwrap();
                        (
                            id.device_id.as_str().to_string(),
                            id.endpoint_id.clone(),
                            id.hostname.clone(),
                            id.alias.as_ref().map(|a| a.to_string()),
                        )
                    };
                    let host_ids: Vec<String> = hb_state
                        .host_sessions
                        .lock()
                        .await
                        .keys()
                        .cloned()
                        .collect();
                    let client_ids: Vec<String> = hb_state
                        .client_sessions
                        .lock()
                        .await
                        .keys()
                        .cloned()
                        .collect();
                    let mut all_ids = host_ids.clone();
                    all_ids.extend(client_ids.clone());
                    let relay_url = hb_state
                        .endpoint
                        .lock()
                        .await
                        .as_ref()
                        .and_then(|ep| ep.active_relay_url());

                    match crate::registry::send_heartbeat(
                        &settings.registry_url,
                        crate::registry::HeartbeatPayload {
                            device_id,
                            endpoint_id: eid,
                            relay_url: relay_url.clone(),
                            internal_ip: detect_internal_ip(),
                            hostname,
                            alias,
                            os: crate::registry::current_os_name().to_string(),
                            app_version: env!("CARGO_PKG_VERSION").to_string(),
                            active_in: host_ids.len() as i64,
                            active_out: client_ids.len() as i64,
                            active_session_ids: all_ids,
                        },
                    )
                    .await
                    {
                        Ok(reply) => {
                            let mut emit = false;
                            if let Ok(mut st) = hb_state.network_status.write() {
                                let desired = if st.relay_url.is_some() {
                                    "Çevrimiçi · P2P + HTTPS 443 Hazır"
                                } else {
                                    "Çevrimiçi · HTTPS 443 Relay Hazır"
                                };
                                if !st.server_connected || !st.online || st.last_error.is_some() || st.status_text != desired {
                                    st.server_connected = true;
                                    st.online = true;
                                    st.dht_published = true;
                                    st.last_error = None;
                                    st.status_text = desired.to_string();
                                    emit = true;
                                }
                            }
                            if emit {
                                hb_state.emit_network_status(&hb_app);
                            }
                            for sid in reply.terminate_sessions {
                                if let Some(tx) = hb_state.host_sessions.lock().await.remove(&sid) {
                                    let _ = tx.send(true);
                                }
                                if let Some(cs) = hb_state.client_sessions.lock().await.remove(&sid) {
                                    let _ = cs.control_tx.try_send(desk_core::ControlMessage::Disconnect {
                                        reason: "Oturum yönetici tarafından sonlandırıldı.".into(),
                                    });
                                    cs.abort_handle.abort();
                                }
                            }
                        }
                        Err(err) => {
                            warn!("Registry heartbeat failed: {err}");
                            if let Ok(mut st) = hb_state.network_status.write()
                                && !st.online
                            {
                                st.last_error = Some(err);
                                st.status_text = "Sunucuya ulaşılamıyor · Tekrar deneniyor...".to_string();
                            }
                            hb_state.emit_network_status(&hb_app);
                            hb_state.captive_notify.notify_one();
                        }
                    }
                }
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(20)) => {}
                    _ = hb_state.heartbeat_notify.notified() => {}
                }
            }
        });

        // 3. Bind iroh QUIC endpoint (direct P2P + UDP hole-punching + free n0 relays + TLS 1.3 E2EE).
        let desk_ep = match DeskEndpoint::bind(sk_bytes).await {
            Ok(ep) => ep,
            Err(e) => {
                error!("Failed to bind iroh endpoint: {e}");
                return;
            }
        };

        *self.endpoint.lock().await = Some(desk_ep.clone());

        // Immediately advertise our QUIC port & LAN IPs to peers on the local network.
        {
            let (qport, daddrs) = desk_ep.local_direct_addrs();
            lan.update_network_addrs(qport, daddrs, desk_ep.active_relay_url());
        }

        // Start incoming P2P host loop right away.
        let host_state = Arc::clone(&self);
        let host_app = app.clone();
        let host_ep = desk_ep.clone();
        tokio::spawn(async move {
            host::run_host_loop(host_ep, host_state, host_app).await;
        });

        // Wait briefly for relay / network online report and verify we actually got a relay URL.
        let initial_relay = desk_ep.wait_online(10).await;
        {
            let mut st = self.network_status.write().unwrap();
            st.relay_url = initial_relay.clone();
            if initial_relay.is_some() {
                st.online = true;
                st.last_error = None;
                st.status_text = if st.server_connected {
                    "Çevrimiçi · P2P + HTTPS 443 Hazır".to_string()
                } else {
                    "Çevrimiçi · P2P/Relay hazır".to_string()
                };
            } else if st.server_connected {
                st.online = true;
                st.last_error = None;
                st.status_text = "Çevrimiçi · HTTPS 443 Relay Hazır".to_string();
            } else {
                st.online = false;
                st.last_error = Some(
                    "Hem sunucu hem iroh relay bağlantısı kurulamadı (simplewall / güvenlik duvarı / proxy kontrol edin)."
                        .to_string(),
                );
                st.status_text = "Ağ bekleniyor · Bağlanamadı".to_string();
            }
        }
        self.emit_network_status(&app);
        {
            let (qport, daddrs) = desk_ep.local_direct_addrs();
            lan.update_network_addrs(qport, daddrs, initial_relay.clone());
        }
        if initial_relay.is_some() {
            self.heartbeat_notify.notify_one();
        }

        // Watch for relay coming online later (e.g. after allowing in simplewall / firewall).
        let relay_watch_state = Arc::clone(&self);
        let relay_watch_app = app.clone();
        let relay_watch_ep = desk_ep.clone();
        tokio::spawn(async move {
            loop {
                let current_relay = relay_watch_ep.active_relay_url();
                let mut changed_to_online = false;
                let mut changed = false;
                if let Ok(mut st) = relay_watch_state.network_status.write() {
                    if st.relay_url != current_relay {
                        changed_to_online = st.relay_url.is_none() && current_relay.is_some();
                        st.relay_url = current_relay.clone();
                        st.online = current_relay.is_some() || st.server_connected;
                        if current_relay.is_some() {
                            st.last_error = None;
                            st.status_text = if st.server_connected {
                                "Çevrimiçi · P2P + HTTPS 443 Hazır".to_string()
                            } else if st.dht_published {
                                "Çevrimiçi · P2P/DHT Yayınlandı".to_string()
                            } else {
                                "Çevrimiçi · P2P/Relay hazır".to_string()
                            };
                        }
                        changed = true;
                    }
                }
                if changed {
                    if let Some(lan_ref) = relay_watch_state.lan.lock().await.as_ref() {
                        let (qport, daddrs) = relay_watch_ep.local_direct_addrs();
                        lan_ref.update_network_addrs(qport, daddrs, current_relay.clone());
                    }
                    relay_watch_state.emit_network_status(&relay_watch_app);
                    if changed_to_online {
                        relay_watch_state.heartbeat_notify.notify_one();
                        let _ = relay_watch_state
                            .publish_directory_now(Some(&relay_watch_app))
                            .await;
                    }
                }
                let sleep_secs = if current_relay.is_some() { 60 } else { 5 };
                tokio::time::sleep(Duration::from_secs(sleep_secs)).await;
            }
        });

        // 4. Initialize serverless global Pkarr DHT directory & republish periodically.
        match DirectoryService::new() {
            Ok(dir) => {
                *self.directory.lock().await = Some(dir);
                {
                    let mut st = self.network_status.write().unwrap();
                    st.dht_ready = true;
                    if !st.server_connected && st.online && st.relay_url.is_none() {
                        st.status_text = "Çevrimiçi · P2P/DHT hazır".to_string();
                    }
                }
                self.emit_network_status(&app);

                let pub_state = Arc::clone(&self);
                let pub_app = app.clone();
                tokio::spawn(async move {
                    // Retry quickly at startup and keep retrying every 10s until initial publish succeeds.
                    let mut attempts = 0u32;
                    loop {
                        if pub_state.publish_directory_now(Some(&pub_app)).await {
                            break;
                        }
                        let wait_secs = match attempts {
                            0 => 3,
                            1 => 6,
                            _ => 10,
                        };
                        attempts = attempts.saturating_add(1);
                        tokio::time::sleep(Duration::from_secs(wait_secs)).await;
                    }
                    // Periodically republish every 15 minutes so relay/DHT TTL stays fresh.
                    loop {
                        tokio::time::sleep(Duration::from_secs(15 * 60)).await;
                        let _ = pub_state.publish_directory_now(Some(&pub_app)).await;
                    }
                });
            }
            Err(e) => {
                warn!("DirectoryService init failed (LAN/EndpointId still active): {e}");
            }
        }
    }

    pub fn update_alias_and_persist(&self, alias: Option<DeviceAlias>) -> Result<(), String> {
        {
            let mut id = self
                .identity
                .write()
                .map_err(|_| "Identity lock error".to_string())?;
            id.alias = alias;
        }
        self.save_identity()?;
        if let Ok(mut v) = self.vault.write() {
            v.data.settings.alias_prompt_done = true;
        }
        let _ = self.save_vault();
        Ok(())
    }

    pub fn restore_identity_from_recovery(
        &self,
        alias: DeviceAlias,
        restored_device_id: Option<DeviceId>,
    ) -> Result<(), String> {
        {
            let mut id = self
                .identity
                .write()
                .map_err(|_| "Identity lock error".to_string())?;
            id.alias = Some(alias);
            if let Some(did) = restored_device_id {
                id.device_id = did;
            }
        }
        self.save_identity()?;
        if let Ok(mut v) = self.vault.write() {
            v.data.settings.alias_prompt_done = true;
        }
        let _ = self.save_vault();
        Ok(())
    }

    /// Checks (and consumes) a pending reverse-connection auto-accept from `request_switch_sides`.
    pub async fn take_switch_accept(&self, caller_id: &str, caller_alias: Option<&str>) -> bool {
        let mut guard = self.pending_switch_accept.lock().await;
        let Some((expected, expires_at)) = guard.as_ref() else {
            return false;
        };
        if Instant::now() > *expires_at {
            *guard = None;
            return false;
        }
        let exp_norm = norm_peer_key(expected);
        let id_match = norm_peer_key(caller_id) == exp_norm;
        let alias_match = caller_alias
            .map(norm_peer_key)
            .is_some_and(|a| a == exp_norm);
        if id_match || alias_match {
            *guard = None;
            true
        } else {
            false
        }
    }

    pub async fn disconnect_all_sessions(&self) {
        let host_senders: Vec<watch::Sender<bool>> = {
            let mut guard = self.host_sessions.lock().await;
            guard.drain().map(|(_, tx)| tx).collect()
        };
        for tx in host_senders {
            let _ = tx.send(true);
        }

        let clients: Vec<ClientSession> = {
            let mut guard = self.client_sessions.lock().await;
            guard.drain().map(|(_, cs)| cs).collect()
        };
        for cs in clients {
            let _ = cs.control_tx.try_send(desk_core::ControlMessage::Disconnect {
                reason: "Oturum sistem tepsisinden sonlandırıldı.".into(),
            });
            cs.abort_handle.abort();
        }
    }

    pub fn record_recent_session(
        &self,
        target: String,
        display_name: String,
        device_id: Option<String>,
        alias: Option<String>,
    ) {
        let canonical_target = alias.clone().unwrap_or(target);
        if let Ok(mut v) = self.vault.write() {
            if v.locked {
                return;
            }
            v.data.recent.retain(|r| {
                !same_recent_peer(r, &canonical_target, device_id.as_deref(), alias.as_deref())
            });
            v.data.recent.insert(
                0,
                desk_core::RecentSession {
                    target: canonical_target,
                    display_name,
                    device_id,
                    alias,
                    connected_at_ms: now_ms(),
                    duration_secs: 0,
                },
            );
            v.data.recent.truncate(15);
        }
        let _ = self.save_vault();
    }
}

fn load_or_create_identity(data_dir: &Path) -> Result<DeviceIdentity, String> {
    let path = data_dir.join(IDENTITY_FILE);
    if path.exists() {
        let text = fs::read_to_string(&path)
            .map_err(|e| format!("Kimlik dosyası okunamadı: {e}"))?;
        if let Ok(id) = serde_json::from_str::<DeviceIdentity>(&text) {
            return Ok(id);
        }
    }

    let device_id = DeviceId::generate_random().map_err(|e| e.to_string())?;
    let mut sk_bytes = [0u8; 32];
    getrandom::fill(&mut sk_bytes).map_err(|e| format!("Anahtar üretilemedi: {e}"))?;
    let sk = iroh::SecretKey::from_bytes(&sk_bytes);
    let endpoint_id = hex::encode(sk.public().as_bytes());
    let id = DeviceIdentity {
        device_id,
        alias: None,
        secret_key_hex: hex::encode(sk_bytes),
        endpoint_id,
        hostname: detect_hostname(),
    };
    let json = serde_json::to_string_pretty(&id).map_err(|e| e.to_string())?;
    fs::write(&path, json).map_err(|e| format!("Kimlik dosyası yazılamadı: {e}"))?;
    Ok(id)
}

fn load_or_create_device_key(data_dir: &Path) -> Result<Vec<u8>, String> {
    let path = data_dir.join(DEVICE_KEY_FILE);
    if path.exists() {
        let data = fs::read(&path).map_err(|e| e.to_string())?;
        if data.len() == 32 {
            return Ok(data);
        }
    }
    let mut key = vec![0u8; 32];
    getrandom::fill(&mut key).map_err(|e| e.to_string())?;
    fs::write(&path, &key).map_err(|e| e.to_string())?;
    Ok(key)
}

#[allow(dead_code)]
fn _unused_permissions_check(_p: SessionPermissions) {}
