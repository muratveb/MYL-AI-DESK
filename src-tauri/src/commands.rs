use std::collections::HashMap;
use std::sync::Arc;

use desk_core::{
    AppSettings, ControlMessage, DeviceAlias, DeviceId, Folder, InputEvent, QualityPreset,
    RecentSession, SavedDevice, TrustedPeer,
};
use desk_crypto::hash_unattended_password;
use serde::Serialize;
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{AppHandle, State};
use uuid::Uuid;

use crate::client::{ConnectErrorPayload, SessionStarted, connect_to_peer};
use crate::state::{AppState, IncomingDecision, NetworkPeerView, NetworkStatus};

#[derive(Debug, Clone, Serialize)]
pub struct IdentityView {
    pub device_id: String,
    pub device_id_formatted: String,
    pub alias: Option<String>,
    pub endpoint_id: String,
    pub fingerprint: String,
    pub hostname: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct BootstrapState {
    pub app_version: String,
    pub identity: IdentityView,
    pub network: NetworkStatus,
    pub install_status: crate::installer::InstallStatus,
    pub folders: Vec<Folder>,
    pub devices: Vec<SavedDevice>,
    pub trusted_peers: HashMap<String, TrustedPeer>,
    pub recent: Vec<RecentSession>,
    pub settings: AppSettings,
    pub network_peers: Vec<NetworkPeerView>,
}

fn make_identity_view(state: &AppState) -> IdentityView {
    let id = state.identity.read().unwrap();
    IdentityView {
        device_id: id.device_id.as_str().to_string(),
        device_id_formatted: id.device_id.formatted(),
        alias: id.alias.as_ref().map(|a| a.to_string()),
        endpoint_id: id.endpoint_id.clone(),
        fingerprint: id.safety_fingerprint(),
        hostname: id.hostname.clone(),
    }
}

fn normalize_target_cmp(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace() && *c != '-' && *c != '_')
        .collect::<String>()
        .to_ascii_lowercase()
}

#[tauri::command]
pub async fn get_bootstrap_state(state: State<'_, Arc<AppState>>) -> Result<BootstrapState, String> {
    let identity = make_identity_view(&state);
    let network = state.network_status.read().unwrap().clone();
    let install_status = crate::installer::get_install_status();
    let live = match state.lan.lock().await.as_ref() {
        Some(lan) => lan.list_peers(),
        None => Vec::new(),
    };
    let network_peers = state.merge_and_list_network_peers(&live);

    let v = state.vault.read().unwrap();
    Ok(BootstrapState {
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        identity,
        network,
        install_status,
        folders: v.data.folders.clone(),
        devices: v.data.devices.clone(),
        trusted_peers: v.data.trusted_peers.clone(),
        recent: v.data.recent.clone(),
        settings: v.data.settings.clone(),
        network_peers,
    })
}

#[tauri::command]
pub async fn get_install_status() -> Result<crate::installer::InstallStatus, String> {
    Ok(crate::installer::get_install_status())
}

#[tauri::command]
pub async fn install_app(
    options: crate::installer::InstallOptions,
) -> Result<crate::installer::InstallResult, String> {
    tokio::task::spawn_blocking(move || crate::installer::install_app(options))
        .await
        .map_err(|e| format!("Kurulum görevi hatası: {e}"))?
}

#[tauri::command]
pub async fn launch_installed_app() -> Result<(), String> {
    tokio::task::spawn_blocking(crate::installer::launch_installed_app)
        .await
        .map_err(|e| format!("Başlatma hatası: {e}"))?
}

#[tauri::command]
pub async fn uninstall_app() -> Result<String, String> {
    tokio::task::spawn_blocking(crate::installer::uninstall_app)
        .await
        .map_err(|e| format!("Kaldırma hatası: {e}"))?
}

#[tauri::command]
pub async fn republish_directory(
    state: State<'_, Arc<AppState>>,
    app: AppHandle,
) -> Result<bool, String> {
    Ok(state.publish_directory_now(Some(&app)).await)
}

#[derive(Debug, Clone, Serialize)]
pub struct NetworkDiagnosticsReport {
    pub iroh_online: bool,
    pub relay_url: Option<String>,
    pub proxy_detected: Option<String>,
    pub direct_ticket: String,
    pub internet_ok: bool,
    pub server_ok: bool,
    pub any_relay_ok: bool,
    pub checks: Vec<desk_net::RelayDiagResult>,
    pub summary_tr: String,
}

