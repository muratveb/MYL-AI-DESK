export type ThemeMode =
  | "dark"
  | "obsidian_violet"
  | "emerald_matrix"
  | "crimson_carbon"
  | "amber_graphite"
  | "nord_arctic"
  | "light"
  | "porcelain_indigo"
  | "mint_breeze"
  | "sand_latte"
  | "rose_quartz"
  | "slate_mist";
export type LookMode = "classic" | "neon" | "cabin";
export type QualityPreset = "auto" | "ultra" | "high" | "balanced" | "low_bandwidth";
export type TransportKind = "p2p" | "relay" | "lan";

export interface IdentityView {
  device_id: string;
  device_id_formatted: string;
  alias: string | null;
  endpoint_id: string;
  fingerprint: string;
  hostname: string;
}

export interface NetworkStatus {
  online: boolean;
  server_connected?: boolean;
  dht_ready: boolean;
  dht_published: boolean;
  lan_ready: boolean;
  endpoint_id: string;
  relay_url: string | null;
  proxy_detected: string | null;
  last_error: string | null;
  status_text: string;
}

export interface RelayDiagResult {
  name: string;
  url: string;
  ok: boolean;
  status: number | null;
  latency_ms: number;
  error: string | null;
}

export interface NetworkDiagnosticsReport {
  iroh_online: boolean;
  relay_url: string | null;
  proxy_detected: string | null;
  direct_ticket: string;
  internet_ok: boolean;
  server_ok: boolean;
  any_relay_ok: boolean;
  checks: RelayDiagResult[];
  summary_tr: string;
}

export interface InstallStatus {
  is_installed: boolean;
  running_from_installed: boolean;
  install_path: string | null;
  current_exe: string;
  autostart_enabled: boolean;
  service_installed: boolean;
  scope: "system" | "user" | "portable" | string;
}

export interface InstallOptions {
  autostart: boolean;
  desktop_shortcut: boolean;
  install_service: boolean;
  relaunch: boolean;
}

export interface InstallResult {
  installed_path: string;
  scope: string;
  autostart_enabled: boolean;
  service_installed: boolean;
  relaunching: boolean;
  message: string;
}

export interface Folder {
  id: string;
  name: string;
  color: string;
  expanded: boolean;
}

export interface SavedDevice {
  id: string;
  folder_id: string | null;
  name: string;
  target: string;
  tags: string[];
  notes: string;
  saved_password: string | null;
  preferred_quality: QualityPreset;
  last_connected_ms: number | null;
  favorite: boolean;
}

export interface TrustedPeer {
  target_key: string;
  endpoint_id: string;
  fingerprint: string;
  device_id: string;
  alias: string | null;
  first_seen_ms: number;
  last_seen_ms: number;
}

export interface RecentSession {
  target: string;
  display_name: string;
  device_id: string | null;
  alias: string | null;
  connected_at_ms: number;
  duration_secs: number;
}

export interface AppSettings {
  language: string;
  theme: ThemeMode;
  look: LookMode;
  default_quality: QualityPreset;
  require_consent: boolean;
  allow_unattended: boolean;
  unattended_password_hash: string | null;
  alias_prompt_done: boolean;
  lan_discovery_enabled: boolean;
  clipboard_file_transfer: boolean;
  auto_update: boolean;
  registry_url: string;
}

export interface SyncFilesResult {
  has_files: boolean;
  already_synced: boolean;
  file_count: number;
  total_bytes: number;
  skipped_large: boolean;
}

export interface FileTransferProgressEvent {
  session_id: string;
  batch_id: string;
  filename: string;
  sent_bytes: number;
  total_bytes: number;
  file_idx: number;
  file_count: number;
  done: boolean;
  error: string | null;
}

export interface FileTransferAckEvent {
  session_id: string;
  batch_id: string;
  ok: boolean;
  message: string;
}

export interface SwitchSidesEvent {
  session_id: string;
  target: string;
  label: string;
}

export interface StartRecordingResult {
  recording_id: string;
  path: string;
}

export interface CaptivePortalStatus {
  state:
    | "disabled"
    | "idle"
    | "online"
    | "authenticated"
    | "portal_detected"
    | "auth_failed"
    | "paused_lockout"
    | "captcha_blocked"
    | "error"
    | string;
  message: string;
  last_check_ms: number | null;
  last_auth_ms: number | null;
  last_portal_url: string | null;
  auth_count: number;
  consecutive_auth_failures: number;
  paused_for_lockout: boolean;
  keepalive_active: boolean;
}

