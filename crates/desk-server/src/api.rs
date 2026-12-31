use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use desk_core::{
    DeviceAlias, DeviceId, RECOVERY_KEY_LEN, generate_otp_6, generate_recovery_key_64, mask_email,
    normalize_recovery_key, validate_email,
};
use desk_crypto::{hash_unattended_password, verify_unattended_password};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tower_http::cors::CorsLayer;
use tower_http::services::{ServeDir, ServeFile};

use crate::SCHEMA_SQL;
use crate::mailer::Mailer;
use crate::store::{AliasRecord, DeviceRecord, RecoveryOtpRecord, SessionRecord, Store, now_ms};

const OTP_TTL_MS: u64 = 10 * 60 * 1000;
const OTP_MAX_ATTEMPTS: i64 = 5;

pub struct AppState {
    pub store: Arc<dyn Store>,
    pub mailer: Mailer,
    pub admin_password: String,
    pub admin_tokens: Mutex<HashSet<String>>,
    pub terminate_queue: Mutex<HashSet<String>>,
    pub recovery_limiter: Mutex<HashMap<String, (u32, Option<Instant>)>>,
    pub started_at_ms: u64,
}

impl AppState {
    pub fn new(store: Arc<dyn Store>, admin_password: String) -> Self {
        Self {
            store,
            mailer: Mailer::from_env(),
            admin_password,
            admin_tokens: Mutex::new(HashSet::new()),
            terminate_queue: Mutex::new(HashSet::new()),
            recovery_limiter: Mutex::new(HashMap::new()),
            started_at_ms: now_ms(),
        }
    }

    pub fn with_mailer(store: Arc<dyn Store>, mailer: Mailer, admin_password: String) -> Self {
        Self {
            store,
            mailer,
            admin_password,
            admin_tokens: Mutex::new(HashSet::new()),
            terminate_queue: Mutex::new(HashSet::new()),
            recovery_limiter: Mutex::new(HashMap::new()),
            started_at_ms: now_ms(),
        }
    }

    async fn is_admin(&self, headers: &HeaderMap) -> bool {
        let Some(auth) = headers.get("authorization").and_then(|v| v.to_str().ok()) else {
            return false;
        };
        let Some(token) = auth.strip_prefix("Bearer ").map(str::trim) else {
            return false;
        };
        self.admin_tokens.lock().await.contains(token)
    }
}

fn generate_token() -> String {
    let mut bytes = [0u8; 24];
    let _ = getrandom::fill(&mut bytes);
    hex::encode(bytes)
}

#[derive(Deserialize)]
struct CheckQuery {
    name: String,
    #[serde(default)]
    device_id: Option<String>,
}

#[derive(Serialize)]
struct CheckResponse {
    normalized: Option<String>,
    valid: bool,
    available: bool,
    reason: Option<String>,
}

#[derive(Deserialize)]
struct ClaimRequest {
    alias: String,
    email: String,
    device_id: String,
    endpoint_id: String,
    #[serde(default)]
    hostname: Option<String>,
    #[serde(default)]
    os: Option<String>,
    #[serde(default)]
    app_version: Option<String>,
}

#[derive(Serialize)]
struct ClaimResponse {
    alias: String,
    email: String,
    recovery_key: String,
    claimed_at_ms: u64,
    mail_delivery_mode: String,
    mail_sent: bool,
}

#[derive(Deserialize)]
struct RecoverRequestStep1 {
    alias: String,
    email: String,
    recovery_key: String,
}

#[derive(Serialize)]
struct RecoverChallengeResponse {
    challenge_id: String,
    masked_email: String,
    expires_in_secs: u64,
    delivery_mode: String,
}

#[derive(Deserialize)]
struct RecoverConfirmStep2 {
    challenge_id: String,
    otp_code: String,
    new_endpoint_id: String,
    #[serde(default)]
    new_device_id: Option<String>,
    #[serde(default)]
    restore_original_device_id: bool,
}