async fn probe_raw_tcp(registry_url: &str) -> desk_net::RelayDiagResult {
    let parsed = reqwest::Url::parse(registry_url.trim());
    let (host, port) = match parsed {
        Ok(u) => {
            let h = u.host_str().unwrap_or("muratyalcin.com.tr").to_string();
            let p = u.port_or_known_default().unwrap_or(443);
            (h, p)
        }
        Err(_) => ("muratyalcin.com.tr".to_string(), 443),
    };
    let name = format!("Ham TCP:{port} ({host})");
    let url = format!("tcp://{host}:{port}");
    let start = std::time::Instant::now();
    match tokio::time::timeout(
        std::time::Duration::from_secs(5),
        tokio::net::TcpStream::connect((host.as_str(), port)),
    )
    .await
    {
        Ok(Ok(_stream)) => desk_net::RelayDiagResult {
            name,
            url,
            ok: true,
            status: Some(port),
            latency_ms: start.elapsed().as_millis() as u64,
            error: None,
        },
        Ok(Err(e)) => {
            let os_part = e
                .raw_os_error()
                .map(|c| format!(" [os error {c}]"))
                .unwrap_or_default();
            desk_net::RelayDiagResult {
                name,
                url,
                ok: false,
                status: None,
                latency_ms: start.elapsed().as_millis() as u64,
                error: Some(format!("{e}{os_part}")),
            }
        }
        Err(_) => desk_net::RelayDiagResult {
            name,
            url,
            ok: false,
            status: None,
            latency_ms: start.elapsed().as_millis() as u64,
            error: Some("TCP bağlantı zaman aşımı (5 sn)".to_string()),
        },
    }
}

async fn probe_windows_curl(registry_url: &str) -> Option<desk_net::RelayDiagResult> {
    #[cfg(windows)]
    {
        let base = registry_url.trim().trim_end_matches('/');
        if base.is_empty() {
            return None;
        }
        let target_url = format!("{base}/api/v1/health");
        let name = "Windows curl.exe (Sistem HTTPS)".to_string();
        let res = tokio::task::spawn_blocking(move || {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            let start = std::time::Instant::now();
            match std::process::Command::new("curl.exe")
                .args([
                    "-sS",
                    "-o",
                    "NUL",
                    "-w",
                    "%{http_code}",
                    "--max-time",
                    "6",
                    &target_url,
                ])
                .creation_flags(CREATE_NO_WINDOW)
                .output()
            {
                Ok(out) => {
                    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    let status = stdout.parse::<u16>().ok().filter(|&c| c > 0);
                    let ok = out.status.success()
                        && status.map(|c| (200..300).contains(&c)).unwrap_or(false);
                    let error = if ok {
                        None
                    } else if !stderr.is_empty() {
                        Some(stderr)
                    } else if let Some(code) = status {
                        Some(format!("HTTP {code}"))
                    } else {
                        Some(format!("curl.exe çıkış kodu: {:?}", out.status.code()))
                    };
                    desk_net::RelayDiagResult {
                        name,
                        url: target_url,
                        ok,
                        status,
                        latency_ms: start.elapsed().as_millis() as u64,
                        error,
                    }
                }
                Err(e) => desk_net::RelayDiagResult {
                    name,
                    url: target_url,
                    ok: false,
                    status: None,
                    latency_ms: start.elapsed().as_millis() as u64,
                    error: Some(format!("curl.exe çalıştırılamadı: {e}")),
                },
            }
        })
        .await;
        return res.ok();
    }
    #[cfg(not(windows))]
    {
        let _ = registry_url;
        None
    }
}