export interface CaptivePortalView {
  enabled: boolean;
  username: string;
  has_password: boolean;
  portal_url: string;
  check_interval_secs: number;
  status: CaptivePortalStatus;
}

export interface AliasCheckResult {
  normalized: string | null;
  valid: boolean;
  available: boolean;
  reason: string | null;
  server_reachable: boolean;
}

export interface ClaimAliasResponse {
  identity: IdentityView;
  email: string;
  recovery_key: string;
  claimed_at_ms: number;
  mail_delivery_mode: string;
  mail_sent: boolean;
}

export interface RecoveryChallengeResponse {
  challenge_id: string;
  masked_email: string;
  expires_in_secs: number;
  delivery_mode: string;
}

export interface NetworkPeerView {
  device_id: string;
  alias: string | null;
  endpoint_id: string;
  hostname: string;
  online: boolean;
  first_seen_ms: number;
  last_seen_ms: number;
}

export interface AdminMessage {
  id: number;
  device_id: string;
  sender: "admin" | "device" | string;
  sender_name: string;
  body: string;
  created_at_ms: number;
}

export interface DeviceOnlineStatus {
  online: boolean;
  last_seen_ms: number | null;
  device_id: string | null;
  alias: string | null;
}

export interface UpdateInfo {
  current_version: string;
  latest_version: string;
  update_available: boolean;
  notes: string;
  download_url: string | null;
  published_at: string | null;
  source: string;
}

export interface UpdateProgress {
  stage: string;
  percent: number;
  message: string;
}

export interface RemoteActionResultEvent {
  session_id: string;
  action: string;
  ok: boolean;
  message: string;
}

export interface BootstrapState {
  app_version: string;
  identity: IdentityView;
  network: NetworkStatus;
  install_status: InstallStatus;
  folders: Folder[];
  devices: SavedDevice[];
  trusted_peers: Record<string, TrustedPeer>;
  recent: RecentSession[];
  settings: AppSettings;
  network_peers: NetworkPeerView[];
}

export interface MonitorInfo {
  index: number;
  name: string;
  width: number;
  height: number;
  is_primary: boolean;
}

export interface SessionPermissions {
  allow_input: boolean;
  allow_clipboard: boolean;
}

export interface SessionStarted {
  session_id: string;
  target: string;
  host_id: string;
  host_alias: string | null;
  host_hostname: string;
  fingerprint: string;
  monitors: MonitorInfo[];
  permissions: SessionPermissions;
  transport: TransportKind;
  local_ws_url?: string;
  local_ws_token?: string;
}

export interface SessionStatsEvent {
  session_id: string;
  rtt_ms: number;
  fps: number;
  transport: TransportKind;
}

export interface SessionClosedEvent {
  session_id: string;
  reason: string;
}

export interface SessionCursorEvent {
  session_id: string;
  cursor: string;
}

export interface IncomingRequestPayload {
  request_id: string;
  caller_id: string;
  caller_alias: string | null;
  caller_hostname: string;
  fingerprint: string;
}

export interface HostSessionEvent {
  session_id: string;
  active: boolean;
  caller_label: string;
  caller_id: string;
  allow_input: boolean;
  allow_clipboard: boolean;
}

export interface ConnectErrorPayload {
  code: string;
  message: string;
  old_fingerprint?: string;
  new_fingerprint?: string;
  new_endpoint_id?: string;
}

export type InputEvent =
  | { kind: "mouse_move"; x: number; y: number }
  | { kind: "mouse_button"; button: "left" | "right" | "middle"; down: boolean }
  | { kind: "mouse_wheel"; dx: number; dy: number }
  | { kind: "key"; code: string; down: boolean }
  | { kind: "release_all_keys" }
  | { kind: "send_sas" };

export interface RemoteTab {
  tabId: string;
  sessionId: string | null;
  title: string;
  target: string;
  tone: string;
  status: "connecting" | "connected" | "error" | "closed";
  errorMessage?: string;
  startedAt: number;
  monitors: MonitorInfo[];
  activeMonitor: number;
  quality: QualityPreset;
  permissions: SessionPermissions;
  fingerprint: string;
  rttMs: number;
  fps: number;
  transport: TransportKind;
  hostId?: string;
  cursor?: string;
}
