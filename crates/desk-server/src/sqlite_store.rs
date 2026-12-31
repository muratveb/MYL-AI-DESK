use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

use rusqlite::{Connection, OptionalExtension, params};

use crate::store::{
    AliasRecord, AuditLogRecord, BoxFut, BucketCount, DeviceRecord, MailLogRecord,
    ONLINE_WINDOW_MS, OverviewStats, RecoveryOtpRecord, SessionRecord, Store, StoreError,
    build_hourly_buckets, now_ms,
};

pub struct SqliteStore {
    conn: Mutex<Connection>,
}

impl SqliteStore {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        let conn = Connection::open(path).map_err(|e| StoreError::Backend(e.to_string()))?;
        let store = Self {
            conn: Mutex::new(conn),
        };
        store.init_schema()?;
        Ok(store)
    }

    pub fn open_in_memory() -> Result<Self, StoreError> {
        let conn = Connection::open_in_memory().map_err(|e| StoreError::Backend(e.to_string()))?;
        let store = Self {
            conn: Mutex::new(conn),
        };
        store.init_schema()?;
        Ok(store)
    }

    fn init_schema(&self) -> Result<(), StoreError> {
        let conn = self.conn.lock().map_err(|_| StoreError::Backend("lock".into()))?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE IF NOT EXISTS devices (
                 device_id TEXT PRIMARY KEY,
                 endpoint_id TEXT NOT NULL,
                 hostname TEXT NOT NULL,
                 alias TEXT,
                 os TEXT NOT NULL DEFAULT 'windows',
                 app_version TEXT NOT NULL DEFAULT '0.1.0',
                 banned INTEGER NOT NULL DEFAULT 0,
                 ban_reason TEXT,
                 active_in INTEGER NOT NULL DEFAULT 0,
                 active_out INTEGER NOT NULL DEFAULT 0,
                 first_seen_ms INTEGER NOT NULL,
                 last_seen_ms INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS aliases (
                 alias TEXT PRIMARY KEY,
                 device_id TEXT NOT NULL,
                 endpoint_id TEXT NOT NULL,
                 email TEXT NOT NULL DEFAULT '',
                 recovery_hash TEXT NOT NULL,
                 recovery_count INTEGER NOT NULL DEFAULT 0,
                 created_at_ms INTEGER NOT NULL,
                 updated_at_ms INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS recovery_otps (
                 challenge_id TEXT PRIMARY KEY,
                 alias TEXT NOT NULL,
                 email TEXT NOT NULL,
                 otp_hash TEXT NOT NULL,
                 attempts INTEGER NOT NULL DEFAULT 0,
                 expires_at_ms INTEGER NOT NULL,
                 used INTEGER NOT NULL DEFAULT 0,
                 created_at_ms INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS mail_outbox (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 to_email TEXT NOT NULL,
                 subject TEXT NOT NULL,
                 body_text TEXT NOT NULL,
                 kind TEXT NOT NULL,
                 delivery_mode TEXT NOT NULL,
                 status TEXT NOT NULL,
                 created_at_ms INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS sessions (
                 session_id TEXT PRIMARY KEY,
                 caller_device_id TEXT NOT NULL,
                 caller_alias TEXT,
                 host_device_id TEXT NOT NULL,
                 host_alias TEXT,
                 transport TEXT NOT NULL DEFAULT 'p2p',
                 status TEXT NOT NULL DEFAULT 'active',
                 started_at_ms INTEGER NOT NULL,
                 ended_at_ms INTEGER,
                 duration_secs INTEGER NOT NULL DEFAULT 0
             );
             CREATE TABLE IF NOT EXISTS audit_logs (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 event_type TEXT NOT NULL,
                 actor TEXT NOT NULL,
                 target TEXT NOT NULL,
                 details TEXT NOT NULL,
                 created_at_ms INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_devices_last_seen ON devices (last_seen_ms DESC);
             CREATE INDEX IF NOT EXISTS idx_sessions_status ON sessions (status);
             CREATE INDEX IF NOT EXISTS idx_sessions_started ON sessions (started_at_ms DESC);
             CREATE INDEX IF NOT EXISTS idx_logs_created ON audit_logs (created_at_ms DESC);
             CREATE INDEX IF NOT EXISTS idx_mail_created ON mail_outbox (created_at_ms DESC);",
        )
        .map_err(|e| StoreError::Backend(e.to_string()))?;

        // Safe upgrade for existing local SQLite databases created before email column existed.
        let _ = conn.execute(
            "ALTER TABLE aliases ADD COLUMN email TEXT NOT NULL DEFAULT ''",
            [],
        );
        Ok(())
    }
}

fn map_device(row: &rusqlite::Row<'_>, cutoff: u64) -> rusqlite::Result<DeviceRecord> {
    let last_seen_ms: i64 = row.get(11)?;
    Ok(DeviceRecord {
        device_id: row.get(0)?,
        endpoint_id: row.get(1)?,
        hostname: row.get(2)?,
        alias: row.get(3)?,
        os: row.get(4)?,
        app_version: row.get(5)?,
        banned: row.get::<_, i64>(6)? != 0,
        ban_reason: row.get(7)?,
        active_in: row.get(8)?,
        active_out: row.get(9)?,
        first_seen_ms: row.get::<_, i64>(10)? as u64,
        last_seen_ms: last_seen_ms as u64,
        online: (last_seen_ms as u64) >= cutoff,
    })
}

impl Store for SqliteStore {
    fn mode_name(&self) -> &'static str {
        "sqlite_local"
    }

    fn get_alias<'a>(&'a self, alias: &'a str) -> BoxFut<'a, Option<AliasRecord>> {
        Box::pin(async move {
            let conn = self.conn.lock().map_err(|_| StoreError::Backend("lock".into()))?;
            let rec = conn
                .query_row(
                    "SELECT alias, device_id, endpoint_id, email, recovery_hash, recovery_count, created_at_ms, updated_at_ms
                     FROM aliases WHERE alias = ?1",
                    params![alias],
                    |row| {
                        Ok(AliasRecord {
                            alias: row.get(0)?,
                            device_id: row.get(1)?,
                            endpoint_id: row.get(2)?,
                            email: row.get(3)?,
                            recovery_hash: Some(row.get(4)?),
                            recovery_count: row.get(5)?,
                            created_at_ms: row.get::<_, i64>(6)? as u64,
                            updated_at_ms: row.get::<_, i64>(7)? as u64,
                        })
                    },
                )
                .optional()
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            Ok(rec)
        })
    }

    fn upsert_alias<'a>(&'a self, rec: AliasRecord) -> BoxFut<'a, ()> {
        Box::pin(async move {
            let conn = self.conn.lock().map_err(|_| StoreError::Backend("lock".into()))?;
            conn.execute(
                "INSERT INTO aliases (alias, device_id, endpoint_id, email, recovery_hash, recovery_count, created_at_ms, updated_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(alias) DO UPDATE SET
                   device_id = excluded.device_id,
                   endpoint_id = excluded.endpoint_id,
                   email = excluded.email,
                   recovery_hash = excluded.recovery_hash,
                   recovery_count = excluded.recovery_count,
                   updated_at_ms = excluded.updated_at_ms",
                params![
                    rec.alias,
                    rec.device_id,
                    rec.endpoint_id,
                    rec.email,
                    rec.recovery_hash.unwrap_or_default(),
                    rec.recovery_count,
                    rec.created_at_ms as i64,
                    rec.updated_at_ms as i64,
                ],
            )
            .map_err(|e| StoreError::Backend(e.to_string()))?;
            let _ = conn.execute(
                "UPDATE devices SET alias = ?1 WHERE device_id = ?2",
                params![rec.alias, rec.device_id],
            );
            Ok(())
        })
    }

    fn delete_alias<'a>(&'a self, alias: &'a str) -> BoxFut<'a, bool> {
        Box::pin(async move {
            let conn = self.conn.lock().map_err(|_| StoreError::Backend("lock".into()))?;
            let changed = conn
                .execute("DELETE FROM aliases WHERE alias = ?1", params![alias])
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            let _ = conn.execute(
                "UPDATE devices SET alias = NULL WHERE alias = ?1",
                params![alias],
            );
            Ok(changed > 0)
        })
    }

    fn list_aliases<'a>(&'a self) -> BoxFut<'a, Vec<AliasRecord>> {
        Box::pin(async move {
            let conn = self.conn.lock().map_err(|_| StoreError::Backend("lock".into()))?;
            let mut stmt = conn
                .prepare(
                    "SELECT alias, device_id, endpoint_id, email, recovery_count, created_at_ms, updated_at_ms
                     FROM aliases ORDER BY updated_at_ms DESC",
                )
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            let rows = stmt
                .query_map([], |row| {
                    Ok(AliasRecord {
                        alias: row.get(0)?,
                        device_id: row.get(1)?,
                        endpoint_id: row.get(2)?,
                        email: row.get(3)?,
                        recovery_hash: None,
                        recovery_count: row.get(4)?,
                        created_at_ms: row.get::<_, i64>(5)? as u64,
                        updated_at_ms: row.get::<_, i64>(6)? as u64,
                    })
                })
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r.map_err(|e| StoreError::Backend(e.to_string()))?);
            }
            Ok(out)
        })
    }

    fn create_otp<'a>(&'a self, otp: RecoveryOtpRecord) -> BoxFut<'a, ()> {
        Box::pin(async move {
            let conn = self.conn.lock().map_err(|_| StoreError::Backend("lock".into()))?;
            conn.execute(
                "INSERT INTO recovery_otps (challenge_id, alias, email, otp_hash, attempts, expires_at_ms, used, created_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7)",
                params![
                    otp.challenge_id,
                    otp.alias,
                    otp.email,
                    otp.otp_hash,
                    otp.attempts,
                    otp.expires_at_ms as i64,
                    otp.created_at_ms as i64,
                ],
            )
            .map_err(|e| StoreError::Backend(e.to_string()))?;
            Ok(())
        })
    }

    fn get_otp<'a>(&'a self, challenge_id: &'a str) -> BoxFut<'a, Option<RecoveryOtpRecord>> {
        Box::pin(async move {
            let conn = self.conn.lock().map_err(|_| StoreError::Backend("lock".into()))?;
            let rec = conn
                .query_row(
                    "SELECT challenge_id, alias, email, otp_hash, attempts, expires_at_ms, used, created_at_ms
                     FROM recovery_otps WHERE challenge_id = ?1",
                    params![challenge_id],
                    |row| {
                        Ok(RecoveryOtpRecord {
                            challenge_id: row.get(0)?,
                            alias: row.get(1)?,
                            email: row.get(2)?,
                            otp_hash: row.get(3)?,
                            attempts: row.get(4)?,
                            expires_at_ms: row.get::<_, i64>(5)? as u64,
                            used: row.get::<_, i64>(6)? != 0,
                            created_at_ms: row.get::<_, i64>(7)? as u64,
                        })
                    },
                )
                .optional()
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            Ok(rec)
        })
    }

    fn increment_otp_attempts<'a>(&'a self, challenge_id: &'a str) -> BoxFut<'a, ()> {
        Box::pin(async move {
            let conn = self.conn.lock().map_err(|_| StoreError::Backend("lock".into()))?;
            conn.execute(
                "UPDATE recovery_otps SET attempts = attempts + 1 WHERE challenge_id = ?1",
                params![challenge_id],
            )
            .map_err(|e| StoreError::Backend(e.to_string()))?;
            Ok(())
        })
    }

    fn mark_otp_used<'a>(&'a self, challenge_id: &'a str) -> BoxFut<'a, ()> {
        Box::pin(async move {
            let conn = self.conn.lock().map_err(|_| StoreError::Backend("lock".into()))?;
            conn.execute(
                "UPDATE recovery_otps SET used = 1 WHERE challenge_id = ?1",
                params![challenge_id],
            )
            .map_err(|e| StoreError::Backend(e.to_string()))?;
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
            let conn = self.conn.lock().map_err(|_| StoreError::Backend("lock".into()))?;
            conn.execute(
                "INSERT INTO mail_outbox (to_email, subject, body_text, kind, delivery_mode, status, created_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![to_email, subject, body_text, kind, delivery_mode, status, now_ms() as i64],
            )
            .map_err(|e| StoreError::Backend(e.to_string()))?;
            Ok(())
        })
    }

    fn list_mail_logs<'a>(&'a self, limit: i64) -> BoxFut<'a, Vec<MailLogRecord>> {
        Box::pin(async move {
            let conn = self.conn.lock().map_err(|_| StoreError::Backend("lock".into()))?;
            let mut stmt = conn
                .prepare(
                    "SELECT id, to_email, subject, body_text, kind, delivery_mode, status, created_at_ms
                     FROM mail_outbox ORDER BY id DESC LIMIT ?1",
                )
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            let rows = stmt
                .query_map(params![limit.clamp(1, 500)], |row| {
                    Ok(MailLogRecord {
                        id: row.get(0)?,
                        to_email: row.get(1)?,
                        subject: row.get(2)?,
                        body_text: row.get(3)?,
                        kind: row.get(4)?,
                        delivery_mode: row.get(5)?,
                        status: row.get(6)?,
                        created_at_ms: row.get::<_, i64>(7)? as u64,
                    })
                })
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r.map_err(|e| StoreError::Backend(e.to_string()))?);
            }
            Ok(out)
        })
    }

    fn get_device<'a>(&'a self, device_id: &'a str) -> BoxFut<'a, Option<DeviceRecord>> {
        Box::pin(async move {
            let cutoff = now_ms().saturating_sub(ONLINE_WINDOW_MS);
            let conn = self.conn.lock().map_err(|_| StoreError::Backend("lock".into()))?;
            let rec = conn
                .query_row(
                    "SELECT device_id, endpoint_id, hostname, alias, os, app_version, banned, ban_reason, active_in, active_out, first_seen_ms, last_seen_ms
                     FROM devices WHERE device_id = ?1",
                    params![device_id],
                    |row| map_device(row, cutoff),
                )
                .optional()
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            Ok(rec)
        })
    }

    fn upsert_device_heartbeat<'a>(&'a self, dev: DeviceRecord) -> BoxFut<'a, DeviceRecord> {
        Box::pin(async move {
            let now = now_ms();
            let cutoff = now.saturating_sub(ONLINE_WINDOW_MS);
            let conn = self.conn.lock().map_err(|_| StoreError::Backend("lock".into()))?;
            conn.execute(
                "INSERT INTO devices (device_id, endpoint_id, hostname, alias, os, app_version, banned, ban_reason, active_in, active_out, first_seen_ms, last_seen_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, NULL, ?7, ?8, ?9, ?9)
                 ON CONFLICT(device_id) DO UPDATE SET
                   endpoint_id = excluded.endpoint_id,
                   hostname = excluded.hostname,
                   alias = COALESCE(excluded.alias, devices.alias),
                   os = excluded.os,
                   app_version = excluded.app_version,
                   active_in = excluded.active_in,
                   active_out = excluded.active_out,
                   last_seen_ms = excluded.last_seen_ms",
                params![
                    dev.device_id,
                    dev.endpoint_id,
                    dev.hostname,
                    dev.alias,
                    dev.os,
                    dev.app_version,
                    dev.active_in,
                    dev.active_out,
                    now as i64,
                ],
            )
            .map_err(|e| StoreError::Backend(e.to_string()))?;
            let rec = conn
                .query_row(
                    "SELECT device_id, endpoint_id, hostname, alias, os, app_version, banned, ban_reason, active_in, active_out, first_seen_ms, last_seen_ms
                     FROM devices WHERE device_id = ?1",
                    params![dev.device_id],
                    |row| map_device(row, cutoff),
                )
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            Ok(rec)
        })
    }

    fn set_device_ban<'a>(
        &'a self,
        device_id: &'a str,
        banned: bool,
        reason: Option<String>,
    ) -> BoxFut<'a, bool> {
        Box::pin(async move {
            let conn = self.conn.lock().map_err(|_| StoreError::Backend("lock".into()))?;
            let changed = conn
                .execute(
                    "UPDATE devices SET banned = ?1, ban_reason = ?2 WHERE device_id = ?3",
                    params![if banned { 1 } else { 0 }, reason, device_id],
                )
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            Ok(changed > 0)
        })
    }

    fn list_devices<'a>(&'a self) -> BoxFut<'a, Vec<DeviceRecord>> {
        Box::pin(async move {
            let cutoff = now_ms().saturating_sub(ONLINE_WINDOW_MS);
            let conn = self.conn.lock().map_err(|_| StoreError::Backend("lock".into()))?;
            let mut stmt = conn
                .prepare(
                    "SELECT device_id, endpoint_id, hostname, alias, os, app_version, banned, ban_reason, active_in, active_out, first_seen_ms, last_seen_ms
                     FROM devices ORDER BY last_seen_ms DESC",
                )
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            let rows = stmt
                .query_map([], |row| map_device(row, cutoff))
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r.map_err(|e| StoreError::Backend(e.to_string()))?);
            }
            Ok(out)
        })
    }

    fn upsert_session<'a>(&'a self, s: SessionRecord) -> BoxFut<'a, ()> {
        Box::pin(async move {
            let conn = self.conn.lock().map_err(|_| StoreError::Backend("lock".into()))?;
            conn.execute(
                "INSERT INTO sessions (session_id, caller_device_id, caller_alias, host_device_id, host_alias, transport, status, started_at_ms, ended_at_ms, duration_secs)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                 ON CONFLICT(session_id) DO UPDATE SET
                   transport = excluded.transport,
                   status = excluded.status,
                   ended_at_ms = excluded.ended_at_ms,
                   duration_secs = excluded.duration_secs",
                params![
                    s.session_id,
                    s.caller_device_id,
                    s.caller_alias,
                    s.host_device_id,
                    s.host_alias,
                    s.transport,
                    s.status,
                    s.started_at_ms as i64,
                    s.ended_at_ms.map(|v| v as i64),
                    s.duration_secs as i64,
                ],
            )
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
            let conn = self.conn.lock().map_err(|_| StoreError::Backend("lock".into()))?;
            conn.execute(
                "UPDATE sessions SET status = ?1, ended_at_ms = ?2, duration_secs = CASE WHEN ?3 > 0 THEN ?3 ELSE MAX(0, (?2 - started_at_ms) / 1000) END
                 WHERE session_id = ?4",
                params![status, ended_at_ms as i64, duration_secs as i64, session_id],
            )
            .map_err(|e| StoreError::Backend(e.to_string()))?;
            let rec = conn
                .query_row(
                    "SELECT session_id, caller_device_id, caller_alias, host_device_id, host_alias, transport, status, started_at_ms, ended_at_ms, duration_secs
                     FROM sessions WHERE session_id = ?1",
                    params![session_id],
                    |row| {
                        Ok(SessionRecord {
                            session_id: row.get(0)?,
                            caller_device_id: row.get(1)?,
                            caller_alias: row.get(2)?,
                            host_device_id: row.get(3)?,
                            host_alias: row.get(4)?,
                            transport: row.get(5)?,
                            status: row.get(6)?,
                            started_at_ms: row.get::<_, i64>(7)? as u64,
                            ended_at_ms: row.get::<_, Option<i64>>(8)?.map(|v| v as u64),
                            duration_secs: row.get::<_, i64>(9)? as u64,
                        })
                    },
                )
                .optional()
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            Ok(rec)
        })
    }

    fn list_sessions<'a>(&'a self, limit: i64) -> BoxFut<'a, Vec<SessionRecord>> {
        Box::pin(async move {
            let conn = self.conn.lock().map_err(|_| StoreError::Backend("lock".into()))?;
            let mut stmt = conn
                .prepare(
                    "SELECT session_id, caller_device_id, caller_alias, host_device_id, host_alias, transport, status, started_at_ms, ended_at_ms, duration_secs
                     FROM sessions ORDER BY started_at_ms DESC LIMIT ?1",
                )
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            let rows = stmt
                .query_map(params![limit.clamp(1, 500)], |row| {
                    Ok(SessionRecord {
                        session_id: row.get(0)?,
                        caller_device_id: row.get(1)?,
                        caller_alias: row.get(2)?,
                        host_device_id: row.get(3)?,
                        host_alias: row.get(4)?,
                        transport: row.get(5)?,
                        status: row.get(6)?,
                        started_at_ms: row.get::<_, i64>(7)? as u64,
                        ended_at_ms: row.get::<_, Option<i64>>(8)?.map(|v| v as u64),
                        duration_secs: row.get::<_, i64>(9)? as u64,
                    })
                })
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r.map_err(|e| StoreError::Backend(e.to_string()))?);
            }
            Ok(out)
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
            let conn = self.conn.lock().map_err(|_| StoreError::Backend("lock".into()))?;
            conn.execute(
                "INSERT INTO audit_logs (event_type, actor, target, details, created_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![event_type, actor, target, details, now_ms() as i64],
            )
            .map_err(|e| StoreError::Backend(e.to_string()))?;
            Ok(())
        })
    }

    fn list_logs<'a>(&'a self, limit: i64) -> BoxFut<'a, Vec<AuditLogRecord>> {
        Box::pin(async move {
            let conn = self.conn.lock().map_err(|_| StoreError::Backend("lock".into()))?;
            let mut stmt = conn
                .prepare(
                    "SELECT id, event_type, actor, target, details, created_at_ms
                     FROM audit_logs ORDER BY id DESC LIMIT ?1",
                )
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            let rows = stmt
                .query_map(params![limit.clamp(1, 500)], |row| {
                    Ok(AuditLogRecord {
                        id: row.get(0)?,
                        event_type: row.get(1)?,
                        actor: row.get(2)?,
                        target: row.get(3)?,
                        details: row.get(4)?,
                        created_at_ms: row.get::<_, i64>(5)? as u64,
                    })
                })
                .map_err(|e| StoreError::Backend(e.to_string()))?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r.map_err(|e| StoreError::Backend(e.to_string()))?);
            }
            Ok(out)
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
            let mut os_breakdown: Vec<BucketCount> = os_map
                .into_iter()
                .map(|(label, count)| BucketCount { label, count })
                .collect();
            os_breakdown.sort_by(|a, b| b.count.cmp(&a.count));

            let mut tr_map: HashMap<String, i64> = HashMap::new();
            for s in &sessions {
                *tr_map.entry(s.transport.clone()).or_insert(0) += 1;
            }
            let mut transport_breakdown: Vec<BucketCount> = tr_map
                .into_iter()
                .map(|(label, count)| BucketCount { label, count })
                .collect();
            transport_breakdown.sort_by(|a, b| b.count.cmp(&a.count));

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