#[tauri::command]
pub async fn diagnose_network(
    state: State<'_, Arc<AppState>>,
    app: AppHandle,
) -> Result<NetworkDiagnosticsReport, String> {
    let relay_url = state
        .endpoint
        .lock()
        .await
        .as_ref()
        .and_then(|ep| ep.active_relay_url());
    let eid = state.identity.read().unwrap().endpoint_id.clone();
    let proxy_detected = desk_net::detect_system_proxy_url();
    let direct_ticket = match &relay_url {
        Some(r) => format!("myl1:{eid}@{r}"),
        None => eid,
    };

    let settings = state.current_settings();
    let dir = match state.directory.lock().await.clone() {
        Some(d) => d,
        None => desk_net::DirectoryService::new()?,
    };

    let (reg_check, tcp_check, curl_check, mut pkarr_checks) = tokio::join!(
        crate::registry::check_health(&settings.registry_url),
        probe_raw_tcp(&settings.registry_url),
        probe_windows_curl(&settings.registry_url),
        dir.diagnose(),
    );

    let reg_ok = reg_check.ok;
    let curl_ok = curl_check.as_ref().map(|c| c.ok).unwrap_or(false);

    let internet_check = pkarr_checks
        .iter()
        .position(|c| c.name.starts_with("Genel"))
        .map(|idx| pkarr_checks.remove(idx));
    let internet_ok = internet_check.as_ref().map(|c| c.ok).unwrap_or(false);
    let any_relay_ok = pkarr_checks.iter().any(|c| c.ok);
    let iroh_online = relay_url.is_some();

    let mut checks = Vec::with_capacity(pkarr_checks.len() + 4);
    if let Some(ic) = internet_check {
        checks.push(ic);
    }
    checks.push(reg_check);
    checks.push(tcp_check);
    if let Some(cc) = curl_check {
        checks.push(cc);
    }
    checks.extend(pkarr_checks);

    let all_errors_lower = checks
        .iter()
        .filter_map(|c| c.error.as_deref())
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();

    let summary_tr = if reg_ok && iroh_online {
        let _ = state.publish_directory_now(Some(&app)).await;
        "Bağlantı tamamen sağlıklı! Hem P2P (iroh) hem MYL AI DESK HTTPS-443 tüneli aktif."
            .to_string()
    } else if reg_ok {
        "MYL AI DESK HTTPS-443 Tüneli Çevrimiçi! Kurumsal ağda UDP/iroh kapalı olsa bile muratyalcin.com.tr üzerinden uzaktan bağlantı kurulabilir."
            .to_string()
    } else if iroh_online && any_relay_ok {
        let _ = state.publish_directory_now(Some(&app)).await;
        "Bağlantı sağlıklı! iroh relay ve Pkarr HTTPS dizin sunucuları erişilebilir durumda."
            .to_string()
    } else if all_errors_lower.contains("10013")
        || all_errors_lower.contains("erişim engellendi")
        || all_errors_lower.contains("access is denied")
        || all_errors_lower.contains("permission denied")
    {
        "Windows güvenlik duvarı / WFP çekirdek filtresi MYL-AI-DESK.exe'nin soket açmasını engelliyor (OS 10013). Not: simplewall penceresi kapalı olsa bile WFP kuralları çekirdekte aktif kalabilir — simplewall'ı açıp 'Filtreleri devre dışı bırak' yapın veya MYL-AI-DESK.exe'ye izin verin."
            .to_string()
    } else if curl_ok {
        "Windows curl.exe sunucuya ulaşabiliyor ancak MYL-AI-DESK.exe engelleniyor. Güvenlik duvarı, simplewall WFP çekirdek kuralı veya antivirüs üzerinden MYL-AI-DESK.exe'ye giden bağlantı izni verin."
            .to_string()
    } else if all_errors_lower.contains("407") || all_errors_lower.contains("proxy") {
        "Kurumsal proxy engeli veya proxy kimlik doğrulaması (HTTP 407) tespit edildi. Ayrıntı aşağıdaki test satırlarında."
            .to_string()
    } else if all_errors_lower.contains("cert")
        || all_errors_lower.contains("ssl")
        || all_errors_lower.contains("tls")
        || all_errors_lower.contains("trust")
        || all_errors_lower.contains("schannel")
        || all_errors_lower.contains("0x8009")
        || all_errors_lower.contains("0x800b")
    {
        "Kurumsal HTTPS/SSL sertifika doğrulama hatası tespit edildi. Ayrıntı aşağıdaki test satırlarında."
            .to_string()
    } else if !internet_ok {
        "MYL-AI-DESK.exe internete çıkamıyor. Tam hata sebebi aşağıdaki satırlarda listelenmiştir — raporu kopyalayıp inceleyebilirsiniz."
            .to_string()
    } else {
        "Genel internet açık ancak MYL AI DESK sunucusu ve dizin relayleri yanıt vermedi. Aşağıdaki hata ayrıntılarını inceleyin."
            .to_string()
    };

    Ok(NetworkDiagnosticsReport {
        iroh_online,
        relay_url,
        proxy_detected,
        direct_ticket,
        internet_ok,
        server_ok: reg_ok,
        any_relay_ok: reg_ok || any_relay_ok,
        checks,
        summary_tr,
    })
}

#[tauri::command]
pub async fn set_alias(
    alias: String,
    state: State<'_, Arc<AppState>>,
    app: AppHandle,
) -> Result<IdentityView, String> {
    let trimmed = alias.trim();
    let parsed = if trimmed.is_empty() {
        None
    } else {
        Some(DeviceAlias::normalize(trimmed).map_err(|e| e.to_string())?)
    };
    state.update_alias_and_persist(parsed.clone())?;

    if let Some(lan) = state.lan.lock().await.as_ref() {
        lan.update_alias(parsed.map(|a| a.to_string()));
    }
    let state_pub = Arc::clone(&state);
    let app_pub = app.clone();
    tokio::spawn(async move {
        let _ = state_pub.publish_directory_now(Some(&app_pub)).await;
    });

    Ok(make_identity_view(&state))
}

#[derive(Debug, Clone, Serialize)]
pub struct ClaimAliasResponse {
    pub identity: IdentityView,
    pub email: String,
    pub recovery_key: String,
    pub claimed_at_ms: u64,
    pub mail_delivery_mode: String,
    pub mail_sent: bool,
}

#[tauri::command]
pub async fn check_alias_availability(
    name: String,
    state: State<'_, Arc<AppState>>,
) -> Result<crate::registry::AliasCheckResult, String> {
    let url = state.current_settings().registry_url;
    let device_id = state.identity.read().unwrap().device_id.as_str().to_string();
    let res = crate::registry::check_alias(&url, &name, &device_id).await;
    if res.server_reachable {
        return Ok(res);
    }

    // Offline registry fallback: validate locally and check global Pkarr DHT directly.
    let normalized = match DeviceAlias::normalize(&name) {
        Ok(a) => a,
        Err(e) => {
            return Ok(crate::registry::AliasCheckResult {
                normalized: None,
                valid: false,
                available: false,
                reason: Some(e.to_string()),
                server_reachable: false,
            });
        }
    };

    let dir_opt = state.directory.lock().await.clone();
    if let Some(dir) = dir_opt
        && let Some(existing) = dir.resolve("alias", normalized.as_str()).await
        && existing.device_id != device_id
    {
        return Ok(crate::registry::AliasCheckResult {
            normalized: Some(normalized.to_string()),
            valid: true,
            available: false,
            reason: Some("Bu isim P2P/DHT ağında başka bir cihazda kayıtlı.".into()),
            server_reachable: false,
        });
    }

    Ok(crate::registry::AliasCheckResult {
        normalized: Some(normalized.to_string()),
        valid: true,
        available: true,
        reason: Some("Merkezi sunucu çevrimdışı · P2P/DHT üzerinden kaydedilebilir".into()),
        server_reachable: false,
    })
}