#[derive(Serialize)]
struct RecoverResponse {
    alias: String,
    restored_device_id: String,
    recovered_at_ms: u64,
}

#[derive(Deserialize)]
struct HeartbeatRequest {
    device_id: String,
    endpoint_id: String,
    hostname: String,
    #[serde(default)]
    alias: Option<String>,
    #[serde(default = "default_os")]
    os: String,
    #[serde(default = "default_ver")]
    app_version: String,
    #[serde(default)]
    active_in: i64,
    #[serde(default)]
    active_out: i64,
    #[serde(default)]
    active_session_ids: Vec<String>,
}

fn default_os() -> String {
    "windows".to_string()
}

fn default_ver() -> String {
    "0.1.0".to_string()
}

#[derive(Serialize)]
struct HeartbeatResponse {
    banned: bool,
    ban_reason: Option<String>,
    terminate_sessions: Vec<String>,
}

#[derive(Deserialize)]
struct SessionEventRequest {
    session_id: String,
    event: String,
    caller_device_id: String,
    #[serde(default)]
    caller_alias: Option<String>,
    host_device_id: String,
    #[serde(default)]
    host_alias: Option<String>,
    #[serde(default = "default_transport")]
    transport: String,
    #[serde(default)]
    duration_secs: u64,
}

fn default_transport() -> String {
    "p2p".to_string()
}

#[derive(Deserialize)]
struct LoginRequest {
    password: String,
}

#[derive(Deserialize)]
struct BanRequest {
    #[serde(default)]
    reason: Option<String>,
}

pub fn build_router(state: Arc<AppState>, admin_dist: PathBuf) -> Router {
    let api = Router::new()
        .route("/api/v1/health", get(health))
        .route("/api/v1/aliases/check", get(check_alias))
        .route("/api/v1/aliases/claim", post(claim_alias))
        .route("/api/v1/aliases/recover/request", post(recover_request))
        .route("/api/v1/aliases/recover/confirm", post(recover_confirm))
        .route("/api/v1/resolve/{target}", get(resolve_target))
        .route("/api/v1/heartbeat", post(heartbeat))
        .route("/api/v1/sessions/event", post(session_event))
        .route("/api/admin/login", post(admin_login))
        .route("/api/admin/overview", get(admin_overview))
        .route("/api/admin/devices", get(admin_devices))
        .route("/api/admin/devices/{device_id}/ban", post(admin_ban_device))
        .route(
            "/api/admin/devices/{device_id}/unban",
            post(admin_unban_device),
        )
        .route("/api/admin/aliases", get(admin_aliases))
        .route("/api/admin/aliases/{alias}", delete(admin_delete_alias))
        .route("/api/admin/sessions", get(admin_sessions))
        .route(
            "/api/admin/sessions/{session_id}/terminate",
            post(admin_terminate_session),
        )
        .route("/api/admin/logs", get(admin_logs))
        .route("/api/admin/mails", get(admin_mails))
        .route("/api/admin/schema", get(admin_schema))
        .with_state(state)
        .layer(CorsLayer::permissive());

    let index_file = admin_dist.join("index.html");
    if index_file.exists() {
        api.fallback_service(ServeDir::new(admin_dist).not_found_service(ServeFile::new(index_file)))
    } else {
        api.route(
            "/",
            get(|| async {
                "MYL AI DESK Sunucusu aktif. Admin arayüzü henüz derlenmemiş (admin-web/dist)."
            }),
        )
    }
}

async fn health(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let uptime_secs = now_ms().saturating_sub(state.started_at_ms) / 1000;
    Json(serde_json::json!({
        "ok": true,
        "service": "myl-desk-server",
        "db_mode": state.store.mode_name(),
        "mail_mode": state.mailer.mode_name(),
        "uptime_secs": uptime_secs,
    }))
}

