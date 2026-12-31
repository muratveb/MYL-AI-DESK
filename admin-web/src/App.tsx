import { useCallback, useEffect, useMemo, useState } from "react";
import { adminApi, getToken, setToken } from "./api";
import type {
  AliasRecord,
  AuditLogRecord,
  DeviceRecord,
  OverviewStats,
  SessionRecord,
} from "./types";

type Tab = "overview" | "sessions" | "devices" | "aliases" | "logs" | "deploy";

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
  const m = Math.floor(secs / 60);
  const s = secs % 60;
  return `${m} dk ${s} sn`;
}

export default function App() {
  const [authed, setAuthed] = useState(Boolean(getToken()));
  const [password, setPassword] = useState("");
  const [loginErr, setLoginErr] = useState<string | null>(null);

  const [tab, setTab] = useState<Tab>("overview");
  const [overview, setOverview] = useState<OverviewStats | null>(null);
  const [devices, setDevices] = useState<DeviceRecord[]>([]);
  const [aliases, setAliases] = useState<AliasRecord[]>([]);
  const [sessions, setSessions] = useState<SessionRecord[]>([]);
  const [logs, setLogs] = useState<AuditLogRecord[]>([]);
  const [schema, setSchema] = useState<{ sql: string; subdomain: string } | null>(null);
  const [query, setQuery] = useState("");
  const [copied, setCopied] = useState<string | null>(null);

  const refreshAll = useCallback(async () => {
    try {
      const [ov, dv, al, ss, lg] = await Promise.all([
        adminApi.overview(),
        adminApi.devices(),
        adminApi.aliases(),
        adminApi.sessions(),
        adminApi.logs(),
      ]);
      setOverview(ov);
      setDevices(dv);
      setAliases(al);
      setSessions(ss);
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
          (d.alias && d.alias.toLowerCase().includes(q)),
      ),
    [devices, q],
  );
  const filteredAliases = useMemo(
    () =>
      aliases.filter(
        (a) => !q || a.alias.toLowerCase().includes(q) || a.device_id.includes(q),
      ),
    [aliases, q],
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
              const res = await adminApi.login(password);
              setToken(res.token);
              setAuthed(true);
            } catch (err) {
              setLoginErr((err as Error).message);
            }
          }}
          className="w-full max-w-sm card rounded-2xl p-7 space-y-5 shadow-2xl"
        >
          <div>
            <div className="text-[11px] font-mono uppercase tracking-[0.2em] text-sky-400">
              MYL AI DESK
            </div>
            <h1 className="text-xl font-bold text-slate-100 mt-1">
              Geliştirici Admin Paneli
            </h1>
            <p className="text-xs text-slate-400 mt-1">
              Canlı cihazlar, bağlantılar, takma adlar ve Supabase yönetimi.
            </p>
          </div>
          <div className="space-y-2">
            <label className="text-xs text-slate-300">Yönetici Şifresi</label>
            <input
              type="password"
              value={password}
              onChange={(e) => setPassword(e.target.value)}
              placeholder="Şifrenizi girin..."
              autoFocus
              className="w-full px-3.5 py-2.5 rounded-lg bg-[#060a11] border border-white/10 text-sm text-slate-100 focus:outline-none focus:border-sky-400"
            />
            {loginErr && <div className="text-xs text-red-400">{loginErr}</div>}
          </div>
          <button
            type="submit"
            className="w-full py-2.5 rounded-lg bg-sky-500 hover:bg-sky-400 text-slate-950 text-xs font-bold cursor-pointer"
          >
            Panele Giriş Yap
          </button>
          <div className="text-[11px] text-slate-500 text-center">
            Yerel test şifresi: <code className="text-slate-300">myladmin2026</code>{" "}
            (<code className="text-slate-400">ADMIN_PASSWORD</code> ile değiştirilir)
          </div>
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
    { id: "logs", label: "Denetim Kayıtları" },
    { id: "deploy", label: "Supabase & Yayın" },
  ];

  return (
    <div className="min-h-screen flex flex-col bg-[#070b13]">
      {/* Top header */}
      <header className="h-14 px-6 bg-[#090e18] border-b border-white/[0.06] flex items-center justify-between gap-4 sticky top-0 z-20">
        <div className="flex items-center gap-3 min-w-0">
          <div className="w-8 h-8 rounded-lg bg-sky-500/15 border border-sky-400/25 flex items-center justify-center text-sky-300 font-bold text-xs">
            M
          </div>
          <div>
            <div className="text-xs font-bold tracking-wider text-slate-100">
              MYL AI DESK · ADMIN
            </div>
            <div className="text-[10px] font-mono text-slate-500">
              mylaidesk.muratyalcin.com.tr
            </div>
          </div>
        </div>

        <nav className="flex items-center gap-1 overflow-x-auto">
          {navItems.map((n) => (
            <button
              key={n.id}
              onClick={() => {
                setTab(n.id);
                setQuery("");
              }}
              className={`px-3 py-1.5 rounded-lg text-xs font-medium flex items-center gap-1.5 shrink-0 cursor-pointer ${
                tab === n.id
                  ? "bg-sky-500/15 text-sky-300 border border-sky-400/25"
                  : "text-slate-400 hover:text-slate-100 border border-transparent"
              }`}
            >
              <span>{n.label}</span>
              {n.badge !== undefined && n.badge > 0 && (
                <span className="px-1.5 py-0.2 rounded bg-white/[0.07] font-mono text-[10px]">
                  {n.badge}
                </span>
              )}
            </button>
          ))}
        </nav>

        <div className="flex items-center gap-3 shrink-0">
          <span
            className={`px-2.5 py-1 rounded-full text-[10px] font-mono border ${
              overview?.db_mode === "supabase_postgres"
                ? "bg-emerald-950/70 border-emerald-600/40 text-emerald-300"
                : "bg-amber-950/60 border-amber-600/40 text-amber-300"
            }`}
          >
            {overview?.db_mode === "supabase_postgres" ? "Supabase PG" : "SQLite Yerel"}
          </span>
          <button
            onClick={() => {
              setToken(null);
              setAuthed(false);
            }}
            className="text-xs text-slate-400 hover:text-red-300 cursor-pointer"
          >
            Çıkış
          </button>
        </div>
      </header>

      <main className="flex-1 max-w-6xl w-full mx-auto px-6 py-7 space-y-6">
        {/* Search bar on list tabs */}
        {(tab === "devices" || tab === "aliases" || tab === "logs") && (
          <div className="flex items-center justify-between gap-3">
            <input
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder="ID, takma ad veya açıklama ara..."
              className="w-full max-w-md px-3.5 py-2 rounded-lg bg-[#0c1220] border border-white/[0.08] text-xs text-slate-100 focus:outline-none focus:border-sky-400"
            />
            <button
              onClick={() => void refreshAll()}
              className="px-3.5 py-2 rounded-lg card text-xs text-slate-300 hover:text-white cursor-pointer"
            >
              Yenile
            </button>
          </div>
        )}

        {/* OVERVIEW */}
        {tab === "overview" && overview && (
          <div className="space-y-6">
            <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-4 gap-4">
              <div className="card rounded-2xl p-5">
                <div className="text-xs text-slate-400">Anlık Çevrimiçi Cihaz</div>
                <div className="text-3xl font-bold font-mono text-emerald-300 mt-2">
                  {overview.online_devices}
                </div>
                <div className="text-[11px] text-slate-500 mt-1">
                  Toplam {overview.total_devices} kayıtlı cihaz ({overview.banned_devices} engelli)
                </div>
              </div>
              <div className="card rounded-2xl p-5">
                <div className="text-xs text-slate-400">Anlık Aktif Bağlantı</div>
                <div className="text-3xl font-bold font-mono text-sky-300 mt-2">
                  {overview.active_sessions}
                </div>
                <div className="text-[11px] text-slate-500 mt-1">
                  5 sn'de bir otomatik güncellenir
                </div>
              </div>
              <div className="card rounded-2xl p-5">
                <div className="text-xs text-slate-400">Kayıtlı @myldesk İsim</div>
                <div className="text-3xl font-bold font-mono text-violet-300 mt-2">
                  {overview.total_aliases}
                </div>
                <div className="text-[11px] text-slate-500 mt-1">
                  64 haneli Argon2id kurtarma korumalı
                </div>
              </div>
              <div className="card rounded-2xl p-5">
                <div className="text-xs text-slate-400">Toplam Oturum</div>
                <div className="text-3xl font-bold font-mono text-slate-100 mt-2">
                  {overview.total_sessions}
                </div>
                <div className="text-[11px] text-slate-500 mt-1">
                  Ort. süre: {fmtDur(overview.avg_session_secs)}
                </div>
              </div>
            </div>

            {/* 24h SVG Activity Chart */}
            <div className="grid grid-cols-1 lg:grid-cols-3 gap-4">
              <div className="card rounded-2xl p-5 lg:col-span-2 space-y-4">
                <div className="flex items-center justify-between">
                  <h2 className="text-sm font-semibold text-slate-200">
                    Son 24 Saat Bağlantı Aktivitesi
                  </h2>
                  <span className="text-[11px] font-mono text-slate-500">
                    Saatlik oturum sayısı
                  </span>
                </div>
                <svg viewBox="0 0 600 160" className="w-full h-40">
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

            {/* Recent Audit Logs */}
            <div className="card rounded-2xl p-5 space-y-3">
              <h2 className="text-sm font-semibold text-slate-200">Son Olaylar</h2>
              {overview.recent_logs.length === 0 ? (
                <div className="text-xs text-slate-500">Henüz kayıt yok.</div>
              ) : (
                <div className="divide-y divide-white/[0.05] text-xs">
                  {overview.recent_logs.map((l) => (
                    <div key={l.id} className="py-2.5 flex items-center justify-between gap-4">
                      <div className="min-w-0">
                        <span className="px-2 py-0.5 rounded bg-sky-500/10 text-sky-300 font-mono text-[10px] mr-2">
                          {l.event_type}
                        </span>
                        <span className="text-slate-200">{l.target}</span>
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
              <h2 className="text-sm font-semibold text-slate-100">
                Anlık ve Geçmiş Bağlantılar
              </h2>
              <span className="text-xs font-mono text-slate-400">
                {sessions.filter((s) => s.status === "active").length} aktif
              </span>
            </div>
            <div className="overflow-x-auto">
              <table className="w-full text-xs text-left">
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
              <table className="w-full text-xs text-left">
                <thead className="bg-white/[0.02] text-slate-400">
                  <tr>
                    <th className="px-4 py-2.5">Durum</th>
                    <th className="px-4 py-2.5">16 Haneli ID</th>
                    <th className="px-4 py-2.5">Takma Ad</th>
                    <th className="px-4 py-2.5">Bilgisayar</th>
                    <th className="px-4 py-2.5">OS / Sürüm</th>
                    <th className="px-4 py-2.5">Son Görülme</th>
                    <th className="px-4 py-2.5 text-right">İşlem</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-white/[0.05]">
                  {filteredDevices.length === 0 ? (
                    <tr>
                      <td colSpan={7} className="px-4 py-8 text-center text-slate-500">
                        Henüz kayıtlı cihaz yok.
                      </td>
                    </tr>
                  ) : (
                    filteredDevices.map((d) => (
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
                            <span className={d.banned ? "text-red-400" : d.online ? "text-emerald-300" : "text-slate-500"}>
                              {d.banned ? "Engelli" : d.online ? "Çevrimiçi" : "Çevrimdışı"}
                            </span>
                          </span>
                        </td>
                        <td className="px-4 py-2.5 font-mono text-slate-200">
                          {fmtId(d.device_id)}
                        </td>
                        <td className="px-4 py-2.5 font-mono text-sky-300">
                          {d.alias || "—"}
                        </td>
                        <td className="px-4 py-2.5 text-slate-300">{d.hostname}</td>
                        <td className="px-4 py-2.5 text-slate-400">
                          {d.os} · v{d.app_version}
                        </td>
                        <td className="px-4 py-2.5 text-slate-400">
                          {fmtDate(d.last_seen_ms)}
                        </td>
                        <td className="px-4 py-2.5 text-right">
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
                    ))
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
              <table className="w-full text-xs text-left">
                <thead className="bg-white/[0.02] text-slate-400">
                  <tr>
                    <th className="px-4 py-2.5">Takma Ad</th>
                    <th className="px-4 py-2.5">Sahip 16 Haneli ID</th>
                    <th className="px-4 py-2.5">Kurtarılma</th>
                    <th className="px-4 py-2.5">Oluşturulma</th>
                    <th className="px-4 py-2.5">Güncellenme</th>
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
                        <td className="px-4 py-2.5 font-mono text-slate-200">
                          {fmtId(a.device_id)}
                        </td>
                        <td className="px-4 py-2.5 font-mono text-amber-300">
                          {a.recovery_count} kez
                        </td>
                        <td className="px-4 py-2.5 text-slate-400">
                          {fmtDate(a.created_at_ms)}
                        </td>
                        <td className="px-4 py-2.5 text-slate-400">
                          {fmtDate(a.updated_at_ms)}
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

        {/* AUDIT LOGS */}
        {tab === "logs" && (
          <div className="card rounded-2xl divide-y divide-white/[0.05] text-xs">
            {filteredLogs.length === 0 ? (
              <div className="p-8 text-center text-slate-500">Denetim kaydı bulunamadı.</div>
            ) : (
              filteredLogs.map((l) => (
                <div key={l.id} className="px-5 py-3 flex items-center justify-between gap-4">
                  <div className="min-w-0 space-y-0.5">
                    <div className="flex items-center gap-2">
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
            <div className="card rounded-2xl p-6 space-y-3">
              <h2 className="text-base font-bold text-slate-100">
                Supabase + mylaidesk.muratyalcin.com.tr Yayın Rehberi
              </h2>
              <p className="text-slate-400 leading-relaxed">
                Sunucu şu anda yerel SQLite ile sıfır kurulum çalışıyor. Canlıya geçerken ücretsiz{" "}
                <strong className="text-emerald-300">Supabase</strong> projesi açıp aşağıdaki SQL
                şemasını çalıştırmanız ve <code>.env</code> değişkenlerini tanımlamanız yeterlidir —
                tek satır kod değiştirmenize gerek yoktur.
              </p>
              <div className="bg-[#060a11] border border-white/[0.08] rounded-xl p-4 font-mono text-[11px] text-slate-300 space-y-1 relative">
                <button
                  onClick={() =>
                    void copy(
                      "env",
                      `BIND_HOST=0.0.0.0\nPORT=8787\nADMIN_PASSWORD=GucluYoneticiSifresi!\nSUPABASE_URL=https://PROJE_ID.supabase.co\nSUPABASE_SERVICE_ROLE_KEY=eyJhbGci...`,
                    )
                  }
                  className="absolute top-3 right-3 px-2.5 py-1 rounded bg-sky-500/15 text-sky-300 cursor-pointer"
                >
                  {copied === "env" ? "Kopyalandı!" : "Kopyala"}
                </button>
                <div>BIND_HOST=0.0.0.0</div>
                <div>PORT=8787</div>
                <div>ADMIN_PASSWORD=GucluYoneticiSifresi!</div>
                <div>SUPABASE_URL=https://PROJE_ID.supabase.co</div>
                <div>SUPABASE_SERVICE_ROLE_KEY=eyJhbGci...</div>
              </div>
            </div>

            <div className="card rounded-2xl p-6 space-y-3">
              <div className="flex items-center justify-between">
                <h3 className="text-sm font-semibold text-slate-100">
                  Supabase SQL Şeması (001_init.sql)
                </h3>
                {schema && (
                  <button
                    onClick={() => void copy("sql", schema.sql)}
                    className="px-3 py-1 rounded bg-sky-500/15 text-sky-300 cursor-pointer"
                  >
                    {copied === "sql" ? "Kopyalandı!" : "SQL Kopyala"}
                  </button>
                )}
              </div>
              <pre className="bg-[#060a11] border border-white/[0.08] rounded-xl p-4 overflow-x-auto text-[11px] font-mono text-emerald-200/90 max-h-80">
                {schema?.sql || "Şema yükleniyor..."}
              </pre>
            </div>
          </div>
        )}
      </main>
    </div>
  );
}
