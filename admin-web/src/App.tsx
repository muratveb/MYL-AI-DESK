import { useCallback, useEffect, useMemo, useState } from "react";
import { adminApi, getToken, setToken } from "./api";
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

type Tab = "overview" | "sessions" | "devices" | "aliases" | "users" | "mails" | "logs" | "deploy";

function fmtDate(ms: number) {
  return new Date(ms).toLocaleString("tr-TR", {
    day: "2-digit",
    month: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
  });
}

function fmtId(id: string) {
  return id.length === 16
    ? `${id.slice(0, 4)} ${id.slice(4, 8)} ${id.slice(8, 12)} ${id.slice(12, 16)}`
    : id;
}

function fmtDur(secs: number) {
  if (secs < 60) return `${secs} sn`;
  return `${Math.floor(secs / 60)} dk ${secs % 60} sn`;
}

export default function App() {
  const [authed, setAuthed] = useState(Boolean(getToken()));
  const [username, setUsername] = useState("admin");
  const [password, setPassword] = useState("");
  const [loginErr, setLoginErr] = useState<string | null>(null);

  const [tab, setTab] = useState<Tab>("overview");
  const [drawerOpen, setDrawerOpen] = useState(false);
  const [overview, setOverview] = useState<OverviewStats | null>(null);
  const [devices, setDevices] = useState<DeviceRecord[]>([]);
  const [aliases, setAliases] = useState<AliasRecord[]>([]);
  const [users, setUsers] = useState<AdminUserRecord[]>([]);
  const [sessions, setSessions] = useState<SessionRecord[]>([]);
  const [mails, setMails] = useState<MailLogRecord[]>([]);
  const [logs, setLogs] = useState<AuditLogRecord[]>([]);
  const [schema, setSchema] = useState<{ sql: string; subdomain: string } | null>(null);
  const [query, setQuery] = useState("");
  const [copied, setCopied] = useState<string | null>(null);
  const [openMailId, setOpenMailId] = useState<number | null>(null);

  // Admin Users management state
  const [showNewUser, setShowNewUser] = useState(false);
  const [newUser, setNewUser] = useState({
    username: "",
    display_name: "",
    email: "",
    role: "admin",
    password: "",
  });
  const [resetPwUserId, setResetPwUserId] = useState<number | null>(null);
  const [resetPwValue, setResetPwValue] = useState("");
  const [userFeedback, setUserFeedback] = useState<{ ok: boolean; text: string } | null>(null);

  // Live Admin <-> Device Messaging state
  const [chatDevice, setChatDevice] = useState<DeviceRecord | null>(null);
  const [chatMessages, setChatMessages] = useState<DeviceMessageRecord[]>([]);
  const [chatInput, setChatInput] = useState("");
  const [chatSending, setChatSending] = useState(false);
  const [chatErr, setChatErr] = useState<string | null>(null);

  const refreshAll = useCallback(async () => {
    try {
      const [ov, dv, al, us, ss, ml, lg] = await Promise.all([
        adminApi.overview(),
        adminApi.devices(),
        adminApi.aliases(),
        adminApi.users().catch(() => [] as AdminUserRecord[]),
        adminApi.sessions(),
        adminApi.mails(),
        adminApi.logs(),
      ]);
      setOverview(ov);
      setDevices(dv);
      setAliases(al);
      setUsers(us);
      setSessions(ss);
      setMails(ml);
      setLogs(lg);
    } catch (e) {
      if ((e as Error).message === "UNAUTHORIZED") {
        setToken(null);
        setAuthed(false);
      }
    }
  }, []);

  useEffect(() => {
    if (!authed) return;
    void refreshAll();
    void adminApi.schema().then(setSchema).catch(() => {});
    const id = setInterval(() => void refreshAll(), 5000);
    return () => clearInterval(id);
  }, [authed, refreshAll]);

  useEffect(() => {
    if (!authed || !chatDevice) return;
    let active = true;
    const load = async () => {
      try {
        const list = await adminApi.deviceMessages(chatDevice.device_id);
        if (active) {
          setChatMessages(list);
          setChatErr(null);
        }
      } catch (e) {
        if (active) setChatErr((e as Error).message);
      }
    };
    void load();
    const id = setInterval(() => void load(), 2500);
    return () => {
      active = false;
      clearInterval(id);
    };
  }, [authed, chatDevice]);

  const copy = async (key: string, text: string) => {
    await navigator.clipboard.writeText(text);
    setCopied(key);
    setTimeout(() => setCopied(null), 1500);
  };

  const q = query.trim().toLowerCase();
  const filteredDevices = useMemo(
    () =>
      devices.filter(
        (d) =>
          !q ||
          d.device_id.includes(q) ||
          d.hostname.toLowerCase().includes(q) ||
          (d.alias && d.alias.toLowerCase().includes(q)) ||
          (d.internal_ip && d.internal_ip.toLowerCase().includes(q)) ||
          (d.external_ip && d.external_ip.toLowerCase().includes(q)),
      ),
    [devices, q],
  );
  const filteredAliases = useMemo(
    () =>
      aliases.filter(
        (a) =>
          !q ||
          a.alias.toLowerCase().includes(q) ||
          a.device_id.includes(q) ||
          (a.email && a.email.toLowerCase().includes(q)),
      ),
    [aliases, q],
  );
  const filteredMails = useMemo(
    () =>
      mails.filter(
        (m) =>
          !q ||
          m.to_email.toLowerCase().includes(q) ||
          m.subject.toLowerCase().includes(q) ||
          m.kind.toLowerCase().includes(q),
      ),
    [mails, q],
  );
  const filteredLogs = useMemo(
    () =>
      logs.filter(
        (l) =>
          !q ||
          l.event_type.toLowerCase().includes(q) ||
          l.target.toLowerCase().includes(q) ||
          l.details.toLowerCase().includes(q),
      ),
    [logs, q],
  );

  if (!authed) {
    return (
      <div className="min-h-screen flex items-center justify-center p-4 bg-[#070b13]">
        <form
          onSubmit={async (e) => {
            e.preventDefault();
            setLoginErr(null);
            try {
              const res = await adminApi.login(username.trim() || "admin", password);
              setToken(res.token);
              setAuthed(true);
            } catch (err) {
              setLoginErr((err as Error).message);
            }
          }}
          className="w-full max-w-sm card rounded-2xl p-6 sm:p-7 space-y-5 shadow-2xl"
        >
          <div>
            <div className="text-[11px] font-mono uppercase tracking-[0.2em] text-sky-400">
              MYL AI DESK
            </div>
            <h1 className="text-xl font-bold text-slate-100 mt-1">
              Geliştirici Admin Paneli
            </h1>
            <p className="text-xs text-slate-400 mt-1">
              Canlı cihazlar, bağlantılar, takma adlar, kullanıcılar ve veritabanı yönetimi.
            </p>
          </div>
          <div className="space-y-3">
            <div className="space-y-1.5">
              <label className="text-xs text-slate-300">Kullanıcı Adı</label>
              <input
                type="text"
                value={username}
                onChange={(e) => setUsername(e.target.value)}
                placeholder="admin"
                autoComplete="username"
                className="w-full px-3.5 py-2.5 rounded-lg bg-[#060a11] border border-white/10 text-sm text-slate-100 focus:outline-none focus:border-sky-400"
              />
            </div>
            <div className="space-y-1.5">
              <label className="text-xs text-slate-300">Şifre</label>
              <input
                type="password"
                value={password}
                onChange={(e) => setPassword(e.target.value)}
                placeholder="Şifrenizi girin..."
                autoComplete="current-password"
                autoFocus
                className="w-full px-3.5 py-2.5 rounded-lg bg-[#060a11] border border-white/10 text-sm text-slate-100 focus:outline-none focus:border-sky-400"
              />
            </div>
            {loginErr && <div className="text-xs text-red-400">{loginErr}</div>}
          </div>
          <button
            type="submit"
            className="w-full py-2.5 rounded-lg bg-sky-500 hover:bg-sky-400 text-slate-950 text-xs font-bold cursor-pointer"
          >
            Panele Giriş Yap
          </button>
        </form>
      </div>
    );
  }

  const maxHour = Math.max(1, ...(overview?.hourly_sessions.map((p) => p.count) ?? [1]));

  const navItems: Array<{ id: Tab; label: string; badge?: number }> = [
    { id: "overview", label: "Genel Bakış" },
    { id: "sessions", label: "Bağlantılar", badge: overview?.active_sessions },
    { id: "devices", label: "Cihazlar", badge: overview?.online_devices },
    { id: "aliases", label: "Takma Adlar", badge: overview?.total_aliases },
    { id: "users", label: "Kullanıcılar", badge: users.length },
    { id: "mails", label: "E-posta Kayıtları", badge: overview?.total_mails },
    { id: "logs", label: "Denetim Kayıtları" },
    { id: "deploy", label: "Supabase & Yayın" },
  ];

  const currentLabel = navItems.find((n) => n.id === tab)?.label ?? "Genel Bakış";

  const selectNav = (id: Tab) => {
    setTab(id);
    setQuery("");
    setDrawerOpen(false);
  };

  const sidebarContent = (
    <div className="flex flex-col h-full">
      <div className="h-14 px-4 border-b border-white/[0.06] flex items-center justify-between shrink-0">
        <div className="flex items-center gap-2.5 min-w-0">
          <div className="w-8 h-8 rounded-lg bg-sky-500/15 border border-sky-400/25 flex items-center justify-center text-sky-300 font-bold text-xs shrink-0">
            M
          </div>
          <div className="min-w-0">
            <div className="text-xs font-bold tracking-wider text-slate-100 truncate">
              MYL AI DESK
            </div>
            <div className="text-[10px] font-mono text-slate-500 truncate">
              mylaidesk.muratyalcin.com.tr
            </div>
          </div>
        </div>
        <button
          onClick={() => setDrawerOpen(false)}
          className="lg:hidden p-1.5 rounded-lg text-slate-400 hover:text-white hover:bg-white/10"
          aria-label="Menüyü kapat"
        >
          ✕
        </button>
      </div>

      <nav className="flex-1 overflow-y-auto p-3 space-y-1">
        {navItems.map((n) => {
          const active = tab === n.id;
          return (
            <button
              key={n.id}
              onClick={() => selectNav(n.id)}
              className={`w-full px-3 py-2.5 rounded-xl text-xs font-medium flex items-center justify-between gap-2 cursor-pointer transition-colors ${
                active
                  ? "bg-sky-500/15 text-sky-300 border border-sky-400/25"
                  : "text-slate-400 hover:text-slate-100 hover:bg-white/[0.04] border border-transparent"
              }`}
            >
              <span className="truncate">{n.label}</span>
              {n.badge !== undefined && n.badge > 0 && (
                <span
                  className={`px-1.5 py-0.5 rounded-md font-mono text-[10px] shrink-0 ${
                    active ? "bg-sky-500/25 text-sky-200" : "bg-white/[0.07] text-slate-300"
                  }`}
                >
                  {n.badge}
                </span>
              )}
            </button>
          );
        })}
      </nav>

      <div className="p-3 border-t border-white/[0.06] space-y-2 shrink-0">
        <div className="flex flex-wrap gap-1.5 text-[10px] font-mono">
          <span
            className={`px-2 py-0.5 rounded-full border ${
              overview?.db_mode === "supabase_postgres"
                ? "bg-emerald-950/70 border-emerald-600/40 text-emerald-300"
                : "bg-amber-950/60 border-amber-600/40 text-amber-300"
            }`}
          >
            {overview?.db_mode === "supabase_postgres" ? "Supabase PG" : "SQLite Yerel"}
          </span>
          <span className="px-2 py-0.5 rounded-full border bg-white/[0.04] border-white/10 text-slate-300">
            {overview?.mail_mode === "local_outbox"
              ? "Mail: Outbox"
              : overview?.mail_mode || "Mail: —"}
          </span>
        </div>
        <button
          onClick={() => {
            setToken(null);
            setAuthed(false);
          }}
          className="w-full py-2 rounded-lg text-xs text-slate-400 hover:text-red-300 hover:bg-red-500/10 cursor-pointer transition-colors"
        >
          Oturumu Kapat
        </button>
      </div>
    </div>
  );

  return (
    <div className="min-h-screen flex bg-[#070b13] overflow-x-hidden">
      {/* Desktop Sidebar */}
      <aside className="hidden lg:flex lg:flex-col lg:w-60 lg:shrink-0 bg-[#090e18] border-r border-white/[0.06] sticky top-0 h-screen">
        {sidebarContent}
      </aside>

      {/* Mobile / Tablet Slide-over Drawer */}
      {drawerOpen && (
        <div className="fixed inset-0 z-40 lg:hidden flex">
          <div
            className="fixed inset-0 bg-black/70"
            onClick={() => setDrawerOpen(false)}
          />
          <aside className="relative z-50 w-64 max-w-[82vw] h-full bg-[#090e18] border-r border-white/[0.08] shadow-2xl">
            {sidebarContent}
          </aside>
        </div>
      )}

      {/* Main Content */}
      <div className="flex-1 flex flex-col min-w-0">
        {/* Clean Responsive Top Bar (NO horizontal scrollbar ever!) */}
        <header className="h-14 px-4 sm:px-6 bg-[#090e18]/95 border-b border-white/[0.06] flex items-center justify-between gap-3 sticky top-0 z-20">
          <div className="flex items-center gap-3 min-w-0">
            <button
              onClick={() => setDrawerOpen(true)}
              className="lg:hidden p-2 rounded-lg text-slate-300 hover:bg-white/[0.08] cursor-pointer"
              aria-label="Menüyü aç"
            >
              <svg viewBox="0 0 24 24" className="w-5 h-5" fill="none" stroke="currentColor" strokeWidth="2">
                <path d="M4 6h16M4 12h16M4 18h16" strokeLinecap="round" />
              </svg>
            </button>
            <h1 className="text-sm sm:text-base font-semibold text-slate-100 truncate">
              {currentLabel}
            </h1>
            <span className="hidden sm:inline-flex items-center gap-1.5 text-[11px] text-emerald-400">
              <span className="w-1.5 h-1.5 rounded-full bg-emerald-400" />
              Canlı (5 sn)
            </span>
          </div>

          <button
            onClick={() => void refreshAll()}
            className="px-3 py-1.5 rounded-lg card text-xs text-slate-300 hover:text-white cursor-pointer shrink-0"
          >
            Yenile
          </button>
        </header>

        <main className="flex-1 w-full max-w-6xl mx-auto px-4 sm:px-6 py-5 sm:py-7 space-y-5 min-w-0">
          {(tab === "devices" || tab === "aliases" || tab === "mails" || tab === "logs") && (
            <div>
              <input
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder="ID, takma ad, e-posta veya açıklama ara..."
                className="w-full sm:max-w-md px-3.5 py-2 rounded-lg bg-[#0c1220] border border-white/[0.08] text-xs text-slate-100 focus:outline-none focus:border-sky-400"
              />
            </div>
          )}

          {/* OVERVIEW */}
          {tab === "overview" && overview && (
            <div className="space-y-5">
              <div className="grid grid-cols-1 sm:grid-cols-2 xl:grid-cols-4 gap-4">
                <div className="card rounded-2xl p-5">
                  <div className="text-xs text-slate-400">Anlık Çevrimiçi Cihaz</div>
                  <div className="text-3xl font-bold font-mono text-emerald-300 mt-2">
                    {overview.online_devices}
                  </div>
                  <div className="text-[11px] text-slate-500 mt-1">
                    Toplam {overview.total_devices} cihaz ({overview.banned_devices} engelli)
                  </div>
                </div>
                <div className="card rounded-2xl p-5">
                  <div className="text-xs text-slate-400">Anlık Aktif Bağlantı</div>
                  <div className="text-3xl font-bold font-mono text-sky-300 mt-2">
                    {overview.active_sessions}
                  </div>
                  <div className="text-[11px] text-slate-500 mt-1">
                    Toplam {overview.total_sessions} oturum · Ort. {fmtDur(overview.avg_session_secs)}
                  </div>
                </div>
                <div className="card rounded-2xl p-5">
                  <div className="text-xs text-slate-400">Kayıtlı @myldesk İsim</div>
                  <div className="text-3xl font-bold font-mono text-violet-300 mt-2">
                    {overview.total_aliases}
                  </div>
                  <div className="text-[11px] text-slate-500 mt-1">
                    E-posta + 64 haneli kod + OTP
                  </div>
                </div>
                <div className="card rounded-2xl p-5">
                  <div className="text-xs text-slate-400">Gönderilen E-posta</div>
                  <div className="text-3xl font-bold font-mono text-amber-300 mt-2">
                    {overview.total_mails}
                  </div>
                  <div className="text-[11px] text-slate-500 mt-1">
                    Kurtarma ve 6 haneli OTP mailleri
                  </div>
                </div>
              </div>

              <div className="grid grid-cols-1 xl:grid-cols-3 gap-4">
                <div className="card rounded-2xl p-5 xl:col-span-2 space-y-4 overflow-x-auto">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <h2 className="text-sm font-semibold text-slate-200">
                      Son 24 Saat Bağlantı Aktivitesi
                    </h2>
                    <span className="text-[11px] font-mono text-slate-500">
                      Saatlik oturum sayısı
                    </span>
                  </div>
                  <svg viewBox="0 0 600 160" className="w-full min-w-[320px] h-40">
                    {overview.hourly_sessions.map((pt, i) => {
                      const barW = 18;
                      const gap = 7;
                      const x = i * (barW + gap) + 4;
                      const h = Math.max(4, Math.round((pt.count / maxHour) * 120));
                      const y = 132 - h;
                      return (
                        <g key={pt.hour_label}>
                          <rect
                            x={x}
                            y={y}
                            width={barW}
                            height={h}
                            rx={4}
                            fill={pt.count > 0 ? "#38bdf8" : "rgba(255,255,255,0.06)"}
                          />
                          {i % 4 === 0 && (
                            <text
                              x={x + barW / 2}
                              y={152}
                              textAnchor="middle"
                              fontSize="9"
                              fill="#64748b"
                            >
                              {pt.hour_label}
                            </text>
                          )}
                        </g>
                      );
                    })}
                  </svg>
                </div>

                <div className="card rounded-2xl p-5 space-y-5">
                  <div>
                    <h3 className="text-xs font-semibold uppercase tracking-wider text-slate-400 mb-2">
                      İşletim Sistemi Dağılımı
                    </h3>
                    {overview.os_breakdown.length === 0 ? (
                      <div className="text-xs text-slate-500">Henüz veri yok</div>
                    ) : (
                      <div className="space-y-2 text-xs">
                        {overview.os_breakdown.map((b) => (
                          <div key={b.label} className="flex justify-between">
                            <span className="text-slate-300 capitalize">{b.label}</span>
                            <span className="font-mono text-sky-300">{b.count}</span>
                          </div>
                        ))}
                      </div>
                    )}
                  </div>
                  <div className="border-t border-white/[0.06] pt-4">
                    <h3 className="text-xs font-semibold uppercase tracking-wider text-slate-400 mb-2">
                      Bağlantı Türleri
                    </h3>
                    {overview.transport_breakdown.length === 0 ? (
                      <div className="text-xs text-slate-500">Henüz oturum yok</div>
                    ) : (
                      <div className="space-y-2 text-xs">
                        {overview.transport_breakdown.map((b) => (
                          <div key={b.label} className="flex justify-between">
                            <span className="text-slate-300 uppercase">{b.label}</span>
                            <span className="font-mono text-emerald-300">{b.count}</span>
                          </div>
                        ))}
                      </div>
                    )}
                  </div>
                </div>
              </div>

              <div className="card rounded-2xl p-5 space-y-3">
                <h2 className="text-sm font-semibold text-slate-200">Son Olaylar</h2>
                {overview.recent_logs.length === 0 ? (
                  <div className="text-xs text-slate-500">Henüz kayıt yok.</div>
                ) : (
                  <div className="divide-y divide-white/[0.05] text-xs">
                    {overview.recent_logs.map((l) => (
                      <div
                        key={l.id}
                        className="py-2.5 flex flex-col sm:flex-row sm:items-center justify-between gap-1.5"
                      >
                        <div className="min-w-0 break-words">
                          <span className="px-2 py-0.5 rounded bg-sky-500/10 text-sky-300 font-mono text-[10px] mr-2">
                            {l.event_type}
                          </span>
                          <span className="text-slate-200 font-mono">{l.target}</span>
                          <span className="text-slate-500 ml-2">{l.details}</span>
                        </div>
                        <span className="text-[11px] font-mono text-slate-500 shrink-0">
                          {fmtDate(l.created_at_ms)}
                        </span>
                      </div>
                    ))}
                  </div>
                )}
              </div>
            </div>
          )}

          {/* SESSIONS */}
          {tab === "sessions" && (
            <div className="card rounded-2xl overflow-hidden">
              <div className="px-5 py-3.5 border-b border-white/[0.06] flex items-center justify-between">
                <h2 className="text-sm font-semibold text-slate-100">Bağlantılar</h2>
                <span className="text-xs font-mono text-slate-400">
                  {sessions.filter((s) => s.status === "active").length} aktif
                </span>
              </div>
              <div className="overflow-x-auto">
                <table className="w-full text-xs text-left min-w-[640px]">
                  <thead className="bg-white/[0.02] text-slate-400">
                    <tr>
                      <th className="px-4 py-2.5">Durum</th>
                      <th className="px-4 py-2.5">Bağlanan</th>
                      <th className="px-4 py-2.5">Hedef</th>
                      <th className="px-4 py-2.5">Tür</th>
                      <th className="px-4 py-2.5">Başlangıç</th>
                      <th className="px-4 py-2.5">Süre</th>
                      <th className="px-4 py-2.5 text-right">İşlem</th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-white/[0.05]">
                    {sessions.length === 0 ? (
                      <tr>
                        <td colSpan={7} className="px-4 py-8 text-center text-slate-500">
                          Henüz kayıtlı bağlantı yok.
                        </td>
                      </tr>
                    ) : (
                      sessions.map((s) => (
                        <tr key={s.session_id} className="hover:bg-white/[0.02]">
                          <td className="px-4 py-2.5">
                            <span
                              className={`px-2 py-0.5 rounded-full text-[10px] font-medium ${
                                s.status === "active"
                                  ? "bg-emerald-500/15 text-emerald-300"
                                  : s.status === "terminated"
                                    ? "bg-red-500/15 text-red-300"
                                    : "bg-white/[0.06] text-slate-400"
                              }`}
                            >
                              {s.status}
                            </span>
                          </td>
                          <td className="px-4 py-2.5 font-mono text-slate-200">
                            {s.caller_alias || fmtId(s.caller_device_id)}
                          </td>
                          <td className="px-4 py-2.5 font-mono text-sky-300">
                            {s.host_alias || fmtId(s.host_device_id)}
                          </td>
                          <td className="px-4 py-2.5 uppercase font-mono text-slate-400">
                            {s.transport}
                          </td>
                          <td className="px-4 py-2.5 text-slate-400">
                            {fmtDate(s.started_at_ms)}
                          </td>
                          <td className="px-4 py-2.5 font-mono text-slate-300">
                            {fmtDur(s.duration_secs)}
                          </td>
                          <td className="px-4 py-2.5 text-right">
                            {s.status === "active" && (
                              <button
                                onClick={async () => {
                                  await adminApi.terminateSession(s.session_id);
                                  await refreshAll();
                                }}
                                className="px-2.5 py-1 rounded bg-red-600/20 hover:bg-red-600 text-red-300 hover:text-white text-[11px] font-semibold cursor-pointer"
                              >
                                Sonlandır
                              </button>
                            )}
                          </td>
                        </tr>
                      ))
                    )}
                  </tbody>
                </table>
              </div>
            </div>
          )}

          {/* DEVICES */}
          {tab === "devices" && (
            <div className="card rounded-2xl overflow-hidden">
              <div className="overflow-x-auto">
                <table className="w-full text-xs text-left min-w-[920px]">
                  <thead className="bg-white/[0.02] text-slate-400">
                    <tr>
                      <th className="px-4 py-2.5">Durum</th>
                      <th className="px-4 py-2.5">16 Haneli ID / Takma Ad</th>
                      <th className="px-4 py-2.5">Bilgisayar</th>
                      <th className="px-4 py-2.5">İç IP</th>
                      <th className="px-4 py-2.5">Dış IP</th>
                      <th className="px-4 py-2.5">Sürüm</th>
                      <th className="px-4 py-2.5">Son Görülme</th>
                      <th className="px-4 py-2.5 text-right">İşlem</th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-white/[0.05]">
                    {filteredDevices.length === 0 ? (
                      <tr>
                        <td colSpan={8} className="px-4 py-8 text-center text-slate-500">
                          Henüz kayıtlı cihaz yok.
                        </td>
                      </tr>
                    ) : (
                      filteredDevices.map((d) => {
                        const unread = d.unread_messages_count ?? 0;
                        return (
                          <tr key={d.device_id} className="hover:bg-white/[0.02]">
                            <td className="px-4 py-2.5">
                              <span className="inline-flex items-center gap-1.5">
                                <span
                                  className={`w-2 h-2 rounded-full ${
                                    d.banned
                                      ? "bg-red-500"
                                      : d.online
                                        ? "bg-emerald-400"
                                        : "bg-slate-600"
                                  }`}
                                />
                                <span
                                  className={
                                    d.banned
                                      ? "text-red-400"
                                      : d.online
                                        ? "text-emerald-300"
                                        : "text-slate-500"
                                  }
                                >
                                  {d.banned ? "Engelli" : d.online ? "Çevrimiçi" : "Çevrimdışı"}
                                </span>
                              </span>
                            </td>
                            <td className="px-4 py-2.5">
                              <div className="font-mono text-slate-200">{fmtId(d.device_id)}</div>
                              {d.alias && (
                                <div className="font-mono text-[11px] text-sky-300">{d.alias}</div>
                              )}
                            </td>
                            <td className="px-4 py-2.5 text-slate-300">{d.hostname}</td>
                            <td className="px-4 py-2.5 font-mono text-slate-300">
                              {d.internal_ip || <span className="text-slate-600">—</span>}
                            </td>
                            <td className="px-4 py-2.5 font-mono text-amber-300/90">
                              {d.external_ip || <span className="text-slate-600">—</span>}
                            </td>
                            <td className="px-4 py-2.5">
                              <span className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full bg-white/[0.05] border border-white/[0.08] font-mono text-[10.5px] text-slate-200">
                                <span>v{d.app_version}</span>
                                <span className="text-slate-500">· {d.os}</span>
                              </span>
                            </td>
                            <td className="px-4 py-2.5 text-slate-400">
                              {fmtDate(d.last_seen_ms)}
                            </td>
                            <td className="px-4 py-2.5 text-right whitespace-nowrap space-x-1.5">
                              <button
                                onClick={() => {
                                  setChatMessages([]);
                                  setChatErr(null);
                                  setChatInput("");
                                  setChatDevice(d);
                                }}
                                className="relative px-2.5 py-1 rounded bg-sky-500/20 hover:bg-sky-500 text-sky-300 hover:text-slate-950 text-[11px] font-semibold cursor-pointer"
                              >
                                Mesaj
                                {unread > 0 && (
                                  <span className="ml-1.5 px-1.5 py-0.2 rounded-full bg-emerald-500 text-slate-950 font-mono text-[10px] font-bold">
                                    {unread}
                                  </span>
                                )}
                              </button>
                              {d.banned ? (
                                <button
                                  onClick={async () => {
                                    await adminApi.unbanDevice(d.device_id);
                                    await refreshAll();
                                  }}
                                  className="px-2.5 py-1 rounded bg-emerald-500/15 hover:bg-emerald-500 text-emerald-300 hover:text-slate-950 text-[11px] font-semibold cursor-pointer"
                                >
                                  Engeli Kaldır
                                </button>
                              ) : (
                                <button
                                  onClick={async () => {
                                    await adminApi.banDevice(d.device_id, "Admin panelinden engellendi");
                                    await refreshAll();
                                  }}
                                  className="px-2.5 py-1 rounded bg-red-600/20 hover:bg-red-600 text-red-300 hover:text-white text-[11px] font-semibold cursor-pointer"
                                >
                                  Engelle
                                </button>
                              )}
                            </td>
                          </tr>
                        );
                      })
                    )}
                  </tbody>
                </table>
              </div>
            </div>
          )}

          {/* ALIASES */}
          {tab === "aliases" && (
            <div className="card rounded-2xl overflow-hidden">
              <div className="overflow-x-auto">
                <table className="w-full text-xs text-left min-w-[740px]">
                  <thead className="bg-white/[0.02] text-slate-400">
                    <tr>
                      <th className="px-4 py-2.5">Takma Ad</th>
                      <th className="px-4 py-2.5">E-posta</th>
                      <th className="px-4 py-2.5">Sahip 16 Haneli ID</th>
                      <th className="px-4 py-2.5">Kurtarılma</th>
                      <th className="px-4 py-2.5">Oluşturulma</th>
                      <th className="px-4 py-2.5 text-right">İşlem</th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-white/[0.05]">
                    {filteredAliases.length === 0 ? (
                      <tr>
                        <td colSpan={6} className="px-4 py-8 text-center text-slate-500">
                          Henüz alınmış @myldesk ismi yok.
                        </td>
                      </tr>
                    ) : (
                      filteredAliases.map((a) => (
                        <tr key={a.alias} className="hover:bg-white/[0.02]">
                          <td className="px-4 py-2.5 font-mono font-semibold text-sky-300">
                            {a.alias}
                          </td>
                          <td className="px-4 py-2.5 text-slate-300">
                            {a.email || <span className="text-slate-600">—</span>}
                          </td>
                          <td className="px-4 py-2.5 font-mono text-slate-200">
                            {fmtId(a.device_id)}
                          </td>
                          <td className="px-4 py-2.5 font-mono text-amber-300">
                            {a.recovery_count} kez
                          </td>
                          <td className="px-4 py-2.5 text-slate-400">
                            {fmtDate(a.created_at_ms)}
                          </td>
                          <td className="px-4 py-2.5 text-right">
                            <button
                              onClick={async () => {
                                await adminApi.deleteAlias(a.alias);
                                await refreshAll();
                              }}
                              className="px-2.5 py-1 rounded bg-red-600/20 hover:bg-red-600 text-red-300 hover:text-white text-[11px] font-semibold cursor-pointer"
                            >
                              Serbest Bırak
                            </button>
                          </td>
                        </tr>
                      ))
                    )}
                  </tbody>
                </table>
              </div>
            </div>
          )}

          {/* MAIL OUTBOX */}
          {tab === "mails" && (
            <div className="space-y-3">
              <div className="rounded-xl px-4 py-3 text-xs text-sky-200 bg-sky-950/40 border border-sky-500/25">
                Yerel test modunda (<code>local_outbox</code>) giden kurtarma ve{" "}
                <strong>6 haneli OTP</strong> e-postaları aşağıda görüntülenir. Canlı ortamda{" "}
                <code>RESEND_API_KEY</code>, <code>BREVO_API_KEY</code> veya{" "}
                <code>SUPABASE_EMAIL_FUNCTION_URL</code> tanımlandığında doğrudan kullanıcının
                gerçek e-posta kutusuna gönderilir.
              </div>
              <div className="card rounded-2xl divide-y divide-white/[0.05] text-xs">
                {filteredMails.length === 0 ? (
                  <div className="p-8 text-center text-slate-500">
                    Henüz gönderilmiş e-posta kaydı yok.
                  </div>
                ) : (
                  filteredMails.map((m) => {
                    const expanded = openMailId === m.id;
                    return (
                      <div key={m.id} className="p-4 space-y-2">
                        <button
                          onClick={() => setOpenMailId(expanded ? null : m.id)}
                          className="w-full text-left flex flex-col sm:flex-row sm:items-center justify-between gap-2 cursor-pointer"
                        >
                          <div className="min-w-0 space-y-1">
                            <div className="flex flex-wrap items-center gap-2">
                              <span
                                className={`px-2 py-0.5 rounded font-mono text-[10px] ${
                                  m.kind === "otp_code"
                                    ? "bg-emerald-500/15 text-emerald-300"
                                    : "bg-sky-500/15 text-sky-300"
                                }`}
                              >
                                {m.kind === "otp_code" ? "6 Haneli OTP" : "Kurtarma Kodu"}
                              </span>
                              <span className="font-mono text-slate-200 break-all">
                                {m.to_email}
                              </span>
                              <span className="px-1.5 py-0.5 rounded bg-white/[0.05] text-[10px] text-slate-400 font-mono">
                                {m.delivery_mode} · {m.status}
                              </span>
                            </div>
                            <div className="text-slate-300 font-medium break-words">
                              {m.subject}
                            </div>
                          </div>
                          <span className="font-mono text-[11px] text-slate-500 shrink-0">
                            {fmtDate(m.created_at_ms)}
                          </span>
                        </button>
                        {expanded && (
                          <pre className="mt-2 p-3.5 rounded-xl bg-[#060a11] border border-white/[0.08] text-[11px] font-mono text-emerald-200/90 whitespace-pre-wrap break-all">
                            {m.body_text}
                          </pre>
                        )}
                      </div>
                    );
                  })
                )}
              </div>
            </div>
          )}

          {/* ADMIN USERS MANAGEMENT */}
          {tab === "users" && (
            <div className="space-y-4 text-xs">
              <div className="flex flex-wrap items-center justify-between gap-3">
                <div>
                  <h2 className="text-sm font-semibold text-slate-100">Admin Kullanıcıları</h2>
                  <p className="text-slate-400">
                    Panel yöneticilerini listeleyin, yeni kullanıcı ekleyin, rol/durum veya şifre güncelleyin.
                  </p>
                </div>
                <button
                  onClick={() => {
                    setShowNewUser((s) => !s);
                    setUserFeedback(null);
                  }}
                  className="px-3.5 py-2 rounded-lg bg-sky-500 hover:bg-sky-400 text-slate-950 font-bold cursor-pointer"
                >
                  {showNewUser ? "Formu Kapat" : "+ Yeni Yönetici Ekle"}
                </button>
              </div>

              {userFeedback && (
                <div
                  className={`rounded-xl px-4 py-2.5 border ${
                    userFeedback.ok
                      ? "bg-emerald-950/50 border-emerald-600/40 text-emerald-300"
                      : "bg-red-950/50 border-red-600/40 text-red-300"
                  }`}
                >
                  {userFeedback.text}
                </div>
              )}

              {showNewUser && (
                <form
                  onSubmit={async (e) => {
                    e.preventDefault();
                    setUserFeedback(null);
                    try {
                      await adminApi.createUser(newUser);
                      setNewUser({
                        username: "",
                        display_name: "",
                        email: "",
                        role: "admin",
                        password: "",
                      });
                      setShowNewUser(false);
                      setUserFeedback({ ok: true, text: "Yeni yönetici hesabı oluşturuldu." });
                      await refreshAll();
                    } catch (err) {
                      setUserFeedback({ ok: false, text: (err as Error).message });
                    }
                  }}
                  className="card rounded-2xl p-5 grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 gap-3"
                >
                  <input
                    value={newUser.username}
                    onChange={(e) => setNewUser({ ...newUser, username: e.target.value })}
                    placeholder="Kullanıcı adı (ör. murat)"
                    required
                    className="px-3 py-2 rounded-lg bg-[#060a11] border border-white/10 text-slate-100 focus:outline-none focus:border-sky-400"
                  />
                  <input
                    value={newUser.display_name}
                    onChange={(e) => setNewUser({ ...newUser, display_name: e.target.value })}
                    placeholder="Ad Soyad"
                    className="px-3 py-2 rounded-lg bg-[#060a11] border border-white/10 text-slate-100 focus:outline-none focus:border-sky-400"
                  />
                  <input
                    type="email"
                    value={newUser.email}
                    onChange={(e) => setNewUser({ ...newUser, email: e.target.value })}
                    placeholder="E-posta (opsiyonel)"
                    className="px-3 py-2 rounded-lg bg-[#060a11] border border-white/10 text-slate-100 focus:outline-none focus:border-sky-400"
                  />
                  <select
                    value={newUser.role}
                    onChange={(e) => setNewUser({ ...newUser, role: e.target.value })}
                    className="px-3 py-2 rounded-lg bg-[#060a11] border border-white/10 text-slate-100 focus:outline-none focus:border-sky-400"
                  >
                    <option value="admin">Yönetici (admin)</option>
                    <option value="superadmin">Süper Yönetici (superadmin)</option>
                    <option value="viewer">İzleyici (viewer)</option>
                  </select>
                  <input
                    type="password"
                    value={newUser.password}
                    onChange={(e) => setNewUser({ ...newUser, password: e.target.value })}
                    placeholder="Şifre (en az 4 karakter)"
                    required
                    minLength={4}
                    className="px-3 py-2 rounded-lg bg-[#060a11] border border-white/10 text-slate-100 focus:outline-none focus:border-sky-400"
                  />
                  <button
                    type="submit"
                    className="px-4 py-2 rounded-lg bg-emerald-600 hover:bg-emerald-500 text-white font-semibold cursor-pointer"
                  >
                    Yöneticiyi Kaydet
                  </button>
                </form>
              )}

              <div className="card rounded-2xl divide-y divide-white/[0.06]">
                {users.length === 0 ? (
                  <div className="p-8 text-center text-slate-500">
                    Kayıtlı admin kullanıcısı bulunamadı.
                  </div>
                ) : (
                  users.map((u) => (
                    <div key={u.id} className="p-4 space-y-3">
                      <div className="flex flex-col lg:flex-row lg:items-center justify-between gap-3">
                        <div className="space-y-1 min-w-0">
                          <div className="flex flex-wrap items-center gap-2">
                            <span className="font-mono font-bold text-slate-100 text-sm">
                              {u.username}
                            </span>
                            <span
                              className={`px-2 py-0.5 rounded-full text-[10px] font-mono ${
                                u.role === "superadmin"
                                  ? "bg-amber-500/15 text-amber-300 border border-amber-400/30"
                                  : u.role === "admin"
                                    ? "bg-sky-500/15 text-sky-300 border border-sky-400/30"
                                    : "bg-white/[0.06] text-slate-300"
                              }`}
                            >
                              {u.role}
                            </span>
                            <span
                              className={`px-2 py-0.5 rounded-full text-[10px] ${
                                u.active
                                  ? "bg-emerald-500/15 text-emerald-300"
                                  : "bg-red-500/15 text-red-300"
                              }`}
                            >
                              {u.active ? "Aktif" : "Pasif"}
                            </span>
                          </div>
                          <div className="text-slate-400 flex flex-wrap gap-x-3 gap-y-0.5">
                            {u.display_name && <span>{u.display_name}</span>}
                            {u.email && <span className="font-mono">{u.email}</span>}
                            <span className="text-slate-500">
                              Son giriş:{" "}
                              {u.last_login_ms ? fmtDate(u.last_login_ms) : "Henüz yok"}
                            </span>
                          </div>
                        </div>

                        <div className="flex flex-wrap items-center gap-2 shrink-0">
                          <select
                            value={u.role}
                            onChange={async (e) => {
                              setUserFeedback(null);
                              try {
                                await adminApi.updateUser(u.id, { role: e.target.value });
                                setUserFeedback({
                                  ok: true,
                                  text: `${u.username} rolü güncellendi.`,
                                });
                                await refreshAll();
                              } catch (err) {
                                setUserFeedback({ ok: false, text: (err as Error).message });
                              }
                            }}
                            className="px-2 py-1.5 rounded-lg bg-[#060a11] border border-white/10 text-slate-200"
                          >
                            <option value="superadmin">superadmin</option>
                            <option value="admin">admin</option>
                            <option value="viewer">viewer</option>
                          </select>
                          <button
                            onClick={() => {
                              setResetPwUserId(resetPwUserId === u.id ? null : u.id);
                              setResetPwValue("");
                            }}
                            className="px-3 py-1.5 rounded-lg bg-sky-500/15 hover:bg-sky-500/25 border border-sky-400/25 text-sky-300 font-medium cursor-pointer"
                          >
                            Şifre Güncelle
                          </button>
                          <button
                            onClick={async () => {
                              setUserFeedback(null);
                              try {
                                await adminApi.updateUser(u.id, { active: !u.active });
                                setUserFeedback({
                                  ok: true,
                                  text: `${u.username} ${u.active ? "pasifleştirildi" : "aktifleştirildi"}.`,
                                });
                                await refreshAll();
                              } catch (err) {
                                setUserFeedback({ ok: false, text: (err as Error).message });
                              }
                            }}
                            className="px-3 py-1.5 rounded-lg bg-white/[0.06] hover:bg-white/[0.12] text-slate-200 font-medium cursor-pointer"
                          >
                            {u.active ? "Pasifleştir" : "Aktifleştir"}
                          </button>
                          <button
                            onClick={async () => {
                              setUserFeedback(null);
                              try {
                                await adminApi.deleteUser(u.id);
                                setUserFeedback({ ok: true, text: `${u.username} silindi.` });
                                await refreshAll();
                              } catch (err) {
                                setUserFeedback({ ok: false, text: (err as Error).message });
                              }
                            }}
                            className="px-3 py-1.5 rounded-lg bg-red-900/50 hover:bg-red-700 text-red-100 font-medium cursor-pointer"
                          >
                            Sil
                          </button>
                        </div>
                      </div>

                      {resetPwUserId === u.id && (
                        <form
                          onSubmit={async (e) => {
                            e.preventDefault();
                            setUserFeedback(null);
                            try {
                              await adminApi.updateUserPassword(u.id, resetPwValue);
                              setResetPwUserId(null);
                              setResetPwValue("");
                              setUserFeedback({
                                ok: true,
                                text: `${u.username} kullanıcısının şifresi güncellendi.`,
                              });
                            } catch (err) {
                              setUserFeedback({ ok: false, text: (err as Error).message });
                            }
                          }}
                          className="flex flex-wrap items-center gap-2 pt-2 border-t border-white/[0.05]"
                        >
                          <input
                            type="password"
                            value={resetPwValue}
                            onChange={(e) => setResetPwValue(e.target.value)}
                            placeholder="Yeni şifre (en az 4 karakter)"
                            required
                            minLength={4}
                            autoFocus
                            className="flex-1 min-w-[200px] px-3 py-1.5 rounded-lg bg-[#060a11] border border-sky-400/50 text-slate-100 focus:outline-none"
                          />
                          <button
                            type="submit"
                            className="px-3.5 py-1.5 rounded-lg bg-emerald-600 hover:bg-emerald-500 text-white font-semibold cursor-pointer"
                          >
                            Kaydet
                          </button>
                          <button
                            type="button"
                            onClick={() => setResetPwUserId(null)}
                            className="px-3 py-1.5 rounded-lg text-slate-400 hover:text-slate-100 cursor-pointer"
                          >
                            İptal
                          </button>
                        </form>
                      )}
                    </div>
                  ))
                )}
              </div>
            </div>
          )}

          {/* AUDIT LOGS */}
          {tab === "logs" && (
            <div className="card rounded-2xl divide-y divide-white/[0.05] text-xs">
              {filteredLogs.length === 0 ? (
                <div className="p-8 text-center text-slate-500">Denetim kaydı bulunamadı.</div>
              ) : (
                filteredLogs.map((l) => (
                  <div
                    key={l.id}
                    className="px-4 sm:px-5 py-3 flex flex-col sm:flex-row sm:items-center justify-between gap-1.5"
                  >
                    <div className="min-w-0 space-y-0.5 break-words">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="px-2 py-0.5 rounded bg-sky-500/10 text-sky-300 font-mono text-[10px]">
                          {l.event_type}
                        </span>
                        <span className="font-mono text-slate-200">{l.target}</span>
                        <span className="text-slate-500">({l.actor})</span>
                      </div>
                      <div className="text-slate-400">{l.details}</div>
                    </div>
                    <span className="font-mono text-[11px] text-slate-500 shrink-0">
                      {fmtDate(l.created_at_ms)}
                    </span>
                  </div>
                ))
              )}
            </div>
          )}

          {/* SUPABASE & DEPLOY GUIDE */}
          {tab === "deploy" && (
            <div className="space-y-5 text-xs">
              <div className="card rounded-2xl p-5 sm:p-6 space-y-3">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <h2 className="text-base font-bold text-slate-100">
                    Supabase Bağlantı Durumu
                  </h2>
                  <span
                    className={`px-2.5 py-1 rounded-full text-[11px] font-mono border ${
                      overview?.db_mode === "supabase_postgres"
                        ? "bg-emerald-950/60 border-emerald-600/40 text-emerald-300"
                        : "bg-amber-950/60 border-amber-600/40 text-amber-300"
                    }`}
                  >
                    {overview?.db_mode === "supabase_postgres"
                      ? "Aktif: Supabase PostgreSQL"
                      : "Aktif: cPanel SQLite (Yedek)"}
                  </span>
                </div>
                <p className="text-slate-400 leading-relaxed">
                  <strong className="text-emerald-300">myl-ai-desk</strong> Supabase projesi (
                  <code>eu-central-1</code> Frankfurt) oluşturuldu ve tüm 10 tablo + RLS + indeksler +
                  varsayılan <code>admin</code> hesabı yüklendi.
                </p>
                <div className="bg-[#060a11] border border-white/[0.08] rounded-xl p-4 font-mono text-[11px] text-slate-300 space-y-1 relative overflow-x-auto">
                  <button
                    onClick={() =>
                      void copy(
                        "env",
                        `MYL_SUPABASE_URL = 'https://ntjgrmuuezjrlbmsmmuw.supabase.co'\nMYL_SUPABASE_SERVICE_ROLE_KEY = 'BURAYA_SERVICE_ROLE_ANAHTARINI_YAPISTIRIN'`,
                      )
                    }
                    className="sm:absolute sm:top-3 sm:right-3 mb-2 sm:mb-0 px-2.5 py-1 rounded bg-sky-500/15 text-sky-300 cursor-pointer"
                  >
                    {copied === "env" ? "Kopyalandı!" : "Kopyala"}
                  </button>
                  <div className="text-emerald-300">
                    MYL_SUPABASE_URL = &apos;https://ntjgrmuuezjrlbmsmmuw.supabase.co&apos;
                  </div>
                  <div className="text-slate-400">
                    MYL_SUPABASE_SERVICE_ROLE_KEY = &apos;Supabase API Keys → service_role&apos;
                  </div>
                </div>
                <p className="text-[11px] text-slate-500 leading-relaxed">
                  Supabase Dashboard → <strong>Project Settings → API Keys</strong> bölümündeki{" "}
                  <code>service_role</code> (gizli) anahtarını cPanel&apos;deki <code>config.php</code>{" "}
                  dosyasında <code>MYL_SUPABASE_SERVICE_ROLE_KEY</code> alanına yapıştırmanız yeterlidir;
                  API otomatik olarak Supabase PostgreSQL&apos;e geçer.
                </p>
              </div>

              <div className="card rounded-2xl p-5 sm:p-6 space-y-3">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <h3 className="text-sm font-semibold text-slate-100">
                    Kurulum Bilgisi
                  </h3>
                  {schema && (
                    <button
                      onClick={() => void copy("sql", schema.sql)}
                      className="px-3 py-1 rounded bg-sky-500/15 text-sky-300 cursor-pointer"
                    >
                      {copied === "sql" ? "Kopyalandı!" : "Bilgiyi Kopyala"}
                    </button>
                  )}
                </div>
                <pre className="bg-[#060a11] border border-white/[0.08] rounded-xl p-4 overflow-x-auto text-[11px] font-mono text-emerald-200/90 max-h-60">
                  {schema?.sql || "Bilgi yükleniyor..."}
                </pre>
              </div>
            </div>
          )}
        </main>
      </div>

      {/* Live Admin <-> Device Messaging Modal */}
      {chatDevice && (
        <div className="fixed inset-0 z-50 bg-black/75 flex items-center justify-center p-4">
          <div className="w-full max-w-lg bg-[#0c1220] border border-sky-500/40 rounded-2xl shadow-2xl flex flex-col max-h-[84vh] overflow-hidden">
            <div className="px-5 py-3.5 border-b border-white/[0.08] flex items-start justify-between gap-3 bg-[#090e18]">
              <div className="min-w-0 space-y-1">
                <div className="flex flex-wrap items-center gap-2">
                  <span
                    className={`w-2 h-2 rounded-full ${
                      chatDevice.online ? "bg-emerald-400" : "bg-slate-500"
                    }`}
                  />
                  <h3 className="text-sm font-semibold text-slate-100 truncate">
                    {chatDevice.alias || chatDevice.hostname}
                  </h3>
                  <span className="font-mono text-[10px] px-1.5 py-0.5 rounded bg-white/[0.06] text-slate-300">
                    v{chatDevice.app_version}
                  </span>
                </div>
                <div className="flex flex-wrap gap-x-3 gap-y-0.5 text-[10.5px] font-mono text-slate-400">
                  <span>{fmtId(chatDevice.device_id)}</span>
                  <span>İç IP: {chatDevice.internal_ip || "—"}</span>
                  <span className="text-amber-300/80">
                    Dış IP: {chatDevice.external_ip || "—"}
                  </span>
                </div>
              </div>
              <button
                type="button"
                onClick={() => {
                  setChatDevice(null);
                  void refreshAll();
                }}
                className="p-1.5 rounded-lg text-slate-400 hover:text-white hover:bg-white/10 cursor-pointer"
                aria-label="Kapat"
              >
                ✕
              </button>
            </div>

            <div className="flex-1 overflow-y-auto p-4 space-y-2.5 min-h-[220px] bg-[#070b13]">
              {chatMessages.length === 0 ? (
                <div className="text-center text-xs text-slate-500 py-10">
                  Henüz mesaj yok. Aşağıdan ilk mesajı gönderebilirsiniz.
                </div>
              ) : (
                chatMessages.map((m) => {
                  const isAdmin = m.sender === "admin";
                  return (
                    <div
                      key={m.id}
                      className={`flex flex-col ${isAdmin ? "items-end" : "items-start"}`}
                    >
                      <div
                        className={`max-w-[85%] rounded-2xl px-3.5 py-2.5 text-xs leading-relaxed break-words border ${
                          isAdmin
                            ? "bg-sky-950/85 border-sky-500/35 text-slate-100 rounded-tr-sm"
                            : "bg-emerald-950/80 border-emerald-500/35 text-emerald-50 rounded-tl-sm"
                        }`}
                      >
                        <div className="flex items-center justify-between gap-3 text-[10px] mb-1 opacity-75">
                          <span className="font-semibold">
                            {isAdmin ? m.sender_name || "Admin" : m.sender_name || chatDevice.hostname}
                          </span>
                          <span className="font-mono">{fmtDate(m.created_at_ms)}</span>
                        </div>
                        <div className="whitespace-pre-wrap">{m.body}</div>
                      </div>
                    </div>
                  );
                })
              )}
            </div>

            <form
              onSubmit={async (e) => {
                e.preventDefault();
                const body = chatInput.trim();
                if (!body || chatSending) return;
                setChatSending(true);
                setChatErr(null);
                try {
                  const sent = await adminApi.sendDeviceMessage(chatDevice.device_id, body);
                  setChatMessages((prev) =>
                    prev.some((x) => x.id === sent.id) ? prev : [...prev, sent],
                  );
                  setChatInput("");
                } catch (err) {
                  setChatErr((err as Error).message);
                } finally {
                  setChatSending(false);
                }
              }}
              className="p-3.5 border-t border-white/[0.08] bg-[#090e18] space-y-2"
            >
              {chatErr && <div className="text-[11px] text-red-400 break-words">{chatErr}</div>}
              <div className="flex items-center gap-2">
                <input
                  value={chatInput}
                  onChange={(e) => setChatInput(e.target.value)}
                  placeholder="Kullanıcıya mesaj yazın..."
                  autoFocus
                  disabled={chatSending}
                  className="flex-1 px-3 py-2 rounded-lg bg-[#060a11] border border-white/10 text-xs text-slate-100 focus:outline-none focus:border-sky-400 disabled:opacity-50"
                />
                <button
                  type="submit"
                  disabled={chatSending || !chatInput.trim()}
                  className="px-4 py-2 rounded-lg bg-sky-500 hover:bg-sky-400 text-slate-950 text-xs font-bold cursor-pointer disabled:opacity-50 shrink-0"
                >
                  {chatSending ? "..." : "Gönder"}
                </button>
              </div>
            </form>
          </div>
        </div>
      )}
    </div>
  );
}
