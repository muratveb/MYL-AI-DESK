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
    DeviceAlias, DeviceId, RECOVERY_KEY_LEN, generate_recovery_key_64, normalize_recovery_key,
};
use desk_crypto::{hash_unattended_password, verify_unattended_password};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tower_http::cors::CorsLayer;
use tower_http::services::{ServeDir, ServeFile};

use crate::SCHEMA_SQL;
use crate::store::{AliasRecord, DeviceRecord, SessionRecord, Store, now_ms};

pub struct AppState {
    pub store: Arc<dyn Store>,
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
    recovery_key: String,
    claimed_at_ms: u64,
}

#[derive(Deserialize)]
struct RecoverRequest {
    alias: String,
    recovery_key: String,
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
    event: String, // "started" | "ended"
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
        .route("/api/v1/aliases/recover", post(recover_alias))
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
    // Ensure device row exists first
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

    let _ = state
        .store
        .add_log(
            "alias_claimed",
            &req.device_id,
            &alias_str,
            "Yeni @myldesk takma adı ve 64 haneli kurtarma anahtarı oluşturuldu.",
        )
        .await;

    Ok(Json(ClaimResponse {
        alias: alias_str,
        recovery_key,
        claimed_at_ms: now,
    }))
}

async fn recover_alias(
    State(state): State<Arc<AppState>>,
    Json(req): Json<RecoverRequest>,
) -> Result<Json<RecoverResponse>, (StatusCode, Json<serde_json::Value>)> {
    let alias = DeviceAlias::normalize(&req.alias).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?;
    let alias_str = alias.to_string();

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

    let hash = existing.recovery_hash.clone().unwrap_or_default();
    if !verify_unattended_password(&clean_key, &hash) {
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
                req.new_device_id.as_deref().unwrap_or("unknown"),
                &alias_str,
                "Hatalı 64 haneli kurtarma anahtarı denemesi.",
            )
            .await;
        return Err((
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "error": "Kurtarma anahtarı hatalı!" })),
        ));
    }

    // Success: reset limiter, transfer ownership to formatted PC.
    state.recovery_limiter.lock().await.remove(&alias_str);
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
            alias: alias_str.clone(),
            device_id: restored_device_id.clone(),
            endpoint_id: req.new_endpoint_id,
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
            &alias_str,
            "64 haneli kurtarma anahtarı ile isim yeni bilgisayara aktarıldı.",
        )
        .await;

    Ok(Json(RecoverResponse {
        alias: alias_str,
        restored_device_id,
        recovered_at_ms: now,
    }))
}

async fn resolve_target(
    State(state): State<Arc<AppState>>,
    Path(target): Path<String>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let trimmed = target.trim();
    // Try alias first
    if let Ok(alias) = DeviceAlias::normalize(trimmed)
        && let Ok(Some(rec)) = state.store.get_alias(alias.as_str()).await
    {
        let dev = state
            .store
            .get_device(&rec.device_id)
            .await
            .ok()
            .flatten();
        return Ok(Json(serde_json::json!({
            "device_id": rec.device_id,
            "alias": rec.alias,
            "endpoint_id": rec.endpoint_id,
            "hostname": dev.as_ref().map(|d| d.hostname.clone()).unwrap_or_default(),
            "online": dev.as_ref().map(|d| d.online).unwrap_or(false),
            "banned": dev.as_ref().map(|d| d.banned).unwrap_or(false),
        })));
    }
    // Try 16-digit device ID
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
    let stats = state
        .store
        .overview()
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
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
    async fn full_alias_claim_recovery_and_admin_flow() {
        let store = Arc::new(SqliteStore::open_in_memory().unwrap());
        let state = Arc::new(AppState::new(store, "test-secret".into()));
        let app = build_router(state, PathBuf::from("nonexistent"));

        // 1. Check alias availability before claim
        let (st, res) = send_json(&app, "GET", "/api/v1/aliases/check?name=murat", None, None).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(res["available"], true);
        assert_eq!(res["normalized"], "murat@myldesk");

        // 2. Claim alias -> receives 64-char recovery key
        let (st, claim) = send_json(
            &app,
            "POST",
            "/api/v1/aliases/claim",
            Some(serde_json::json!({
                "alias": "murat",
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

        // 3. Same alias is now unavailable to another device
        let (_, res) = send_json(
            &app,
            "GET",
            "/api/v1/aliases/check?name=murat&device_id=9999888877776666",
            None,
            None,
        )
        .await;
        assert_eq!(res["available"], false);

        // 4. Wrong recovery key fails with 401
        let (st, _) = send_json(
            &app,
            "POST",
            "/api/v1/aliases/recover",
            Some(serde_json::json!({
                "alias": "murat@myldesk",
                "recovery_key": "2".repeat(64),
                "new_endpoint_id": "b".repeat(64),
                "new_device_id": "9999888877776666",
                "restore_original_device_id": true
            })),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);

        // 5. Correct 64-char recovery key succeeds & restores ownership!
        let (st, rec) = send_json(
            &app,
            "POST",
            "/api/v1/aliases/recover",
            Some(serde_json::json!({
                "alias": "murat@myldesk",
                "recovery_key": recovery_key,
                "new_endpoint_id": "b".repeat(64),
                "new_device_id": "9999888877776666",
                "restore_original_device_id": true
            })),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(rec["restored_device_id"], "1234567890123456");

        // 6. Admin login, overview, ban & alias delete
        let (st, login) = send_json(
            &app,
            "POST",
            "/api/admin/login",
            Some(serde_json::json!({ "password": "test-secret" })),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let token = login["token"].as_str().unwrap();

        let (st, ov) = send_json(&app, "GET", "/api/admin/overview", None, Some(token)).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(ov["total_aliases"], 1);
        assert_eq!(ov["total_devices"], 1);

        let (st, _) = send_json(
            &app,
            "POST",
            "/api/admin/devices/1234567890123456/ban",
            Some(serde_json::json!({ "reason": "test" })),
            Some(token),
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        let (st, _) = send_json(
            &app,
            "DELETE",
            "/api/admin/aliases/murat@myldesk",
            None,
            Some(token),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }
}
