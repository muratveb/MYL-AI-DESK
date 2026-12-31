use std::future::Future;
use std::pin::Pin;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const ONLINE_WINDOW_MS: u64 = 75_000;

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("Veritabanı hatası: {0}")]
    Backend(String),
    #[error("Kayıt bulunamadı.")]
    NotFound,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceRecord {
    pub device_id: String,
    pub endpoint_id: String,
    pub hostname: String,
    pub alias: Option<String>,
    pub os: String,
    pub app_version: String,
    pub banned: bool,
    pub ban_reason: Option<String>,
    pub active_in: i64,
    pub active_out: i64,
    pub first_seen_ms: u64,
    pub last_seen_ms: u64,
    #[serde(default)]
    pub online: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AliasRecord {
    pub alias: String,
    pub device_id: String,
    pub endpoint_id: String,
    #[serde(default)]
    pub email: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recovery_hash: Option<String>,
    pub recovery_count: i64,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecoveryOtpRecord {
    pub challenge_id: String,
    pub alias: String,
    pub email: String,
    pub otp_hash: String,
    pub attempts: i64,
    pub expires_at_ms: u64,
    pub used: bool,
    pub created_at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MailLogRecord {
    pub id: i64,
    pub to_email: String,
    pub subject: String,
    pub body_text: String,
    pub kind: String,
    pub delivery_mode: String,
    pub status: String,
    pub created_at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionRecord {
    pub session_id: String,
    pub caller_device_id: String,
    pub caller_alias: Option<String>,
    pub host_device_id: String,
    pub host_alias: Option<String>,
    pub transport: String,
    pub status: String,
    pub started_at_ms: u64,
    pub ended_at_ms: Option<u64>,
    pub duration_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditLogRecord {
    pub id: i64,
    pub event_type: String,
    pub actor: String,
    pub target: String,
    pub details: String,
    pub created_at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HourlyPoint {
    pub hour_label: String,
    pub count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BucketCount {
    pub label: String,
    pub count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverviewStats {
    pub db_mode: String,
    pub mail_mode: String,
    pub online_devices: i64,
    pub total_devices: i64,
    pub banned_devices: i64,
    pub active_sessions: i64,
    pub total_sessions: i64,
    pub total_aliases: i64,
    pub total_mails: i64,
    pub avg_session_secs: i64,
    pub hourly_sessions: Vec<HourlyPoint>,
    pub os_breakdown: Vec<BucketCount>,
    pub transport_breakdown: Vec<BucketCount>,
    pub recent_logs: Vec<AuditLogRecord>,
}

pub type BoxFut<'a, T> = Pin<Box<dyn Future<Output = Result<T, StoreError>> + Send + 'a>>;

pub trait Store: Send + Sync {
    fn mode_name(&self) -> &'static str;

    fn get_alias<'a>(&'a self, alias: &'a str) -> BoxFut<'a, Option<AliasRecord>>;
    fn upsert_alias<'a>(&'a self, rec: AliasRecord) -> BoxFut<'a, ()>;
    fn delete_alias<'a>(&'a self, alias: &'a str) -> BoxFut<'a, bool>;
    fn list_aliases<'a>(&'a self) -> BoxFut<'a, Vec<AliasRecord>>;

    fn create_otp<'a>(&'a self, otp: RecoveryOtpRecord) -> BoxFut<'a, ()>;
    fn get_otp<'a>(&'a self, challenge_id: &'a str) -> BoxFut<'a, Option<RecoveryOtpRecord>>;
    fn increment_otp_attempts<'a>(&'a self, challenge_id: &'a str) -> BoxFut<'a, ()>;
    fn mark_otp_used<'a>(&'a self, challenge_id: &'a str) -> BoxFut<'a, ()>;

    fn add_mail_log<'a>(
        &'a self,
        to_email: &'a str,
        subject: &'a str,
        body_text: &'a str,
        kind: &'a str,
        delivery_mode: &'a str,
        status: &'a str,
    ) -> BoxFut<'a, ()>;
    fn list_mail_logs<'a>(&'a self, limit: i64) -> BoxFut<'a, Vec<MailLogRecord>>;

    fn get_device<'a>(&'a self, device_id: &'a str) -> BoxFut<'a, Option<DeviceRecord>>;
    fn upsert_device_heartbeat<'a>(&'a self, dev: DeviceRecord) -> BoxFut<'a, DeviceRecord>;
    fn set_device_ban<'a>(
        &'a self,
        device_id: &'a str,
        banned: bool,
        reason: Option<String>,
    ) -> BoxFut<'a, bool>;
    fn list_devices<'a>(&'a self) -> BoxFut<'a, Vec<DeviceRecord>>;

    fn upsert_session<'a>(&'a self, s: SessionRecord) -> BoxFut<'a, ()>;
    fn mark_session_ended<'a>(
        &'a self,
        session_id: &'a str,
        status: &'a str,
        ended_at_ms: u64,
        duration_secs: u64,
    ) -> BoxFut<'a, Option<SessionRecord>>;
    fn list_sessions<'a>(&'a self, limit: i64) -> BoxFut<'a, Vec<SessionRecord>>;

    fn add_log<'a>(
        &'a self,
        event_type: &'a str,
        actor: &'a str,
        target: &'a str,
        details: &'a str,
    ) -> BoxFut<'a, ()>;
    fn list_logs<'a>(&'a self, limit: i64) -> BoxFut<'a, Vec<AuditLogRecord>>;

    fn overview<'a>(&'a self) -> BoxFut<'a, OverviewStats>;
}

pub fn build_hourly_buckets(sessions: &[SessionRecord], now: u64) -> Vec<HourlyPoint> {
    let hour_ms = 3_600_000u64;
    let current_hour = now / hour_ms;
    let mut counts = [0i64; 24];
    for s in sessions {
        let h = s.started_at_ms / hour_ms;
        if current_hour >= h {
            let diff = current_hour - h;
            if diff < 24 {
                let idx = 23 - diff as usize;
                counts[idx] += 1;
            }
        }
    }
    counts
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let h_epoch = current_hour - (23 - i as u64);
            let hour_of_day = h_epoch % 24;
            HourlyPoint {
                hour_label: format!("{hour_of_day:02}:00"),
                count: *c,
            }
        })
        .collect()
}
