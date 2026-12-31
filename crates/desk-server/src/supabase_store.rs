use std::collections::HashMap;
use std::time::Duration;

use reqwest::Client;
use serde_json::json;

use crate::store::{
    AliasRecord, AuditLogRecord, BoxFut, BucketCount, DeviceRecord, MailLogRecord,
    ONLINE_WINDOW_MS, OverviewStats, RecoveryOtpRecord, SessionRecord, Store, StoreError,
    build_hourly_buckets, now_ms,
};

/// PostgREST adapter for Supabase PostgreSQL.
/// Activated automatically when `SUPABASE_URL` and `SUPABASE_SERVICE_ROLE_KEY` are set.
pub struct SupabaseStore {
    client: Client,
    base_url: String,
    service_key: String,
}

impl SupabaseStore {
    pub fn new(supabase_url: String, service_key: String) -> Self {
        let base_url = format!("{}/rest/v1", supabase_url.trim_end_matches('/'));
        let client = Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_default();
        Self {
            client,
            base_url,
            service_key,
        }
    }

    fn req(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.client
            .request(method, format!("{}/{path}", self.base_url))
            .header("apikey", &self.service_key)
            .bearer_auth(&self.service_key)
    }
}

impl Store for SupabaseStore {
    fn mode_name(&self) -> &'static str {
        "supabase_postgres"
    }

    fn get_alias<'a>(&'a self, alias: &'a str) -> BoxFut<'a, Option<AliasRecord>> {
        Box::pin(async move {
            let res = self
                .req(
                    reqwest::Method::GET,
                    &format!("aliases?alias=eq.{alias}&select=*"),
                )
                .send()
                .await
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            let list: Vec<AliasRecord> = res
                .json()
                .await
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            Ok(list.into_iter().next())
        })
    }

    fn upsert_alias<'a>(&'a self, rec: AliasRecord) -> BoxFut<'a, ()> {
        Box::pin(async move {
            let payload = json!({
                "alias": rec.alias,
                "device_id": rec.device_id,
                "endpoint_id": rec.endpoint_id,
                "email": rec.email,
                "recovery_hash": rec.recovery_hash.unwrap_or_default(),
                "recovery_count": rec.recovery_count,
                "created_at_ms": rec.created_at_ms,
                "updated_at_ms": rec.updated_at_ms,
            });
            self.req(reqwest::Method::POST, "aliases")
                .header("Prefer", "resolution=merge-duplicates")
                .json(&payload)
                .send()
                .await
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            let _ = self
                .req(
                    reqwest::Method::PATCH,
                    &format!("devices?device_id=eq.{}", rec.device_id),
                )
                .json(&json!({ "alias": rec.alias }))
                .send()
                .await;
            Ok(())
        })
    }

    fn delete_alias<'a>(&'a self, alias: &'a str) -> BoxFut<'a, bool> {
        Box::pin(async move {
            let res = self
                .req(reqwest::Method::DELETE, &format!("aliases?alias=eq.{alias}"))
                .send()
                .await
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            let _ = self
                .req(reqwest::Method::PATCH, &format!("devices?alias=eq.{alias}"))
                .json(&json!({ "alias": null }))
                .send()
                .await;
            Ok(res.status().is_success())
        })
    }

    fn list_aliases<'a>(&'a self) -> BoxFut<'a, Vec<AliasRecord>> {
        Box::pin(async move {
            let res = self
                .req(
                    reqwest::Method::GET,
                    "aliases?select=alias,device_id,endpoint_id,email,recovery_count,created_at_ms,updated_at_ms&order=updated_at_ms.desc",
                )
                .send()
                .await
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            res.json()
                .await
                .map_err(|e| StoreError::Backend(e.to_string()))
        })
    }

    fn create_otp<'a>(&'a self, otp: RecoveryOtpRecord) -> BoxFut<'a, ()> {
        Box::pin(async move {
            self.req(reqwest::Method::POST, "recovery_otps")
                .json(&otp)
                .send()
                .await
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            Ok(())
        })
    }

    fn get_otp<'a>(&'a self, challenge_id: &'a str) -> BoxFut<'a, Option<RecoveryOtpRecord>> {
        Box::pin(async move {
            let res = self
                .req(
                    reqwest::Method::GET,
                    &format!("recovery_otps?challenge_id=eq.{challenge_id}&select=*"),
                )
                .send()
                .await
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            let list: Vec<RecoveryOtpRecord> = res
                .json()
                .await
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            Ok(list.into_iter().next())
        })
    }

    fn increment_otp_attempts<'a>(&'a self, challenge_id: &'a str) -> BoxFut<'a, ()> {
        Box::pin(async move {
            if let Some(existing) = self.get_otp(challenge_id).await? {
                let _ = self
                    .req(
                        reqwest::Method::PATCH,
                        &format!("recovery_otps?challenge_id=eq.{challenge_id}"),
                    )
                    .json(&json!({ "attempts": existing.attempts + 1 }))
                    .send()
                    .await;
            }
            Ok(())
        })
    }

    fn mark_otp_used<'a>(&'a self, challenge_id: &'a str) -> BoxFut<'a, ()> {
        Box::pin(async move {
            let _ = self
                .req(
                    reqwest::Method::PATCH,
                    &format!("recovery_otps?challenge_id=eq.{challenge_id}"),
                )
                .json(&json!({ "used": true }))
                .send()
                .await;
            Ok(())
        })
    }

    fn add_mail_log<'a>(
        &'a self,
        to_email: &'a str,
        subject: &'a str,
        body_text: &'a str,
        kind: &'a str,
        delivery_mode: &'a str,
        status: &'a str,
    ) -> BoxFut<'a, ()> {
        Box::pin(async move {
            self.req(reqwest::Method::POST, "mail_outbox")
                .json(&json!({
                    "to_email": to_email,
                    "subject": subject,
                    "body_text": body_text,
                    "kind": kind,
                    "delivery_mode": delivery_mode,
                    "status": status,
                    "created_at_ms": now_ms(),
                }))
                .send()
                .await
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            Ok(())
        })
    }

    fn list_mail_logs<'a>(&'a self, limit: i64) -> BoxFut<'a, Vec<MailLogRecord>> {
        Box::pin(async move {
            let res = self
                .req(
                    reqwest::Method::GET,
                    &format!("mail_outbox?select=*&order=id.desc&limit={}", limit.clamp(1, 500)),
                )
                .send()
                .await
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            res.json()
                .await
                .map_err(|e| StoreError::Backend(e.to_string()))
        })
    }

    fn get_device<'a>(&'a self, device_id: &'a str) -> BoxFut<'a, Option<DeviceRecord>> {
        Box::pin(async move {
            let cutoff = now_ms().saturating_sub(ONLINE_WINDOW_MS);
            let res = self
                .req(
                    reqwest::Method::GET,
                    &format!("devices?device_id=eq.{device_id}&select=*"),
                )
                .send()
                .await
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            let mut list: Vec<DeviceRecord> = res
                .json()
                .await
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            if let Some(d) = list.first_mut() {
                d.online = d.last_seen_ms >= cutoff;
            }
            Ok(list.into_iter().next())
        })
    }

    fn upsert_device_heartbeat<'a>(&'a self, dev: DeviceRecord) -> BoxFut<'a, DeviceRecord> {
        Box::pin(async move {
            let now = now_ms();
            let existing = self.get_device(&dev.device_id).await?;
            let first_seen = existing.as_ref().map(|e| e.first_seen_ms).unwrap_or(now);
            let banned = existing.as_ref().map(|e| e.banned).unwrap_or(false);
            let ban_reason = existing.as_ref().and_then(|e| e.ban_reason.clone());
            let alias = dev.alias.or_else(|| existing.and_then(|e| e.alias));
            let payload = json!({
                "device_id": dev.device_id,
                "endpoint_id": dev.endpoint_id,
                "hostname": dev.hostname,
                "alias": alias,
                "os": dev.os,
                "app_version": dev.app_version,
                "banned": banned,
                "ban_reason": ban_reason,
                "active_in": dev.active_in,
                "active_out": dev.active_out,
                "first_seen_ms": first_seen,
                "last_seen_ms": now,
            });
            self.req(reqwest::Method::POST, "devices")
                .header("Prefer", "resolution=merge-duplicates")
                .json(&payload)
                .send()
                .await
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            Ok(DeviceRecord {
                device_id: dev.device_id,
                endpoint_id: dev.endpoint_id,
                hostname: dev.hostname,
                alias,
                os: dev.os,
                app_version: dev.app_version,
                banned,
                ban_reason,
                active_in: dev.active_in,
                active_out: dev.active_out,
                first_seen_ms: first_seen,
                last_seen_ms: now,
                online: true,
            })
        })
    }

    fn set_device_ban<'a>(
        &'a self,
        device_id: &'a str,
        banned: bool,
        reason: Option<String>,
    ) -> BoxFut<'a, bool> {
        Box::pin(async move {
            let res = self
                .req(
                    reqwest::Method::PATCH,
                    &format!("devices?device_id=eq.{device_id}"),
                )
                .json(&json!({ "banned": banned, "ban_reason": reason }))
                .send()
                .await
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            Ok(res.status().is_success())
        })
    }

    fn list_devices<'a>(&'a self) -> BoxFut<'a, Vec<DeviceRecord>> {
        Box::pin(async move {
            let cutoff = now_ms().saturating_sub(ONLINE_WINDOW_MS);
            let res = self
                .req(reqwest::Method::GET, "devices?select=*&order=last_seen_ms.desc")
                .send()
                .await
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            let mut list: Vec<DeviceRecord> = res
                .json()
                .await
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            for d in &mut list {
                d.online = d.last_seen_ms >= cutoff;
            }
            Ok(list)
        })
    }

    fn upsert_session<'a>(&'a self, s: SessionRecord) -> BoxFut<'a, ()> {
        Box::pin(async move {
            self.req(reqwest::Method::POST, "sessions")
                .header("Prefer", "resolution=merge-duplicates")
                .json(&s)
                .send()
                .await
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            Ok(())
        })
    }

    fn mark_session_ended<'a>(
        &'a self,
        session_id: &'a str,
        status: &'a str,
        ended_at_ms: u64,
        duration_secs: u64,
    ) -> BoxFut<'a, Option<SessionRecord>> {
        Box::pin(async move {
            let _ = self
                .req(
                    reqwest::Method::PATCH,
                    &format!("sessions?session_id=eq.{session_id}"),
                )
                .json(&json!({
                    "status": status,
                    "ended_at_ms": ended_at_ms,
                    "duration_secs": duration_secs,
                }))
                .send()
                .await
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            let res = self
                .req(
                    reqwest::Method::GET,
                    &format!("sessions?session_id=eq.{session_id}&select=*"),
                )
                .send()
                .await
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            let list: Vec<SessionRecord> = res
                .json()
                .await
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            Ok(list.into_iter().next())
        })
    }

    fn list_sessions<'a>(&'a self, limit: i64) -> BoxFut<'a, Vec<SessionRecord>> {
        Box::pin(async move {
            let res = self
                .req(
                    reqwest::Method::GET,
                    &format!("sessions?select=*&order=started_at_ms.desc&limit={}", limit.clamp(1, 500)),
                )
                .send()
                .await
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            res.json()
                .await
                .map_err(|e| StoreError::Backend(e.to_string()))
        })
    }

    fn add_log<'a>(
        &'a self,
        event_type: &'a str,
        actor: &'a str,
        target: &'a str,
        details: &'a str,
    ) -> BoxFut<'a, ()> {
        Box::pin(async move {
            self.req(reqwest::Method::POST, "audit_logs")
                .json(&json!({
                    "event_type": event_type,
                    "actor": actor,
                    "target": target,
                    "details": details,
                    "created_at_ms": now_ms(),
                }))
                .send()
                .await
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            Ok(())
        })
    }

    fn list_logs<'a>(&'a self, limit: i64) -> BoxFut<'a, Vec<AuditLogRecord>> {
        Box::pin(async move {
            let res = self
                .req(
                    reqwest::Method::GET,
                    &format!("audit_logs?select=*&order=id.desc&limit={}", limit.clamp(1, 500)),
                )
                .send()
                .await
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            res.json()
                .await
                .map_err(|e| StoreError::Backend(e.to_string()))
        })
    }

    fn overview<'a>(&'a self) -> BoxFut<'a, OverviewStats> {
        Box::pin(async move {
            let now = now_ms();
            let devices = self.list_devices().await?;
            let aliases = self.list_aliases().await?;
            let sessions = self.list_sessions(500).await?;
            let recent_logs = self.list_logs(6).await?;
            let total_mails = self.list_mail_logs(500).await?.len() as i64;

            let online_devices = devices.iter().filter(|d| d.online).count() as i64;
            let banned_devices = devices.iter().filter(|d| d.banned).count() as i64;
            let active_sessions = sessions.iter().filter(|s| s.status == "active").count() as i64;
            let ended_durations: Vec<u64> = sessions
                .iter()
                .filter(|s| s.duration_secs > 0)
                .map(|s| s.duration_secs)
                .collect();
            let avg_session_secs = if ended_durations.is_empty() {
                0
            } else {
                (ended_durations.iter().sum::<u64>() / ended_durations.len() as u64) as i64
            };

            let mut os_map: HashMap<String, i64> = HashMap::new();
            for d in &devices {
                *os_map.entry(d.os.clone()).or_insert(0) += 1;
            }
            let os_breakdown = os_map
                .into_iter()
                .map(|(label, count)| BucketCount { label, count })
                .collect();

            let mut tr_map: HashMap<String, i64> = HashMap::new();
            for s in &sessions {
                *tr_map.entry(s.transport.clone()).or_insert(0) += 1;
            }
            let transport_breakdown = tr_map
                .into_iter()
                .map(|(label, count)| BucketCount { label, count })
                .collect();

            Ok(OverviewStats {
                db_mode: self.mode_name().to_string(),
                mail_mode: String::new(),
                online_devices,
                total_devices: devices.len() as i64,
                banned_devices,
                active_sessions,
                total_sessions: sessions.len() as i64,
                total_aliases: aliases.len() as i64,
                total_mails,
                avg_session_secs,
                hourly_sessions: build_hourly_buckets(&sessions, now),
                os_breakdown,
                transport_breakdown,
                recent_logs,
            })
        })
    }
}