#[tauri::command]
pub async fn claim_alias(
    name: String,
    email: String,
    state: State<'_, Arc<AppState>>,
    app: AppHandle,
) -> Result<ClaimAliasResponse, String> {
    let normalized = DeviceAlias::normalize(&name).map_err(|e| e.to_string())?;
    let valid_email = desk_core::validate_email(&email).map_err(|e| e.to_string())?;
    let url = state.current_settings().registry_url;
    let (device_id, endpoint_id, hostname) = {
        let id = state.identity.read().unwrap();
        (
            id.device_id.as_str().to_string(),
            id.endpoint_id.clone(),
            id.hostname.clone(),
        )
    };

    let (recovery_key, claimed_at_ms, mail_delivery_mode, mail_sent) = match crate::registry::claim_alias(
        &url,
        normalized.as_str(),
        &valid_email,
        &device_id,
        &endpoint_id,
        &hostname,
    )
    .await
    {
        Ok(res) => (
            res.recovery_key,
            res.claimed_at_ms,
            res.mail_delivery_mode,
            res.mail_sent,
        ),
        Err(err) if err.contains("bağlanılamadı") || err.contains("ayarlı değil") => {
            // Check DHT collision before saving offline so we don't steal an active peer's alias.
            if let Some(dir) = state.directory.lock().await.clone()
                && let Some(existing) = dir.resolve("alias", normalized.as_str()).await
                && existing.device_id != device_id
            {
                return Err("Bu isim P2P/DHT ağında başka bir cihaz tarafından kullanılıyor.".into());
            }
            let local_key = desk_core::generate_recovery_key_64().map_err(|e| e.to_string())?;
            (
                local_key,
                crate::state::now_ms(),
                "p2p_offline".to_string(),
                false,
            )
        }
        Err(err) => return Err(err),
    };

    state.update_alias_and_persist(Some(normalized.clone()))?;
    if let Some(lan) = state.lan.lock().await.as_ref() {
        lan.update_alias(Some(normalized.to_string()));
    }
    let state_pub = Arc::clone(&state);
    let app_pub = app.clone();
    tokio::spawn(async move {
        let _ = state_pub.publish_directory_now(Some(&app_pub)).await;
    });

    Ok(ClaimAliasResponse {
        identity: make_identity_view(&state),
        email: valid_email,
        recovery_key,
        claimed_at_ms,
        mail_delivery_mode,
        mail_sent,
    })
}

#[tauri::command]
pub async fn request_alias_recovery(
    alias: String,
    email: String,
    recovery_key: String,
    state: State<'_, Arc<AppState>>,
) -> Result<crate::registry::RecoveryChallengeResult, String> {
    let normalized = DeviceAlias::normalize(&alias).map_err(|e| e.to_string())?;
    let valid_email = desk_core::validate_email(&email).map_err(|e| e.to_string())?;
    let url = state.current_settings().registry_url;
    crate::registry::request_alias_recovery(&url, normalized.as_str(), &valid_email, &recovery_key)
        .await
}

#[tauri::command]
pub async fn confirm_alias_recovery(
    challenge_id: String,
    otp_code: String,
    restore_device_id: bool,
    state: State<'_, Arc<AppState>>,
    app: AppHandle,
) -> Result<IdentityView, String> {
    let url = state.current_settings().registry_url;
    let (device_id, endpoint_id) = {
        let id = state.identity.read().unwrap();
        (id.device_id.as_str().to_string(), id.endpoint_id.clone())
    };

    let res = crate::registry::confirm_alias_recovery(
        &url,
        &challenge_id,
        &otp_code,
        &endpoint_id,
        &device_id,
        restore_device_id,
    )
    .await?;

    let normalized = DeviceAlias::normalize(&res.alias).map_err(|e| e.to_string())?;
    let restored_did = if restore_device_id {
        DeviceId::parse(&res.restored_device_id).ok()
    } else {
        None
    };
    state.restore_identity_from_recovery(normalized.clone(), restored_did)?;

    if let Some(lan) = state.lan.lock().await.as_ref() {
        lan.update_alias(Some(normalized.to_string()));
    }
    let state_pub = Arc::clone(&state);
    let app_pub = app.clone();
    tokio::spawn(async move {
        let _ = state_pub.publish_directory_now(Some(&app_pub)).await;
    });

    Ok(make_identity_view(&state))
}

#[tauri::command]
pub async fn dismiss_alias_prompt(state: State<'_, Arc<AppState>>) -> Result<(), String> {
    {
        let mut v = state.vault.write().unwrap();
        v.data.settings.alias_prompt_done = true;
    }
    let _ = state.save_vault();
    Ok(())
}

