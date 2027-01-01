use std::sync::OnceLock;
use std::time::Duration;

use serde::{Deserialize, Serialize};

const SUPABASE_ALIAS_FN_URL: &str =
    "https://ntjgrmuuezjrlbmsmmuw.supabase.co/functions/v1/alias-service";
const SUPABASE_PUBLISHABLE_KEY: &str =
    "sb_publishable__bbIDhr2z0FVd4ysKDw9Pw_KojffhCK";

pub fn http_client() -> reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            desk_net::build_http_client(Duration::from_secs(8)).unwrap_or_default()
        })
        .clone()
}

fn base(url: &str) -> String {
    url.trim().trim_end_matches('/').to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AliasCheckResult {
    pub normalized: Option<String>,
    pub valid: bool,
    pub available: bool,
    pub reason: Option<String>,
    #[serde(default)]
    pub server_reachable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClaimAliasResult {
    pub alias: String,
    pub email: String,
    pub recovery_key: String,
    pub claimed_at_ms: u64,
    pub mail_delivery_mode: String,
    pub mail_sent: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecoveryChallengeResult {
    pub challenge_id: String,
    pub masked_email: String,
    pub expires_in_secs: u64,
    pub delivery_mode: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecoverAliasResult {
    pub alias: String,
    pub restored_device_id: String,
    pub recovered_at_ms: u64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RegistryResolvedPeer {
    pub device_id: String,
    pub alias: Option<String>,
    pub endpoint_id: String,
    #[serde(default)]
    pub relay_url: Option<String>,
    #[serde(default)]
    pub banned: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct HeartbeatPayload {
    pub device_id: String,
    pub endpoint_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relay_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub internal_ip: Option<String>,
    pub hostname: String,
    pub alias: Option<String>,
    pub os: String,
    pub app_version: String,
    pub active_in: i64,
    pub active_out: i64,
    pub active_session_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminMessage {
    pub id: i64,
    pub device_id: String,
    pub sender: String,
    pub sender_name: String,
    pub body: String,
    pub created_at_ms: u64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct HeartbeatReply {
    pub banned: bool,
    pub ban_reason: Option<String>,
    #[serde(default)]
    pub terminate_sessions: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionEventPayload {
    pub session_id: String,
    pub event: String,
    pub caller_device_id: String,
    pub caller_alias: Option<String>,
    pub host_device_id: String,
    pub host_alias: Option<String>,
    pub transport: String,
    pub duration_secs: u64,
}

pub fn current_os_name() -> &'static str {
    #[cfg(target_os = "windows")]
    return "windows";
    #[cfg(target_os = "macos")]
    return "macos";
    #[cfg(target_os = "linux")]
    return "linux";
}

pub async fn check_alias(registry_url: &str, name: &str, device_id: &str) -> AliasCheckResult {
    // 1. Primary: live Supabase Edge Function (`alias-service`)
    if let Ok(sb_url) = reqwest::Url::parse_with_params(
        &format!("{SUPABASE_ALIAS_FN_URL}/check"),
        &[("name", name), ("device_id", device_id)],
    ) && let Ok(r) = http_client()
        .get(sb_url)
        .header("apikey", SUPABASE_PUBLISHABLE_KEY)
        .send()
        .await
        && r.status().is_success()
        && let Ok(mut data) = r.json::<AliasCheckResult>().await
    {
        data.server_reachable = true;
        return data;
    }

    // 2. Fallback: configured cPanel / local registry server
    let b = base(registry_url);
    if b.is_empty() {
        return AliasCheckResult {
            normalized: None,
            valid: false,
            available: false,
            reason: Some("Kayıt sunucusu adresi ayarlı değil.".into()),
            server_reachable: false,
        };
    }
    let url = reqwest::Url::parse_with_params(
        &format!("{b}/api/v1/aliases/check"),
        &[("name", name), ("device_id", device_id)],
    )
    .map_err(|e| e.to_string());
    let Ok(url) = url else {
        return AliasCheckResult {
            normalized: None,
            valid: false,
            available: false,
            reason: Some("Geçersiz kayıt sunucusu adresi.".into()),
            server_reachable: false,
        };
    };
    let resp = http_client().get(url).send().await;
    match resp {
        Ok(r) if r.status().is_success() => match r.json::<AliasCheckResult>().await {
            Ok(mut data) => {
                data.server_reachable = true;
                data
            }
            Err(e) => AliasCheckResult {
                normalized: None,
                valid: false,
                available: false,
                reason: Some(format!("Sunucu yanıtı okunamadı: {e}")),
                server_reachable: false,
            },
        },
        Ok(r) => AliasCheckResult {
            normalized: None,
            valid: false,
            available: false,
            reason: Some(format!("Sunucu hatası: HTTP {}", r.status())),
            server_reachable: true,
        },
        Err(_) => AliasCheckResult {
            normalized: None,
            valid: false,
            available: false,
            reason: Some("Kayıt sunucusuna ulaşılamıyor (çevrimdışı).".into()),
            server_reachable: false,
        },
    }
}

pub async fn claim_alias(
    registry_url: &str,
    alias: &str,
    email: &str,
    device_id: &str,
    endpoint_id: &str,
    hostname: &str,
) -> Result<ClaimAliasResult, String> {
    let payload = serde_json::json!({
        "alias": alias,
        "email": email,
        "device_id": device_id,
        "endpoint_id": endpoint_id,
        "hostname": hostname,
        "os": current_os_name(),
        "app_version": env!("CARGO_PKG_VERSION"),
    });

    // 1. Primary: live Supabase Edge Function (`alias-service`)
    match http_client()
        .post(format!("{SUPABASE_ALIAS_FN_URL}/claim"))
        .header("apikey", SUPABASE_PUBLISHABLE_KEY)
        .json(&payload)
        .send()
        .await
    {
        Ok(resp) => {
            if resp.status().is_success() {
                return resp
                    .json::<ClaimAliasResult>()
                    .await
                    .map_err(|e| format!("Supabase yanıtı okunamadı: {e}"));
            }
            let err_val: serde_json::Value = resp.json().await.unwrap_or_default();
            return Err(err_val["error"]
                .as_str()
                .unwrap_or("Takma ad kaydedilemedi.")
                .to_string());
        }
        Err(_) => {
            // Network unreachable -> fall back to configured registry_url below.
        }
    }

    let b = base(registry_url);
    if b.is_empty() {
        return Err("Kayıt sunucusu adresi ayarlı değil.".into());
    }
    let resp = http_client()
        .post(format!("{b}/api/v1/aliases/claim"))
        .json(&payload)
        .send()
        .await
        .map_err(|_| "Kayıt sunucusuna bağlanılamadı. Sunucunun çalıştığından emin olun.".to_string())?;
    if !resp.status().is_success() {
        let err_val: serde_json::Value = resp.json().await.unwrap_or_default();
        return Err(err_val["error"]
            .as_str()
            .unwrap_or("Takma ad kaydedilemedi.")
            .to_string());
    }
    resp.json::<ClaimAliasResult>()
        .await
        .map_err(|e| format!("Sunucu yanıtı okunamadı: {e}"))
}

pub async fn request_alias_recovery(
    registry_url: &str,
    alias: &str,
    email: &str,
    recovery_key: &str,
) -> Result<RecoveryChallengeResult, String> {
    let payload = serde_json::json!({
        "alias": alias,
        "email": email,
        "recovery_key": recovery_key,
    });

    // 1. Primary: live Supabase Edge Function (`alias-service`)
    match http_client()
        .post(format!("{SUPABASE_ALIAS_FN_URL}/recover/request"))
        .header("apikey", SUPABASE_PUBLISHABLE_KEY)
        .json(&payload)
        .send()
        .await
    {
        Ok(resp) => {
            if resp.status().is_success() {
                return resp
                    .json::<RecoveryChallengeResult>()
                    .await
                    .map_err(|e| format!("Supabase yanıtı okunamadı: {e}"));
            }
            let err_val: serde_json::Value = resp.json().await.unwrap_or_default();
            return Err(err_val["error"]
                .as_str()
                .unwrap_or("Kurtarma doğrulaması başlatılamadı.")
                .to_string());
        }
        Err(_) => {}
    }

    let b = base(registry_url);
    if b.is_empty() {
        return Err("Kayıt sunucusu adresi ayarlı değil.".into());
    }
    let resp = http_client()
        .post(format!("{b}/api/v1/aliases/recover/request"))
        .json(&payload)
        .send()
        .await
        .map_err(|_| "Kayıt sunucusuna bağlanılamadı.".to_string())?;
    if !resp.status().is_success() {
        let err_val: serde_json::Value = resp.json().await.unwrap_or_default();
        return Err(err_val["error"]
            .as_str()
            .unwrap_or("Kurtarma doğrulaması başlatılamadı.")
            .to_string());
    }
    resp.json::<RecoveryChallengeResult>()
        .await
        .map_err(|e| format!("Sunucu yanıtı okunamadı: {e}"))
}

pub async fn confirm_alias_recovery(
    registry_url: &str,
    challenge_id: &str,
    otp_code: &str,
    new_endpoint_id: &str,
    new_device_id: &str,
    restore_original_device_id: bool,
) -> Result<RecoverAliasResult, String> {
    let payload = serde_json::json!({
        "challenge_id": challenge_id,
        "otp_code": otp_code,
        "new_endpoint_id": new_endpoint_id,
        "new_device_id": new_device_id,
        "restore_original_device_id": restore_original_device_id,
    });

    // 1. Primary: live Supabase Edge Function (`alias-service`)
    match http_client()
        .post(format!("{SUPABASE_ALIAS_FN_URL}/recover/confirm"))
        .header("apikey", SUPABASE_PUBLISHABLE_KEY)
        .json(&payload)
        .send()
        .await
    {
        Ok(resp) => {
            if resp.status().is_success() {
                return resp
                    .json::<RecoverAliasResult>()
                    .await
                    .map_err(|e| format!("Supabase yanıtı okunamadı: {e}"));
            }
            let err_val: serde_json::Value = resp.json().await.unwrap_or_default();
            return Err(err_val["error"]
                .as_str()
                .unwrap_or("Doğrulama kodu onaylanamadı.")
                .to_string());
        }
        Err(_) => {}
    }

    let b = base(registry_url);
    if b.is_empty() {
        return Err("Kayıt sunucusu adresi ayarlı değil.".into());
    }
    let resp = http_client()
        .post(format!("{b}/api/v1/aliases/recover/confirm"))
        .json(&payload)
        .send()
        .await
        .map_err(|_| "Kayıt sunucusuna bağlanılamadı.".to_string())?;
    if !resp.status().is_success() {
        let err_val: serde_json::Value = resp.json().await.unwrap_or_default();
        return Err(err_val["error"]
            .as_str()
            .unwrap_or("Doğrulama kodu onaylanamadı.")
            .to_string());
    }
    resp.json::<RecoverAliasResult>()
        .await
        .map_err(|e| format!("Sunucu yanıtı okunamadı: {e}"))
}

pub async fn resolve_target(registry_url: &str, target: &str) -> Option<RegistryResolvedPeer> {
    let trimmed = target.trim();
    let b = base(registry_url);
    if !b.is_empty()
        && let Ok(resp) = http_client()
            .get(format!("{b}/api/v1/resolve/{trimmed}"))
            .send()
            .await
        && resp.status().is_success()
        && let Ok(peer) = resp.json::<RegistryResolvedPeer>().await
    {
        return Some(peer);
    }

    // Fallback: resolve aliases/devices stored in Supabase (`alias-service`)
    let sb_url = reqwest::Url::parse_with_params(
        &format!("{SUPABASE_ALIAS_FN_URL}/resolve"),
        &[("target", trimmed)],
    )
    .ok()?;
    let resp = http_client()
        .get(sb_url)
        .header("apikey", SUPABASE_PUBLISHABLE_KEY)
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.json::<RegistryResolvedPeer>().await.ok()
}

pub async fn send_heartbeat(
    registry_url: &str,
    payload: HeartbeatPayload,
) -> Result<HeartbeatReply, String> {
    let b = base(registry_url);
    if b.is_empty() {
        return Err("Sunucu adresi boş.".into());
    }
    let resp = http_client()
        .post(format!("{b}/api/v1/heartbeat"))
        .json(&payload)
        .send()
        .await
        .map_err(|e| {
            let detail = desk_net::format_error_chain(&e);
            if e.is_timeout() {
                format!("Sunucu zaman aşımı ({detail})")
            } else {
                format!("Sunucu bağlantı hatası: {detail}")
            }
        })?;
    if !resp.status().is_success() {
        return Err(format!("Sunucu HTTP {}", resp.status().as_u16()));
    }
    resp.json::<HeartbeatReply>()
        .await
        .map_err(|e| format!("Sunucu yanıtı okunamadı: {e}"))
}

pub async fn report_session_event(registry_url: String, payload: SessionEventPayload) {
    let b = base(&registry_url);
    if b.is_empty() {
        return;
    }
    let _ = http_client()
        .post(format!("{b}/api/v1/sessions/event"))
        .json(&payload)
        .send()
        .await;
}

pub async fn check_health(registry_url: &str) -> desk_net::RelayDiagResult {
    let b = base(registry_url);
    let url = format!("{b}/api/v1/health");
    let name = "MYL AI DESK Sunucusu".to_string();
    if b.is_empty() {
        return desk_net::RelayDiagResult {
            name,
            url,
            ok: false,
            status: None,
            latency_ms: 0,
            error: Some("Sunucu adresi boş".into()),
        };
    }
    let start = std::time::Instant::now();
    match http_client().get(&url).send().await {
        Ok(resp) => {
            let code = resp.status().as_u16();
            let ok = resp.status().is_success();
            desk_net::RelayDiagResult {
                name,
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
        Err(e) => {
            let detail = desk_net::format_error_chain(&e);
            desk_net::RelayDiagResult {
                name,
                url,
                ok: false,
                status: None,
                latency_ms: start.elapsed().as_millis() as u64,
                error: Some(if e.is_timeout() {
                    format!("Zaman aşımı ({detail})")
                } else {
                    detail
                }),
            }
        }
    }
}

pub async fn ack_admin_messages(registry_url: &str, device_id: &str, up_to_id: i64) {
    let b = base(registry_url);
    if b.is_empty() {
        return;
    }
    let _ = http_client()
        .post(format!("{b}/api/v1/messages/ack"))
        .json(&serde_json::json!({
            "device_id": device_id,
            "up_to_id": up_to_id,
        }))
        .send()
        .await;
}

pub async fn send_device_reply(
    registry_url: &str,
    device_id: &str,
    sender_name: &str,
    body: &str,
) -> Result<AdminMessage, String> {
    let b = base(registry_url);
    if b.is_empty() {
        return Err("Sunucu adresi ayarlı değil.".into());
    }
    let resp = http_client()
        .post(format!("{b}/api/v1/messages/reply"))
        .json(&serde_json::json!({
            "device_id": device_id,
            "sender_name": sender_name,
            "body": body,
        }))
        .send()
        .await
        .map_err(|e| format!("Mesaj gönderilemedi: {}", desk_net::format_error_chain(&e)))?;
    if !resp.status().is_success() {
        let err_val: serde_json::Value = resp.json().await.unwrap_or_default();
        return Err(err_val["error"]
            .as_str()
            .unwrap_or("Mesaj sunucuya iletilemedi.")
            .to_string());
    }
    resp.json::<AdminMessage>()
        .await
        .map_err(|e| format!("Sunucu yanıtı okunamadı: {e}"))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceOnlineStatus {
    pub online: bool,
    #[serde(default)]
    pub last_seen_ms: Option<u64>,
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub alias: Option<String>,
}

pub async fn check_devices_status(
    registry_url: &str,
    targets: Vec<String>,
) -> std::collections::HashMap<String, DeviceOnlineStatus> {
    let b = base(registry_url);
    if b.is_empty() || targets.is_empty() {
        return std::collections::HashMap::new();
    }
    #[derive(Deserialize)]
    struct Reply {
        #[serde(default)]
        statuses: std::collections::HashMap<String, DeviceOnlineStatus>,
    }
    match http_client()
        .post(format!("{b}/api/v1/devices/status"))
        .json(&serde_json::json!({ "targets": targets }))
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => resp
            .json::<Reply>()
            .await
            .map(|r| r.statuses)
            .unwrap_or_default(),
        _ => std::collections::HashMap::new(),
    }
}
