export interface DeviceRecord {
  device_id: string;
  endpoint_id: string;
  internal_ip: string | null;
  external_ip: string | null;
  hostname: string;
  alias: string | null;
  os: string;
  app_version: string;
  banned: boolean;
  ban_reason: string | null;
  active_in: number;
  active_out: number;
  unread_messages_count?: number;
  first_seen_ms: number;
  last_seen_ms: number;
  online: boolean;
}

export interface DeviceMessageRecord {
  id: number;
  device_id: string;
  sender: "admin" | "device" | string;
  sender_name: string;
  body: string;
  read_by_device: boolean;
  read_by_admin: boolean;
  created_at_ms: number;
}

export interface AliasRecord {
  alias: string;
  device_id: string;
  endpoint_id: string;
  email: string;
  recovery_count: number;
  created_at_ms: number;
  updated_at_ms: number;
}

export interface MailLogRecord {
  id: number;
  to_email: string;
  subject: string;
  body_text: string;
  kind: string;
  delivery_mode: string;
  status: string;
  created_at_ms: number;
}

export interface SessionRecord {
  session_id: string;
  caller_device_id: string;
  caller_alias: string | null;
  host_device_id: string;
  host_alias: string | null;
  transport: string;
  status: string;
  started_at_ms: number;
  ended_at_ms: number | null;
  duration_secs: number;
}

export interface AdminUserRecord {
  id: number;
  username: string;
  display_name: string;
  email: string;
  role: "superadmin" | "admin" | "viewer" | string;
  active: boolean;
  created_at_ms: number;
  last_login_ms: number | null;
}

export interface AuditLogRecord {
  id: number;
  event_type: string;
  actor: string;
  target: string;
  details: string;
  created_at_ms: number;
}

export interface OverviewStats {
  db_mode: string;
  mail_mode: string;
  online_devices: number;
  total_devices: number;
  banned_devices: number;
  active_sessions: number;
  total_sessions: number;
  total_aliases: number;
  total_mails: number;
  avg_session_secs: number;
  hourly_sessions: Array<{ hour_label: string; count: number }>;
  os_breakdown: Array<{ label: string; count: number }>;
  transport_breakdown: Array<{ label: string; count: number }>;
  recent_logs: AuditLogRecord[];
}
