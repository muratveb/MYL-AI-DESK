-- MYL AI DESK — Supabase PostgreSQL Schema
-- Target subdomain: https://mylaidesk.muratyalcin.com.tr
-- Run this script in Supabase Dashboard -> SQL Editor.

CREATE TABLE IF NOT EXISTS devices (
    device_id       TEXT PRIMARY KEY,
    endpoint_id     TEXT NOT NULL,
    relay_url       TEXT,
    hostname        TEXT NOT NULL,
    alias           TEXT,
    os              TEXT NOT NULL DEFAULT 'windows',
    app_version     TEXT NOT NULL DEFAULT '0.1.0',
    banned          BOOLEAN NOT NULL DEFAULT FALSE,
    ban_reason      TEXT,
    active_in       INTEGER NOT NULL DEFAULT 0,
    active_out      INTEGER NOT NULL DEFAULT 0,
    first_seen_ms   BIGINT NOT NULL,
    last_seen_ms    BIGINT NOT NULL
);

CREATE TABLE IF NOT EXISTS aliases (
    alias           TEXT PRIMARY KEY,
    device_id       TEXT NOT NULL,
    endpoint_id     TEXT NOT NULL,
    email           TEXT NOT NULL DEFAULT '',
    recovery_hash   TEXT NOT NULL,
    recovery_count  INTEGER NOT NULL DEFAULT 0,
    created_at_ms   BIGINT NOT NULL,
    updated_at_ms   BIGINT NOT NULL
);

CREATE TABLE IF NOT EXISTS recovery_otps (
    challenge_id    TEXT PRIMARY KEY,
    alias           TEXT NOT NULL,
    email           TEXT NOT NULL,
    otp_hash        TEXT NOT NULL,
    attempts        INTEGER NOT NULL DEFAULT 0,
    expires_at_ms   BIGINT NOT NULL,
    used            BOOLEAN NOT NULL DEFAULT FALSE,
    created_at_ms   BIGINT NOT NULL
);

CREATE TABLE IF NOT EXISTS mail_outbox (
    id              BIGSERIAL PRIMARY KEY,
    to_email        TEXT NOT NULL,
    subject         TEXT NOT NULL,
    body_text       TEXT NOT NULL,
    kind            TEXT NOT NULL,
    delivery_mode   TEXT NOT NULL,
    status          TEXT NOT NULL,
    created_at_ms   BIGINT NOT NULL
);

CREATE TABLE IF NOT EXISTS sessions (
    session_id        TEXT PRIMARY KEY,
    caller_device_id  TEXT NOT NULL,
    caller_alias      TEXT,
    host_device_id    TEXT NOT NULL,
    host_alias        TEXT,
    transport         TEXT NOT NULL DEFAULT 'p2p',
    status            TEXT NOT NULL DEFAULT 'active',
    started_at_ms     BIGINT NOT NULL,
    ended_at_ms       BIGINT,
    duration_secs     BIGINT NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS audit_logs (
    id              BIGSERIAL PRIMARY KEY,
    event_type      TEXT NOT NULL,
    actor           TEXT NOT NULL,
    target          TEXT NOT NULL,
    details         TEXT NOT NULL,
    created_at_ms   BIGINT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_devices_last_seen ON devices (last_seen_ms DESC);
CREATE INDEX IF NOT EXISTS idx_devices_alias ON devices (alias);
CREATE INDEX IF NOT EXISTS idx_aliases_device_id ON aliases (device_id);
CREATE INDEX IF NOT EXISTS idx_aliases_email ON aliases (email);
CREATE INDEX IF NOT EXISTS idx_recovery_otps_alias ON recovery_otps (alias);
CREATE INDEX IF NOT EXISTS idx_mail_outbox_created ON mail_outbox (created_at_ms DESC);
CREATE INDEX IF NOT EXISTS idx_sessions_status ON sessions (status);
CREATE INDEX IF NOT EXISTS idx_sessions_started_at ON sessions (started_at_ms DESC);
CREATE INDEX IF NOT EXISTS idx_audit_logs_created_at ON audit_logs (created_at_ms DESC);

ALTER TABLE devices ADD COLUMN IF NOT EXISTS relay_url TEXT;

CREATE TABLE IF NOT EXISTS admin_users (
    id              BIGSERIAL PRIMARY KEY,
    username        TEXT UNIQUE NOT NULL,
    display_name    TEXT NOT NULL DEFAULT '',
    email           TEXT NOT NULL DEFAULT '',
    role            TEXT NOT NULL DEFAULT 'admin',
    password_hash   TEXT NOT NULL,
    active          BOOLEAN NOT NULL DEFAULT TRUE,
    created_at_ms   BIGINT NOT NULL,
    last_login_ms   BIGINT
);

CREATE TABLE IF NOT EXISTS admin_tokens (
    token           TEXT PRIMARY KEY,
    user_id         BIGINT REFERENCES admin_users(id) ON DELETE CASCADE,
    created_at_ms   BIGINT NOT NULL
);

CREATE TABLE IF NOT EXISTS terminate_queue (
    session_id      TEXT PRIMARY KEY,
    created_at_ms   BIGINT NOT NULL
);

CREATE TABLE IF NOT EXISTS recovery_attempts (
    alias           TEXT PRIMARY KEY,
    failures        INTEGER NOT NULL DEFAULT 0,
    locked_until_ms BIGINT NOT NULL DEFAULT 0
);

-- Enable Row Level Security (only the MYL AI DESK server using service_role accesses these tables).
ALTER TABLE devices ENABLE ROW LEVEL SECURITY;
ALTER TABLE aliases ENABLE ROW LEVEL SECURITY;
ALTER TABLE recovery_otps ENABLE ROW LEVEL SECURITY;
ALTER TABLE mail_outbox ENABLE ROW LEVEL SECURITY;
ALTER TABLE sessions ENABLE ROW LEVEL SECURITY;
ALTER TABLE audit_logs ENABLE ROW LEVEL SECURITY;
ALTER TABLE admin_users ENABLE ROW LEVEL SECURITY;
ALTER TABLE admin_tokens ENABLE ROW LEVEL SECURITY;
ALTER TABLE terminate_queue ENABLE ROW LEVEL SECURITY;
ALTER TABLE recovery_attempts ENABLE ROW LEVEL SECURITY;