async fn check_alias(
    State(state): State<Arc<AppState>>,
    Query(q): Query<CheckQuery>,
) -> impl IntoResponse {
    let trimmed = q.name.trim();
    if trimmed.is_empty() {
        return Json(CheckResponse {
            normalized: None,
            valid: false,
            available: false,
            reason: Some("Bir isim yazın (ör. murat).".into()),
        });
    }
    let normalized = match DeviceAlias::normalize(trimmed) {
        Ok(a) => a.to_string(),
        Err(e) => {
            return Json(CheckResponse {
                normalized: None,
                valid: false,
                available: false,
                reason: Some(e.to_string()),
            });
        }
    };

    match state.store.get_alias(&normalized).await {
        Ok(Some(existing)) => {
            let owned_by_caller = q
                .device_id
                .as_deref()
                .map(|id| id == existing.device_id)
                .unwrap_or(false);
            Json(CheckResponse {
                normalized: Some(normalized),
                valid: true,
                available: owned_by_caller,
                reason: if owned_by_caller {
                    Some("Bu isim zaten sizin cihazınıza ait.".into())
                } else {
                    Some("Bu isim alınmış.".into())
                },
            })
        }
        Ok(None) => Json(CheckResponse {
            normalized: Some(normalized),
            valid: true,
            available: true,
            reason: Some("Bu isim uygun!".into()),
        }),
        Err(e) => Json(CheckResponse {
            normalized: Some(normalized),
            valid: true,
            available: false,
            reason: Some(e.to_string()),
        }),
    }
}

async fn claim_alias(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ClaimRequest>,
) -> Result<Json<ClaimResponse>, (StatusCode, Json<serde_json::Value>)> {
    let alias = DeviceAlias::normalize(&req.alias).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?;
    let alias_str = alias.to_string();

    let email = validate_email(&req.email).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?;

    if DeviceId::parse(&req.device_id).is_err() {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "Geçersiz 16 haneli cihaz ID." })),
        ));
    }

    if let Ok(Some(dev)) = state.store.get_device(&req.device_id).await
        && dev.banned
    {
        return Err((
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({ "error": "Bu cihaz yönetici tarafından engellendi." })),
        ));
    }

    if let Ok(Some(existing)) = state.store.get_alias(&alias_str).await
        && existing.device_id != req.device_id
    {
        return Err((
            StatusCode::CONFLICT,
            Json(serde_json::json!({ "error": "Bu isim başka bir kullanıcı tarafından alınmış." })),
        ));
    }

    let recovery_key = generate_recovery_key_64().map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?;
    let recovery_hash = hash_unattended_password(&recovery_key).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?;

    let now = now_ms();
    let _ = state
        .store
        .upsert_device_heartbeat(DeviceRecord {
            device_id: req.device_id.clone(),
            endpoint_id: req.endpoint_id.clone(),
            hostname: req.hostname.unwrap_or_else(|| "MYL-PC".into()),
            alias: Some(alias_str.clone()),
            os: req.os.unwrap_or_else(default_os),
            app_version: req.app_version.unwrap_or_else(default_ver),
            banned: false,
            ban_reason: None,
            active_in: 0,
            active_out: 0,
            first_seen_ms: now,
            last_seen_ms: now,
            online: true,
        })
        .await;

    state
        .store
        .upsert_alias(AliasRecord {
            alias: alias_str.clone(),
            device_id: req.device_id.clone(),
            endpoint_id: req.endpoint_id,
            email: email.clone(),
            recovery_hash: Some(recovery_hash),
            recovery_count: 0,
            created_at_ms: now,
            updated_at_ms: now,
        })
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
        })?;

    let formatted_id = DeviceId::parse(&req.device_id)
        .map(|d| d.formatted())
        .unwrap_or_else(|_| req.device_id.clone());
    let mail_sent = state
        .mailer
        .send_recovery_key_email(
            state.store.as_ref(),
            &email,
            &alias_str,
            &formatted_id,
            &recovery_key,
        )
        .await;

    let _ = state
        .store
        .add_log(
            "alias_claimed",
            &req.device_id,
            &alias_str,
            &format!("Takma ad kaydedildi ve kurtarma maili tetiklendi ({email})."),
        )
        .await;

    Ok(Json(ClaimResponse {
        alias: alias_str,
        email,
        recovery_key,
        claimed_at_ms: now,
        mail_delivery_mode: state.mailer.mode_name().to_string(),
        mail_sent,
    }))
}

