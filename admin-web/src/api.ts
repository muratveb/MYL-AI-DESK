import type {
  AdminUserRecord,
  AliasRecord,
  AuditLogRecord,
  DeviceMessageRecord,
  DeviceRecord,
  MailLogRecord,
  OverviewStats,
  SessionRecord,
} from "./types";

const TOKEN_KEY = "myl_admin_token";

export function getToken() {
  return localStorage.getItem(TOKEN_KEY);
}
export function setToken(t: string | null) {
  if (t) localStorage.setItem(TOKEN_KEY, t);
  else localStorage.removeItem(TOKEN_KEY);
}

function apiUrl(path: string): string {
  const clean = path.replace(/^\/+/, "");
  const pathname = window.location.pathname;
  const dir = pathname.endsWith("/") ? pathname : pathname.replace(/\/[^/]*$/, "/");
  return `${window.location.origin}${dir}${clean}`;
}

async function req<T>(path: string, init: RequestInit = {}): Promise<T> {
  const token = getToken();
  const headers: Record<string, string> = {
    "Content-Type": "application/json",
    ...(init.headers as Record<string, string> | undefined),
  };
  if (token) headers.Authorization = `Bearer ${token}`;
  const res = await fetch(apiUrl(path), { ...init, headers });
  if (res.status === 401) {
    throw new Error("UNAUTHORIZED");
  }
  if (!res.ok) {
    const err = await res.json().catch(() => ({}));
    throw new Error((err as { error?: string }).error || `HTTP ${res.status}`);
  }
  return res.json() as Promise<T>;
}

export const adminApi = {
  login: (username: string, password: string) =>
    req<{
      token: string;
      user?: { id: number; username: string; display_name: string; email: string; role: string };
      db_mode: string;
      mail_mode: string;
    }>("/api/admin/login", {
      method: "POST",
      body: JSON.stringify({ username, password }),
    }),
  users: () => req<AdminUserRecord[]>("/api/admin/users"),
  createUser: (payload: {
    username: string;
    display_name: string;
    email: string;
    role: string;
    password: string;
  }) =>
    req<AdminUserRecord>("/api/admin/users", {
      method: "POST",
      body: JSON.stringify(payload),
    }),
  updateUserPassword: (id: number, new_password: string) =>
    req(`/api/admin/users/${id}/password`, {
      method: "POST",
      body: JSON.stringify({ new_password }),
    }),
  updateUser: (
    id: number,
    patch: { display_name?: string; email?: string; role?: string; active?: boolean },
  ) =>
    req(`/api/admin/users/${id}/update`, {
      method: "POST",
      body: JSON.stringify(patch),
    }),
  deleteUser: (id: number) =>
    req(`/api/admin/users/${id}`, { method: "DELETE" }),
  overview: () => req<OverviewStats>("/api/admin/overview"),
  devices: () => req<DeviceRecord[]>("/api/admin/devices"),
  banDevice: (id: string, reason: string) =>
    req(`/api/admin/devices/${encodeURIComponent(id)}/ban`, {
      method: "POST",
      body: JSON.stringify({ reason }),
    }),
  unbanDevice: (id: string) =>
    req(`/api/admin/devices/${encodeURIComponent(id)}/unban`, { method: "POST" }),
  deviceMessages: (deviceId: string) =>
    req<DeviceMessageRecord[]>(`/api/admin/devices/${encodeURIComponent(deviceId)}/messages`),
  sendDeviceMessage: (deviceId: string, body: string) =>
    req<DeviceMessageRecord>(`/api/admin/devices/${encodeURIComponent(deviceId)}/messages`, {
      method: "POST",
      body: JSON.stringify({ body }),
    }),
  aliases: () => req<AliasRecord[]>("/api/admin/aliases"),
  deleteAlias: (alias: string) =>
    req(`/api/admin/aliases/${encodeURIComponent(alias)}`, { method: "DELETE" }),
  sessions: () => req<SessionRecord[]>("/api/admin/sessions"),
  terminateSession: (sessionId: string) =>
    req(`/api/admin/sessions/${encodeURIComponent(sessionId)}/terminate`, {
      method: "POST",
    }),
  logs: () => req<AuditLogRecord[]>("/api/admin/logs"),
  mails: () => req<MailLogRecord[]>("/api/admin/mails"),
  schema: () => req<{ sql: string; subdomain: string }>("/api/admin/schema"),
};