#[tauri::command]
pub async fn update_settings(
    mut settings: AppSettings,
    state: State<'_, Arc<AppState>>,
) -> Result<AppSettings, String> {
    {
        let mut v = state.vault.write().unwrap();
        if v.locked {
            return Err("Kasa kilitli.".into());
        }
        settings.unattended_password_hash = v.data.settings.unattended_password_hash.clone();
        v.data.settings = settings.clone();
    }
    state.save_vault()?;
    Ok(settings)
}

#[tauri::command]
pub async fn set_unattended_password(
    password: String,
    enabled: bool,
    state: State<'_, Arc<AppState>>,
) -> Result<AppSettings, String> {
    let new_hash = if password.trim().is_empty() {
        None
    } else {
        if password.len() < 6 {
            return Err("Gözetimsiz erişim şifresi en az 6 karakter olmalıdır.".into());
        }
        Some(hash_unattended_password(&password).map_err(|e| e.to_string())?)
    };

    let out = {
        let mut v = state.vault.write().unwrap();
        if v.locked {
            return Err("Kasa kilitli.".into());
        }
        if new_hash.is_some() {
            v.data.settings.unattended_password_hash = new_hash;
        }
        v.data.settings.allow_unattended =
            enabled && v.data.settings.unattended_password_hash.is_some();
        v.data.settings.clone()
    };
    state.save_vault()?;
    Ok(out)
}