/// Step 1 of 2FA format recovery: verifies alias + email + 64-char key, then emails a 6-digit OTP.
async fn recover_request(
    State(state): State<Arc<AppState>>,
    Json(req): Json<RecoverRequestStep1>,
) -> Result<Json<RecoverChallengeResponse>, (StatusCode, Json<serde_json::Value>)> {
    let alias = DeviceAlias::normalize(&req.alias).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?;
    let alias_str = alias.to_string();

    let email = validate_email(&req.email).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?;

    // Per-alias brute-force rate limit (5 failures -> 60s lock).
    {
        let limiter = state.recovery_limiter.lock().await;
        if let Some((_, Some(until))) = limiter.get(&alias_str)
            && Instant::now() < *until
        {
            return Err((
                StatusCode::TOO_MANY_REQUESTS,
                Json(serde_json::json!({ "error": "Çok fazla hatalı kurtarma denemesi. 60 sn bekleyin." })),
            ));
        }
    }

    let clean_key = normalize_recovery_key(&req.recovery_key);
    if clean_key.len() != RECOVERY_KEY_LEN {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "Kurtarma anahtarı 64 karakter olmalıdır." })),
        ));
    }

    let existing = state
        .store
        .get_alias(&alias_str)
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
        })?
        .ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "error": "Bu takma ad veritabanında bulunamadı." })),
            )
        })?;

    let email_matches = !existing.email.is_empty() && existing.email.eq_ignore_ascii_case(&email);
    let key_hash = existing.recovery_hash.clone().unwrap_or_default();
    let key_matches = verify_unattended_password(&clean_key, &key_hash);

    if !email_matches || !key_matches {
        let mut limiter = state.recovery_limiter.lock().await;
        let entry = limiter.entry(alias_str.clone()).or_insert((0, None));
        entry.0 += 1;
        if entry.0 >= 5 {
            entry.1 = Some(Instant::now() + Duration::from_secs(60));
            entry.0 = 0;
        }
        drop(limiter);
        let _ = state
            .store
            .add_log(
                "recovery_failed",
                &email,
                &alias_str,
                "E-posta veya 64 haneli kurtarma anahtarı eşleşmedi.",
            )
            .await;
        return Err((
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "error": "E-posta adresi veya 64 haneli kurtarma anahtarı eşleşmiyor!" })),
        ));
    }

    // Both match -> create 6-digit OTP challenge (10 min validity).
    state.recovery_limiter.lock().await.remove(&alias_str);
    let otp = generate_otp_6().map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?;
    let otp_hash = hash_unattended_password(&otp).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?;
    let challenge_id = generate_token();
    let now = now_ms();

    state
        .store
        .create_otp(RecoveryOtpRecord {
            challenge_id: challenge_id.clone(),
            alias: alias_str.clone(),
            email: existing.email.clone(),
            otp_hash,
            attempts: 0,
            expires_at_ms: now + OTP_TTL_MS,
            used: false,
            created_at_ms: now,
        })
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
        })?;

    let _ = state
        .mailer
        .send_recovery_otp_email(state.store.as_ref(), &existing.email, &alias_str, &otp)
        .await;

    let _ = state
        .store
        .add_log(
            "recovery_otp_sent",
            &existing.email,
            &alias_str,
            "6 haneli doğrulama kodu e-postaya gönderildi.",
        )
        .await;

    Ok(Json(RecoverChallengeResponse {
        challenge_id,
        masked_email: mask_email(&existing.email),
        expires_in_secs: OTP_TTL_MS / 1000,
        delivery_mode: state.mailer.mode_name().to_string(),
    }))
}

/// Step 2 of 2FA format recovery: verifies the 6-digit email OTP and transfers alias ownership.
async fn recover_confirm(
    State(state): State<Arc<AppState>>,
    Json(req): Json<RecoverConfirmStep2>,
) -> Result<Json<RecoverResponse>, (StatusCode, Json<serde_json::Value>)> {
    let code = req.otp_code.trim();
    if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "Doğrulama kodu 6 haneli rakam olmalıdır." })),
        ));
    }

    let otp_rec = state
        .store
        .get_otp(&req.challenge_id)
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
        })?
        .ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "error": "Doğrulama oturumu bulunamadı." })),
            )
        })?;

    if otp_rec.used {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "Bu doğrulama kodu zaten kullanıldı." })),
        ));
    }
    if now_ms() > otp_rec.expires_at_ms {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "Doğrulama kodunun süresi doldu. Yeniden kod isteyin." })),
        ));
    }
    if otp_rec.attempts >= OTP_MAX_ATTEMPTS {
        return Err((
            StatusCode::TOO_MANY_REQUESTS,
            Json(serde_json::json!({ "error": "Çok fazla hatalı kod denemesi. Yeniden kod isteyin." })),
        ));
    }

    if !verify_unattended_password(code, &otp_rec.otp_hash) {
        let _ = state.store.increment_otp_attempts(&req.challenge_id).await;
        let _ = state
            .store
            .add_log(
                "recovery_otp_failed",
                &otp_rec.email,
                &otp_rec.alias,
                "Hatalı 6 haneli OTP kodu girildi.",
            )
            .await;
        return Err((
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "error": "6 haneli doğrulama kodu hatalı!" })),
        ));
    }

    let existing = state
        .store
        .get_alias(&otp_rec.alias)
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
        })?
        .ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "error": "Takma ad artık mevcut değil." })),
            )
        })?;

    let _ = state.store.mark_otp_used(&req.challenge_id).await;

    let restored_device_id = if req.restore_original_device_id {
        existing.device_id.clone()
    } else {
        req.new_device_id
            .filter(|id| DeviceId::parse(id).is_ok())
            .unwrap_or_else(|| existing.device_id.clone())
    };
    let now = now_ms();

    state
        .store
        .upsert_alias(AliasRecord {
            alias: existing.alias.clone(),
            device_id: restored_device_id.clone(),
            endpoint_id: req.new_endpoint_id,
            email: existing.email.clone(),
            recovery_hash: existing.recovery_hash,
            recovery_count: existing.recovery_count + 1,
            created_at_ms: existing.created_at_ms,
            updated_at_ms: now,
        })
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
        })?;

    let _ = state
        .store
        .add_log(
            "alias_recovered",
            &restored_device_id,
            &existing.alias,
            "64 haneli anahtar + e-posta + 6 haneli OTP ile isim yeni bilgisayara aktarıldı.",
        )
        .await;

    Ok(Json(RecoverResponse {
        alias: existing.alias,
        restored_device_id,
        recovered_at_ms: now,
    }))
}