#[tauri::command]
pub async fn save_folder(
    folder: Folder,
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<Folder>, String> {
    let folders = {
        let mut v = state.vault.write().unwrap();
        if v.locked {
            return Err("Kasa kilitli.".into());
        }
        if let Some(existing) = v.data.folders.iter_mut().find(|f| f.id == folder.id) {
            *existing = folder;
        } else {
            v.data.folders.push(folder);
        }
        v.data.folders.clone()
    };
    state.save_vault()?;
    Ok(folders)
}

#[tauri::command]
pub async fn delete_folder(
    folder_id: String,
    state: State<'_, Arc<AppState>>,
) -> Result<(Vec<Folder>, Vec<SavedDevice>), String> {
    let res = {
        let mut v = state.vault.write().unwrap();
        if v.locked {
            return Err("Kasa kilitli.".into());
        }
        v.data.folders.retain(|f| f.id != folder_id);
        for d in &mut v.data.devices {
            if d.folder_id.as_deref() == Some(&folder_id) {
                d.folder_id = None;
            }
        }
        (v.data.folders.clone(), v.data.devices.clone())
    };
    state.save_vault()?;
    Ok(res)
}

#[tauri::command]
pub async fn save_device(
    device: SavedDevice,
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<SavedDevice>, String> {
    let devices = {
        let mut v = state.vault.write().unwrap();
        if v.locked {
            return Err("Kasa kilitli.".into());
        }
        if let Some(existing) = v.data.devices.iter_mut().find(|d| d.id == device.id) {
            *existing = device;
        } else {
            v.data.devices.push(device);
        }
        v.data.devices.clone()
    };
    state.save_vault()?;
    Ok(devices)
}

#[tauri::command]
pub async fn delete_device(
    device_id: String,
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<SavedDevice>, String> {
    let devices = {
        let mut v = state.vault.write().unwrap();
        if v.locked {
            return Err("Kasa kilitli.".into());
        }
        v.data.devices.retain(|d| d.id != device_id);
        v.data.devices.clone()
    };
    state.save_vault()?;
    Ok(devices)
}

#[tauri::command]
pub async fn toggle_favorite(
    target: String,
    name: String,
    device_id: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<SavedDevice>, String> {
    let norm_target = normalize_target_cmp(&target);
    let norm_id = device_id.as_deref().map(normalize_target_cmp);

    let devices = {
        let mut v = state.vault.write().unwrap();
        if v.locked {
            return Err("Kasa kilitli.".into());
        }
        let found = v.data.devices.iter_mut().find(|d| {
            let dt = normalize_target_cmp(&d.target);
            dt == norm_target || norm_id.as_deref().is_some_and(|id| dt == id)
        });
        if let Some(dev) = found {
            dev.favorite = !dev.favorite;
        } else {
            v.data.devices.push(SavedDevice {
                id: Uuid::new_v4().to_string(),
                folder_id: None,
                name: if name.trim().is_empty() {
                    target.clone()
                } else {
                    name
                },
                target,
                tags: Vec::new(),
                notes: String::new(),
                saved_password: None,
                preferred_quality: QualityPreset::Auto,
                last_connected_ms: None,
                favorite: true,
            });
        }
        v.data.devices.clone()
    };
    state.save_vault()?;
    Ok(devices)
}

#[tauri::command]
pub async fn remove_trusted_peer(
    key: String,
    state: State<'_, Arc<AppState>>,
) -> Result<HashMap<String, TrustedPeer>, String> {
    let peers = {
        let mut v = state.vault.write().unwrap();
        if v.locked {
            return Err("Kasa kilitli.".into());
        }
        v.data.trusted_peers.remove(&key);
        v.data.trusted_peers.clone()
    };
    state.save_vault()?;
    Ok(peers)
}

#[tauri::command]
pub async fn list_network_peers(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<NetworkPeerView>, String> {
    let live = match state.lan.lock().await.as_ref() {
        Some(lan) => lan.list_peers(),
        None => Vec::new(),
    };
    Ok(state.merge_and_list_network_peers(&live))
}

#[tauri::command]
pub async fn save_device_password(
    target: String,
    name: String,
    password: String,
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<SavedDevice>, String> {
    let norm_target = normalize_target_cmp(&target);
    let devices = {
        let mut v = state.vault.write().unwrap();
        if v.locked {
            return Err("Kasa kilitli.".into());
        }
        if let Some(dev) = v
            .data
            .devices
            .iter_mut()
            .find(|d| normalize_target_cmp(&d.target) == norm_target)
        {
            dev.saved_password = Some(password);
        } else {
            v.data.devices.push(SavedDevice {
                id: Uuid::new_v4().to_string(),
                folder_id: None,
                name: if name.trim().is_empty() {
                    target.clone()
                } else {
                    name
                },
                target,
                tags: Vec::new(),
                notes: String::new(),
                saved_password: Some(password),
                preferred_quality: QualityPreset::Auto,
                last_connected_ms: None,
                favorite: false,
            });
        }
        v.data.devices.clone()
    };
    state.save_vault()?;
    Ok(devices)
}

#[tauri::command]
pub async fn connect_remote(
    target: String,
    password: Option<String>,
    trust_override: bool,
    manual_consent: Option<bool>,
    frame_channel: Channel<InvokeResponseBody>,
    state: State<'_, Arc<AppState>>,
    app: AppHandle,
) -> Result<SessionStarted, ConnectErrorPayload> {
    connect_to_peer(
        Arc::clone(&state),
        app,
        target,
        password,
        trust_override,
        manual_consent.unwrap_or(false),
        frame_channel,
    )
    .await
}

#[tauri::command]
pub async fn disconnect_remote(
    session_id: String,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    if let Some(sess) = state.client_sessions.lock().await.remove(&session_id) {
        let _ = sess
            .control_tx
            .try_send(ControlMessage::Disconnect {
                reason: "Kullanıcı bağlantıyı kesti.".into(),
            });
        sess.abort_handle.abort();
    }
    Ok(())
}

#[tauri::command]
pub async fn send_input(
    session_id: String,
    event: InputEvent,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    let guard = state.client_sessions.lock().await;
    if let Some(sess) = guard.get(&session_id) {
        let _ = sess.control_tx.try_send(ControlMessage::Input(ev_normalize(event)));
    }
    Ok(())
}

fn ev_normalize(event: InputEvent) -> InputEvent {
    match event {
        InputEvent::MouseMove { x, y } => InputEvent::MouseMove {
            x: x.clamp(0.0, 1.0),
            y: y.clamp(0.0, 1.0),
        },
        other => other,
    }
}

#[tauri::command]
pub async fn select_monitor(
    session_id: String,
    index: usize,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    let guard = state.client_sessions.lock().await;
    if let Some(sess) = guard.get(&session_id) {
        let _ = sess
            .control_tx
            .try_send(ControlMessage::SelectMonitor { index });
    }
    Ok(())
}

#[tauri::command]
pub async fn set_session_quality(
    session_id: String,
    preset: QualityPreset,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    let guard = state.client_sessions.lock().await;
    if let Some(sess) = guard.get(&session_id) {
        let _ = sess
            .control_tx
            .try_send(ControlMessage::SetQuality { preset });
    }
    Ok(())
}

#[tauri::command]
pub async fn adapt_remote_resolution(
    session_id: String,
    width: u32,
    height: u32,
    restore: bool,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    let guard = state.client_sessions.lock().await;
    if let Some(sess) = guard.get(&session_id) {
        let _ = sess.control_tx.try_send(ControlMessage::AdaptResolution {
            width,
            height,
            restore,
        });
    }
    Ok(())
}

#[tauri::command]
pub async fn set_auto_detect_link(
    session_id: String,
    enabled: bool,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    let guard = state.client_sessions.lock().await;
    if let Some(sess) = guard.get(&session_id) {
        let _ = sess
            .control_tx
            .try_send(ControlMessage::SetAutoDetectLink { enabled });
    }
    Ok(())
}

#[tauri::command]
pub async fn sync_clipboard(
    session_id: String,
    text: String,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    let guard = state.client_sessions.lock().await;
    if let Some(sess) = guard.get(&session_id) {
        let _ = sess
            .control_tx
            .try_send(ControlMessage::ClipboardSync { text });
    }
    Ok(())
}

#[tauri::command]
pub async fn respond_incoming(
    request_id: String,
    accept: bool,
    allow_input: bool,
    allow_clipboard: bool,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    if let Some(tx) = state.pending_incoming.lock().await.remove(&request_id) {
        let _ = tx.send(IncomingDecision {
            accepted: accept,
            allow_input,
            allow_clipboard,
        });
    }
    Ok(())
}

#[tauri::command]
pub async fn disconnect_host_session(
    session_id: String,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    if let Some(tx) = state.host_sessions.lock().await.remove(&session_id) {
        let _ = tx.send(true);
    }
    Ok(())
}

#[tauri::command]
pub async fn save_recovery_key_file(
    alias: String,
    device_id_formatted: String,
    recovery_key: String,
) -> Result<String, String> {
    let local_part = alias.split('@').next().unwrap_or("myldesk");
    let safe_name: String = local_part
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        .collect();
    let safe_name = if safe_name.is_empty() {
        "myldesk".to_string()
    } else {
        safe_name
    };
    let filename = format!("myl-ai-desk-kurtarma-{safe_name}.pdf");

    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(std::path::PathBuf::from)
        .ok_or_else(|| "Kullanıcı klasörü bulunamadı.".to_string())?;

    let target_dir = if home.join("Downloads").is_dir() {
        home.join("Downloads")
    } else if home.join("Desktop").is_dir() {
        home.join("Desktop")
    } else {
        home
    };

    let full_path = target_dir.join(filename);
    let pdf_bytes = crate::recovery_pdf::build_recovery_pdf(
        &alias,
        &device_id_formatted,
        &recovery_key,
    );

    std::fs::write(&full_path, pdf_bytes)
        .map_err(|e| format!("PDF dosyası kaydedilemedi: {e}"))?;

    Ok(full_path.display().to_string())
}

#[tauri::command]
pub async fn reply_admin_message(
    body: String,
    state: State<'_, Arc<AppState>>,
) -> Result<crate::registry::AdminMessage, String> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Err("Mesaj boş olamaz.".into());
    }
    if trimmed.chars().count() > 2000 {
        return Err("Mesaj en fazla 2000 karakter olabilir.".into());
    }
    let reg_url = state.current_settings().registry_url;
    let (device_id, sender_name) = {
        let id = state.identity.read().unwrap();
        let name = id
            .alias
            .as_ref()
            .map(|a| a.to_string())
            .unwrap_or_else(|| id.hostname.clone());
        (id.device_id.as_str().to_string(), name)
    };
    crate::registry::send_device_reply(&reg_url, &device_id, &sender_name, trimmed).await
}

#[tauri::command]
pub async fn check_peers_online_status(
    targets: Vec<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<HashMap<String, crate::registry::DeviceOnlineStatus>, String> {
    let reg_url = state.current_settings().registry_url;
    Ok(crate::registry::check_devices_status(&reg_url, targets).await)
}

#[tauri::command]
pub async fn check_app_update(
    state: State<'_, Arc<AppState>>,
) -> Result<crate::updater::UpdateInfo, String> {
    let reg_url = state.current_settings().registry_url;
    crate::updater::check_for_update(&reg_url).await
}

#[tauri::command]
pub async fn install_app_update(
    download_url: String,
    version: String,
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    quit_flag: State<'_, crate::QuitFlag>,
) -> Result<(), String> {
    crate::updater::download_and_apply_update(
        download_url,
        version,
        app,
        Arc::clone(&state),
        Arc::clone(&quit_flag.0),
    )
    .await
}

#[tauri::command]
pub async fn cancel_auto_update(
    version: String,
    cancel: State<'_, crate::AutoUpdateCancelState>,
) -> Result<(), String> {
    *cancel.0.write().await = Some(version);
    Ok(())
}

#[tauri::command]
pub async fn get_captive_portal_state(
    state: State<'_, Arc<AppState>>,
) -> Result<crate::captive_portal::CaptivePortalView, String> {
    Ok(crate::captive_portal::build_view(&state))
}

#[tauri::command]
pub async fn save_captive_portal_config(
    enabled: bool,
    username: String,
    password: Option<String>,
    portal_url: Option<String>,
    check_interval_secs: Option<u64>,
    clear_password: Option<bool>,
    state: State<'_, Arc<AppState>>,
    app: AppHandle,
) -> Result<crate::captive_portal::CaptivePortalView, String> {
    let trimmed_url = portal_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    if let Some(ref u) = trimmed_url {
        let parsed = reqwest::Url::parse(u)
            .map_err(|_| "Portal adresi geçerli bir HTTP/HTTPS URL olmalıdır.".to_string())?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err("Portal adresi http:// veya https:// ile başlamalıdır.".into());
        }
    }

    let interval = check_interval_secs.unwrap_or(60).clamp(20, 600);
    let trimmed_user = username.trim().to_string();

    {
        let mut v = state.vault.write().map_err(|_| "Vault lock error".to_string())?;
        if v.locked {
            return Err("Kasa kilitli.".into());
        }
        let cp = &mut v.data.captive_portal;
        cp.enabled = enabled;
        cp.username = trimmed_user;
        cp.portal_url = trimmed_url;
        cp.check_interval_secs = interval;
        if clear_password == Some(true) {
            cp.password = None;
        } else if let Some(pw) = password
            && !pw.is_empty()
        {
            cp.password = Some(pw);
        }
    }
    state.save_vault()?;
    crate::captive_portal::reset_lockout_and_emit(&state, &app, enabled);
    state.captive_notify.notify_one();
    Ok(crate::captive_portal::build_view(&state))
}

#[tauri::command]
pub async fn test_captive_portal_now(
    state: State<'_, Arc<AppState>>,
    app: AppHandle,
) -> Result<crate::captive_portal::CaptivePortalView, String> {
    Ok(crate::captive_portal::run_captive_portal_check_now(&state, &app).await)
}

#[tauri::command]
pub async fn open_external_url(url: String) -> Result<(), String> {
    let trimmed = url.trim();
    if !trimmed.starts_with("https://") && !trimmed.starts_with("http://") {
        return Err("Yalnızca HTTP/HTTPS bağlantıları açılabilir.".into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::process::Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", trimmed])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("Bağlantı açılamadı: {e}"))?;
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("/usr/bin/open")
            .arg(trimmed)
            .spawn()
            .map_err(|e| format!("Bağlantı açılamadı: {e}"))?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(trimmed)
            .spawn()
            .map_err(|e| format!("Bağlantı açılamadı: {e}"))?;
    }
    Ok(())
}

#[tauri::command]
pub async fn request_switch_sides(
    session_id: String,
    peer_target: String,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    let (my_id, my_alias, my_host) = {
        let id = state.identity.read().unwrap();
        (
            id.device_id.as_str().to_string(),
            id.alias.as_ref().map(|a| a.to_string()),
            id.hostname.clone(),
        )
    };
    let requester_target = my_alias.clone().unwrap_or(my_id);
    let requester_label = my_alias.unwrap_or(my_host);
    *state.pending_switch_accept.lock().await = Some((
        peer_target,
        std::time::Instant::now() + std::time::Duration::from_secs(20),
    ));
    let guard = state.client_sessions.lock().await;
    if let Some(sess) = guard.get(&session_id) {
        let _ = sess
            .control_tx
            .try_send(ControlMessage::SwitchSidesRequest {
                requester_target,
                requester_label,
            });
        Ok(())
    } else {
        Err("Aktif oturum bulunamadı.".into())
    }
}

#[tauri::command]
pub async fn restart_remote_host(
    session_id: String,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    let guard = state.client_sessions.lock().await;
    if let Some(sess) = guard.get(&session_id) {
        sess.control_tx
            .try_send(ControlMessage::RemoteRestart)
            .map_err(|_| "Yeniden başlatma komutu gönderilemedi.".into())
    } else {
        Err("Aktif oturum bulunamadı.".into())
    }
}

#[tauri::command]
pub async fn mark_remote_clipboard_active(
    session_id: String,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    crate::clipboard_files::mark_remote_clipboard_active(&session_id, &state).await;
    Ok(())
}

#[tauri::command]
pub async fn sync_clipboard_files(
    session_id: String,
    auto_paste: bool,
    force_local: Option<bool>,
    state: State<'_, Arc<AppState>>,
    app: AppHandle,
) -> Result<crate::clipboard_files::SyncFilesResult, String> {
    crate::clipboard_files::sync_clipboard_files_to_session(
        session_id,
        auto_paste,
        force_local.unwrap_or(false),
        Arc::clone(&state),
        app,
    )
    .await
}

#[tauri::command]
pub async fn save_remote_screenshot(
    peer_label: String,
    png_base64: String,
) -> Result<String, String> {
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(png_base64.trim())
        .map_err(|_| "Ekran görüntüsü verisi çözümlenemedi.".to_string())?;
    tokio::task::spawn_blocking(move || {
        crate::clipboard_files::save_screenshot_png(&peer_label, &bytes)
    })
    .await
    .map_err(|e| format!("Kayıt görevi hatası: {e}"))?
}

#[derive(Debug, Clone, Serialize)]
pub struct StartRecordingResult {
    pub recording_id: String,
    pub path: String,
}

#[tauri::command]
pub async fn start_recording_file(
    peer_label: String,
    ext: String,
    state: State<'_, Arc<AppState>>,
) -> Result<StartRecordingResult, String> {
    let (file, path) = tokio::task::spawn_blocking(move || {
        crate::clipboard_files::create_recording_file(&peer_label, &ext)
    })
    .await
    .map_err(|e| e.to_string())??;
    let rec_id = Uuid::new_v4().to_string();
    let path_str = path.display().to_string();
    state
        .recordings
        .lock()
        .await
        .insert(rec_id.clone(), (file, path));
    Ok(StartRecordingResult {
        recording_id: rec_id,
        path: path_str,
    })
}

#[tauri::command]
pub async fn append_recording_chunk(
    recording_id: String,
    chunk_base64: String,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    use base64::Engine as _;
    use std::io::Write as _;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(chunk_base64.trim())
        .map_err(|_| "Video parçası çözümlenemedi.".to_string())?;
    let mut guard = state.recordings.lock().await;
    if let Some((file, _)) = guard.get_mut(&recording_id) {
        file.write_all(&bytes)
            .map_err(|e| format!("Kayıt yazılamadı: {e}"))?;
    }
    Ok(())
}

#[tauri::command]
pub async fn finish_recording_file(
    recording_id: String,
    state: State<'_, Arc<AppState>>,
) -> Result<String, String> {
    use std::io::Write as _;
    let entry = state.recordings.lock().await.remove(&recording_id);
    if let Some((mut file, path)) = entry {
        let _ = file.flush();
        drop(file);
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        if size < 512 {
            let _ = std::fs::remove_file(&path);
            return Err("Ekran kaydı boş oluştu (0 kare). Lütfen tekrar deneyin.".into());
        }
        Ok(path.display().to_string())
    } else {
        Err("Aktif kayıt bulunamadı.".into())
    }
}

#[tauri::command]
pub async fn open_file_location(path: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || crate::clipboard_files::open_path_in_explorer(&path))
        .await
        .map_err(|e| e.to_string())?
}