async fn resolve_target(
    State(state): State<Arc<AppState>>,
    Path(target): Path<String>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let trimmed = target.trim();
    if let Ok(alias) = DeviceAlias::normalize(trimmed)
        && let Ok(Some(rec)) = state.store.get_alias(alias.as_str()).await
    {
        let dev = state.store.get_device(&rec.device_id).await.ok().flatten();
        return Ok(Json(serde_json::json!({
            "device_id": rec.device_id,
            "alias": rec.alias,
            "endpoint_id": rec.endpoint_id,
            "hostname": dev.as_ref().map(|d| d.hostname.clone()).unwrap_or_default(),
            "online": dev.as_ref().map(|d| d.online).unwrap_or(false),
            "banned": dev.as_ref().map(|d| d.banned).unwrap_or(false),
        })));
    }
    if let Ok(id) = DeviceId::parse(trimmed)
        && let Ok(Some(dev)) = state.store.get_device(id.as_str()).await
    {
        return Ok(Json(serde_json::json!({
            "device_id": dev.device_id,
            "alias": dev.alias,
            "endpoint_id": dev.endpoint_id,
            "hostname": dev.hostname,
            "online": dev.online,
            "banned": dev.banned,
        })));
    }
    Err(StatusCode::NOT_FOUND)
}

async fn heartbeat(
    State(state): State<Arc<AppState>>,
    Json(req): Json<HeartbeatRequest>,
) -> Result<Json<HeartbeatResponse>, (StatusCode, Json<serde_json::Value>)> {
    let now = now_ms();
    let rec = state
        .store
        .upsert_device_heartbeat(DeviceRecord {
            device_id: req.device_id,
            endpoint_id: req.endpoint_id,
            hostname: req.hostname,
            alias: req.alias,
            os: req.os,
            app_version: req.app_version,
            banned: false,
            ban_reason: None,
            active_in: req.active_in,
            active_out: req.active_out,
            first_seen_ms: now,
            last_seen_ms: now,
            online: true,
        })
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
        })?;

    let mut terminate_sessions = Vec::new();
    let mut q = state.terminate_queue.lock().await;
    for sid in req.active_session_ids {
        if q.remove(&sid) {
            terminate_sessions.push(sid);
        }
    }

    Ok(Json(HeartbeatResponse {
        banned: rec.banned,
        ban_reason: rec.ban_reason,
        terminate_sessions,
    }))
}

async fn session_event(
    State(state): State<Arc<AppState>>,
    Json(req): Json<SessionEventRequest>,
) -> impl IntoResponse {
    let now = now_ms();
    if req.event == "started" {
        let _ = state
            .store
            .upsert_session(SessionRecord {
                session_id: req.session_id,
                caller_device_id: req.caller_device_id,
                caller_alias: req.caller_alias,
                host_device_id: req.host_device_id,
                host_alias: req.host_alias,
                transport: req.transport,
                status: "active".into(),
                started_at_ms: now,
                ended_at_ms: None,
                duration_secs: 0,
            })
            .await;
    } else {
        let _ = state
            .store
            .mark_session_ended(&req.session_id, "ended", now, req.duration_secs)
            .await;
    }
    Json(serde_json::json!({ "ok": true }))
}

async fn admin_login(
    State(state): State<Arc<AppState>>,
    Json(req): Json<LoginRequest>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    if req.password != state.admin_password {
        return Err((
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "error": "Yönetici şifresi hatalı." })),
        ));
    }
    let token = generate_token();
    state.admin_tokens.lock().await.insert(token.clone());
    let _ = state
        .store
        .add_log("admin_login", "admin", "panel", "Geliştirici admin paneline giriş yapıldı.")
        .await;
    Ok(Json(serde_json::json!({
        "token": token,
        "db_mode": state.store.mode_name(),
        "mail_mode": state.mailer.mode_name(),
    })))
}

async fn require_admin(state: &AppState, headers: &HeaderMap) -> Result<(), StatusCode> {
    if state.is_admin(headers).await {
        Ok(())
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

async fn admin_overview(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, StatusCode> {
    require_admin(&state, &headers).await?;
    let mut stats = state
        .store
        .overview()
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    stats.mail_mode = state.mailer.mode_name().to_string();
    Ok(Json(stats))
}

async fn admin_devices(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, StatusCode> {
    require_admin(&state, &headers).await?;
    let list = state
        .store
        .list_devices()
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(list))
}

async fn admin_ban_device(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(device_id): Path<String>,
    Json(req): Json<BanRequest>,
) -> Result<impl IntoResponse, StatusCode> {
    require_admin(&state, &headers).await?;
    let reason = req.reason.unwrap_or_else(|| "Yönetici kararı".into());
    let ok = state
        .store
        .set_device_ban(&device_id, true, Some(reason.clone()))
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let _ = state
        .store
        .add_log("device_banned", "admin", &device_id, &reason)
        .await;
    Ok(Json(serde_json::json!({ "ok": ok })))
}

async fn admin_unban_device(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(device_id): Path<String>,
) -> Result<impl IntoResponse, StatusCode> {
    require_admin(&state, &headers).await?;
    let ok = state
        .store
        .set_device_ban(&device_id, false, None)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let _ = state
        .store
        .add_log(
            "device_unbanned",
            "admin",
            &device_id,
            "Cihaz engeli kaldırıldı.",
        )
        .await;
    Ok(Json(serde_json::json!({ "ok": ok })))
}

async fn admin_aliases(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, StatusCode> {
    require_admin(&state, &headers).await?;
    let list = state
        .store
        .list_aliases()
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(list))
}

async fn admin_delete_alias(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(alias): Path<String>,
) -> Result<impl IntoResponse, StatusCode> {
    require_admin(&state, &headers).await?;
    let ok = state
        .store
        .delete_alias(&alias)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let _ = state
        .store
        .add_log(
            "alias_deleted",
            "admin",
            &alias,
            "Takma ad yönetici tarafından serbest bırakıldı.",
        )
        .await;
    Ok(Json(serde_json::json!({ "ok": ok })))
}

async fn admin_sessions(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, StatusCode> {
    require_admin(&state, &headers).await?;
    let list = state
        .store
        .list_sessions(200)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(list))
}

async fn admin_terminate_session(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(session_id): Path<String>,
) -> Result<impl IntoResponse, StatusCode> {
    require_admin(&state, &headers).await?;
    state.terminate_queue.lock().await.insert(session_id.clone());
    let _ = state
        .store
        .mark_session_ended(&session_id, "terminated", now_ms(), 0)
        .await;
    let _ = state
        .store
        .add_log(
            "session_terminated",
            "admin",
            &session_id,
            "Aktif oturum yönetici tarafından sonlandırıldı.",
        )
        .await;
    Ok(Json(serde_json::json!({ "ok": true })))
}

async fn admin_logs(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, StatusCode> {
    require_admin(&state, &headers).await?;
    let list = state
        .store
        .list_logs(200)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(list))
}

async fn admin_mails(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, StatusCode> {
    require_admin(&state, &headers).await?;
    let list = state
        .store
        .list_mail_logs(200)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(list))
}

async fn admin_schema(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, StatusCode> {
    require_admin(&state, &headers).await?;
    Ok(Json(serde_json::json!({
        "sql": SCHEMA_SQL,
        "subdomain": "https://mylaidesk.muratyalcin.com.tr",
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;
    use crate::sqlite_store::SqliteStore;

    async fn send_json(
        app: &Router,
        method: &str,
        uri: &str,
        body: Option<serde_json::Value>,
        token: Option<&str>,
    ) -> (StatusCode, serde_json::Value) {
        let mut builder = Request::builder().method(method).uri(uri);
        if let Some(t) = token {
            builder = builder.header("authorization", format!("Bearer {t}"));
        }
        let req = match body {
            Some(v) => builder
                .header("content-type", "application/json")
                .body(Body::from(v.to_string()))
                .unwrap(),
            None => builder.body(Body::empty()).unwrap(),
        };
        let resp = app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let val = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
        (status, val)
    }

    #[tokio::test]
    async fn full_alias_email_otp_recovery_and_admin_flow() {
        let store = Arc::new(SqliteStore::open_in_memory().unwrap());
        let state = Arc::new(AppState::with_mailer(
            store,
            Mailer::local_only(),
            "test-secret".into(),
        ));
        let app = build_router(state, PathBuf::from("nonexistent"));

        // 1. Check alias availability before claim
        let (st, res) = send_json(&app, "GET", "/api/v1/aliases/check?name=murat", None, None).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(res["available"], true);

        // 2. Claim alias with valid email -> receives 64-char key & queues recovery email
        let (st, claim) = send_json(
            &app,
            "POST",
            "/api/v1/aliases/claim",
            Some(serde_json::json!({
                "alias": "murat",
                "email": "murat@example.com",
                "device_id": "1234567890123456",
                "endpoint_id": "a".repeat(64),
                "hostname": "OLD-PC"
            })),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let recovery_key = claim["recovery_key"].as_str().unwrap().to_string();
        assert_eq!(recovery_key.len(), 64);
        assert_eq!(claim["mail_sent"], true);

        // 3. Recovery Step 1 with wrong email fails
        let (st, _) = send_json(
            &app,
            "POST",
            "/api/v1/aliases/recover/request",
            Some(serde_json::json!({
                "alias": "murat@myldesk",
                "email": "wrong@example.com",
                "recovery_key": recovery_key,
            })),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);

        // 4. Recovery Step 1 with correct email + 64-char key sends 6-digit OTP
        let (st, challenge) = send_json(
            &app,
            "POST",
            "/api/v1/aliases/recover/request",
            Some(serde_json::json!({
                "alias": "murat@myldesk",
                "email": "murat@example.com",
                "recovery_key": recovery_key,
            })),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let challenge_id = challenge["challenge_id"].as_str().unwrap().to_string();
        assert_eq!(challenge["masked_email"], "m***t@example.com");

        // 5. Admin login & fetch OTP from mail_outbox
        let (_, login) = send_json(
            &app,
            "POST",
            "/api/admin/login",
            Some(serde_json::json!({ "password": "test-secret" })),
            None,
        )
        .await;
        let token = login["token"].as_str().unwrap();

        let (st, mails) = send_json(&app, "GET", "/api/admin/mails", None, Some(token)).await;
        assert_eq!(st, StatusCode::OK);
        let otp_mail = mails
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["kind"] == "otp_code")
            .expect("otp email present");
        let subject = otp_mail["subject"].as_str().unwrap();
        let otp_code = subject.split_whitespace().last().unwrap();
        assert_eq!(otp_code.len(), 6);

        // 6. Wrong OTP rejected
        let (st, _) = send_json(
            &app,
            "POST",
            "/api/v1/aliases/recover/confirm",
            Some(serde_json::json!({
                "challenge_id": challenge_id,
                "otp_code": "000000",
                "new_endpoint_id": "b".repeat(64),
                "new_device_id": "9999888877776666",
                "restore_original_device_id": true
            })),
            None,
        )
        .await;
        if otp_code != "000000" {
            assert_eq!(st, StatusCode::UNAUTHORIZED);
        }

        // 7. Correct 6-digit OTP completes recovery!
        let (st, rec) = send_json(
            &app,
            "POST",
            "/api/v1/aliases/recover/confirm",
            Some(serde_json::json!({
                "challenge_id": challenge_id,
                "otp_code": otp_code,
                "new_endpoint_id": "b".repeat(64),
                "new_device_id": "9999888877776666",
                "restore_original_device_id": true
            })),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(rec["restored_device_id"], "1234567890123456");

        // 8. Admin overview shows mail count & alias email
        let (st, ov) = send_json(&app, "GET", "/api/admin/overview", None, Some(token)).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(ov["total_aliases"], 1);
        assert_eq!(ov["total_mails"], 2);
        let (_, aliases) = send_json(&app, "GET", "/api/admin/aliases", None, Some(token)).await;
        assert_eq!(aliases[0]["email"], "murat@example.com");
    }
}
