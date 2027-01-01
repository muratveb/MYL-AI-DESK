import React, { useMemo, useState } from "react";
import type {
  AppSettings,
  DeviceOnlineStatus,
  IdentityView,
  InstallStatus,
  NetworkPeerView,
  NetworkStatus,
  RecentSession,
  SavedDevice,
} from "../types";
import { dict } from "../i18n";
import { InstallRail } from "./InstallRail";
import {
  IconArrowRight,
  IconClock,
  IconCopy,
  IconEdit,
  IconKey,
  IconMonitor,
  IconPlus,
  IconRefresh,
  IconSearch,
  IconShield,
  IconStar,
  IconTrash,
  IconWifi,
} from "./Icons";

type HubSection = "all" | "recent" | "favorites" | "network";

interface Props {
  identity: IdentityView;
  network: NetworkStatus;
  installStatus: InstallStatus;
  settings: AppSettings;
  devices: SavedDevice[];
  recent: RecentSession[];
  networkPeers: NetworkPeerView[];
  peerStatuses: Record<string, DeviceOnlineStatus>;
  quickInputRef: React.RefObject<HTMLInputElement | null>;
  onConnect: (target: string, label: string, tone?: string, password?: string | null) => void;
  onEditAlias: () => void;
  onOpenSettings: () => void;
  onOpenDiagnostics: () => void;
  onOpenInstall: () => void;
  onLaunchInstalled: () => void;
  onAddDevice: () => void;
  onEditDevice: (d: SavedDevice) => void;
  onDeleteDevice: (id: string) => void;
  onToggleFavorite: (target: string, name: string, deviceId?: string | null) => void;
  onRefreshNetwork: () => void;
}

function normKey(s: string) {
  return s.replace(/[\s_-]/g, "").toLowerCase();
}

function formatId(raw: string) {
  const clean = raw.replace(/\s+/g, "");
  return clean.length === 16
    ? `${clean.slice(0, 4)} ${clean.slice(4, 8)} ${clean.slice(8, 12)} ${clean.slice(12, 16)}`
    : raw;
}

function timeAgo(ms: number) {
  const diff = Math.max(0, Math.floor((Date.now() - ms) / 1000));
  if (diff < 60) return "az önce";
  if (diff < 3600) return `${Math.floor(diff / 60)} dk önce`;
  if (diff < 86400) return `${Math.floor(diff / 3600)} sa önce`;
  return `${Math.floor(diff / 86400)} g önce`;
}

function fmtLastConnected(ms: number) {
  const d = new Date(ms);
  const now = new Date();
  const hhmm = d.toLocaleTimeString("tr-TR", { hour: "2-digit", minute: "2-digit" });
  const sameDay =
    d.getFullYear() === now.getFullYear() &&
    d.getMonth() === now.getMonth() &&
    d.getDate() === now.getDate();
  if (sameDay) {
    return `${hhmm} · ${timeAgo(ms)}`;
  }
  const ddmm = d.toLocaleDateString("tr-TR", { day: "2-digit", month: "2-digit" });
  return `${ddmm} ${hhmm}`;
}

export const HubView: React.FC<Props> = ({
  identity,
  network,
  installStatus,
  settings,
  devices,
  recent,
  networkPeers,
  peerStatuses,
  quickInputRef,
  onConnect,
  onEditAlias,
  onOpenSettings,
  onOpenDiagnostics,
  onOpenInstall,
  onLaunchInstalled,
  onAddDevice,
  onEditDevice,
  onDeleteDevice,
  onToggleFavorite,
  onRefreshNetwork,
}) => {
  const t = dict(settings.language);
  const [target, setTarget] = useState("");
  const [quickPassword, setQuickPassword] = useState("");
  const [showQuickPw, setShowQuickPw] = useState(false);
  const [section, setSection] = useState<HubSection>("all");
  const [listFilter, setListFilter] = useState("");
  const [copiedField, setCopiedField] = useState<string | null>(null);

  const copyText = async (key: string, text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopiedField(key);
      setTimeout(() => setCopiedField(null), 1400);
    } catch {
      // ignore
    }
  };

  const handleSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    const trimmed = target.trim();
    if (!trimmed) return;
    onConnect(trimmed, trimmed, "#38bdf8", quickPassword.trim() ? quickPassword : null);
    setTarget("");
    setQuickPassword("");
  };

  const favorites = useMemo(
    () => devices.filter((d) => d.favorite),
    [devices],
  );

  const isFavorite = (rawTarget: string, deviceId?: string | null) => {
    const nt = normKey(rawTarget);
    const nid = deviceId ? normKey(deviceId) : null;
    return devices.some((d) => {
      if (!d.favorite) return false;
      const dt = normKey(d.target);
      return dt === nt || (nid !== null && dt === nid);
    });
  };

  const getPeerOnlineState = (rawTarget: string, deviceId?: string | null): boolean | null => {
    const nt = normKey(rawTarget);
    const nid = deviceId ? normKey(deviceId) : null;
    if (
      networkPeers.some(
        (p) =>
          p.online &&
          (p.device_id === nt ||
            (nid !== null && p.device_id === nid) ||
            (p.alias && normKey(p.alias) === nt) ||
            p.endpoint_id.toLowerCase() === nt),
      )
    ) {
      return true;
    }
    const entries = Object.entries(peerStatuses);
    if (entries.length === 0) return null;
    for (const [key, st] of entries) {
      const nk = normKey(key);
      const sd = st.device_id ? normKey(st.device_id) : null;
      const sa = st.alias ? normKey(st.alias) : null;
      if (
        nk === nt ||
        (nid !== null && nk === nid) ||
        (sd !== null && (sd === nt || (nid !== null && sd === nid))) ||
        (sa !== null && sa === nt)
      ) {
        return st.online;
      }
    }
    return false;
  };

  const q = listFilter.trim().toLowerCase();
  const match = (fields: Array<string | null | undefined>) =>
    !q || fields.some((f) => f && f.toLowerCase().includes(q));

  const filteredRecent = useMemo(
    () => recent.filter((r) => match([r.display_name, r.target, r.alias, r.device_id])),
    [recent, q],
  );
  const filteredFavorites = useMemo(
    () => favorites.filter((d) => match([d.name, d.target, ...d.tags])),
    [favorites, q],
  );
  const filteredNetwork = useMemo(
    () => networkPeers.filter((p) => match([p.hostname, p.alias, p.device_id])),
    [networkPeers, q],
  );
  const onlineCount = useMemo(
    () => networkPeers.filter((p) => p.online).length,
    [networkPeers],
  );

  const showRecent = section === "all" || section === "recent";
  const showFavorites = section === "all" || section === "favorites";
  const showNetwork = section === "all" || section === "network";

  const tabs: Array<{
    id: HubSection;
    label: string;
    count: number;
    dot?: boolean;
  }> = [
    { id: "all", label: t.tabAll, count: recent.length + favorites.length + networkPeers.length },
    { id: "favorites", label: t.tabFavorites, count: favorites.length },
    { id: "recent", label: t.tabRecent, count: recent.length },
    { id: "network", label: t.tabNetwork, count: networkPeers.length, dot: onlineCount > 0 },
  ];

  const isGreenOnline = Boolean(
    network.server_connected || (network.dht_published && network.online),
  );
  const networkLabel = isGreenOnline
    ? network.server_connected && network.relay_url
      ? "P2P + HTTPS 443 Hazır ✓"
      : network.server_connected
        ? "HTTPS 443 Relay Hazır ✓"
        : "P2P/DHT Yayınlandı ✓"
    : network.status_text;
  const accessBadgeText = !settings.require_consent
    ? "Otomatik Kabul"
    : settings.allow_unattended
      ? "Şifreli Erişim"
      : t.unattendedOff;

  return (
    <div className="flex-1 flex min-h-0 overflow-hidden">
      <InstallRail
        installStatus={installStatus}
        network={network}
        settings={settings}
        onOpenInstall={onOpenInstall}
        onLaunchInstalled={onLaunchInstalled}
        onOpenDiagnostics={onOpenDiagnostics}
        onOpenSettings={onOpenSettings}
      />
      <div className="hub-canvas flex-1 overflow-y-auto px-5 sm:px-7 py-6">
      <div className="max-w-[1120px] mx-auto space-y-6">
        {/* Monolithic Hero Band: This Device + Quick Connect (always shows all 16 digits) */}
        <section
          className="rounded-2xl p-5 sm:p-6 grid grid-cols-1 xl:grid-cols-12 gap-5 items-center"
          style={{
            background: "var(--surface-card)",
            border: "1px solid var(--hairline)",
          }}
        >
          {/* Left: This Device ID & Alias */}
          <div className="xl:col-span-6 flex flex-col gap-3 min-w-0 xl:pr-5 xl:border-r xl:border-white/[0.06]">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex items-center gap-2 text-[11px] font-semibold uppercase tracking-wider text-slate-400 min-w-0">
                <span
                  className="w-2 h-2 rounded-full lamp shrink-0"
                  data-level={
                    isGreenOnline
                      ? "online"
                      : network.online
                        ? "service"
                        : "down"
                  }
                />
                <span className="shrink-0">{t.thisDevice}</span>
                <span
                  className={`font-normal normal-case tracking-normal truncate ${
                    isGreenOnline
                      ? "text-emerald-400"
                      : network.last_error
                        ? "text-amber-300"
                        : "text-slate-500"
                  }`}
                >
                  · {networkLabel}
                </span>
              </div>
              <div className="flex items-center gap-1.5 shrink-0">
                <button
                  onClick={onOpenDiagnostics}
                  title="Canlı ağ, güvenlik duvarı ve proxy tanılama"
                  className={`px-2 py-0.5 rounded-full text-[10px] font-medium flex items-center gap-1 cursor-pointer border transition-colors ${
                    network.last_error
                      ? "bg-amber-500/15 border-amber-400/40 text-amber-200 hover:bg-amber-500/25"
                      : "bg-white/[0.03] border-white/[0.08] text-slate-400 hover:text-sky-300"
                  }`}
                >
                  <IconWifi className="w-3 h-3" />
                  Tanıla
                </button>
                <button
                  onClick={onOpenSettings}
                  className={`px-2 py-0.5 rounded-full text-[10px] font-medium flex items-center gap-1 cursor-pointer border transition-colors ${
                    !settings.require_consent || settings.allow_unattended
                      ? "bg-emerald-950/60 border-emerald-700/50 text-emerald-300"
                      : "bg-white/[0.03] border-white/[0.08] text-slate-400 hover:text-slate-200"
                  }`}
                >
                  <IconShield className="w-3 h-3" />
                  {accessBadgeText}
                </button>
              </div>
            </div>
            {network.last_error && !network.dht_published && (
              <div className="rounded-lg px-2.5 py-1.5 bg-amber-950/55 border border-amber-600/40 flex items-center justify-between gap-2 text-[10.5px] text-amber-200">
                <span className="truncate" title={network.last_error}>
                  ⚠ {network.last_error}
                </span>
                <button
                  onClick={onOpenDiagnostics}
                  className="underline font-semibold text-amber-300 hover:text-amber-100 shrink-0 cursor-pointer"
                >
                  Detay
                </button>
              </div>
            )}

            <div className="flex flex-wrap items-center gap-2">
              <div className="font-mono text-[clamp(1.05rem,1.65vw,1.5rem)] font-bold tracking-[0.04em] text-slate-100 selectable whitespace-nowrap">
                {identity.device_id_formatted}
              </div>
              <button
                onClick={() => copyText("id", identity.device_id_formatted)}
                className="p-1.5 rounded-lg hover:bg-white/[0.07] text-slate-400 hover:text-sky-300 cursor-pointer shrink-0 transition-colors"
                title={t.copy}
              >
                <IconCopy className="w-4 h-4" />
              </button>
              {copiedField === "id" && (
                <span className="text-[11px] text-emerald-400 shrink-0">{t.copied}</span>
              )}
            </div>

            <div className="flex flex-wrap items-center gap-2 text-xs">
              {identity.alias ? (
                <div className="inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg bg-sky-500/10 border border-sky-400/20 text-sky-300">
                  <span className="font-mono font-medium selectable">{identity.alias}</span>
                  <button
                    onClick={onEditAlias}
                    className="p-0.5 rounded hover:bg-sky-400/15 text-sky-300/70 hover:text-sky-200 cursor-pointer"
                    title="Düzenle"
                  >
                    <IconEdit className="w-3 h-3" />
                  </button>
                  <button
                    onClick={() => copyText("alias", identity.alias!)}
                    className="p-0.5 rounded hover:bg-sky-400/15 text-sky-300/70 hover:text-sky-200 cursor-pointer"
                    title={t.copy}
                  >
                    <IconCopy className="w-3 h-3" />
                  </button>
                </div>
              ) : (
                <button
                  onClick={onEditAlias}
                  className="px-2.5 py-1 rounded-lg bg-sky-500/10 hover:bg-sky-500/20 border border-sky-400/25 text-sky-300 font-medium cursor-pointer transition-colors"
                >
                  + {t.setAlias}
                </button>
              )}
              <span className="inline-flex items-center gap-1.5 px-2 py-1 rounded-lg bg-white/[0.03] border border-white/[0.07] font-mono text-[11px] text-emerald-300">
                <span className="text-slate-500">İz:</span>
                {identity.fingerprint}
              </span>
              {copiedField === "alias" && (
                <span className="text-[11px] text-emerald-400">{t.copied}</span>
              )}
            </div>
          </div>

          {/* Right: Unified Remote Connect Bar */}
          <form onSubmit={handleSubmit} className="xl:col-span-6 flex flex-col gap-2.5 min-w-0">
            <div className="flex items-center justify-between text-[11px] font-semibold uppercase tracking-wider text-slate-400">
              <span>Uzak Bilgisayara Bağlan</span>
              <span className="font-mono font-normal normal-case tracking-normal text-slate-500">
                Ctrl+K
              </span>
            </div>
            <div
              className="flex items-center rounded-xl p-1.5 transition-colors focus-within:border-sky-400/70"
              style={{
                background: "var(--surface-input)",
                border: "1px solid var(--hairline-strong)",
              }}
            >
              <IconSearch className="w-4 h-4 text-slate-400 ml-2.5 shrink-0" />
              <input
                ref={quickInputRef}
                value={target}
                onChange={(e) => setTarget(e.target.value)}
                placeholder={t.quickConnectPlaceholder}
                className="flex-1 min-w-0 px-3 py-2 bg-transparent text-sm text-slate-100 focus:outline-none font-mono placeholder:font-sans"
              />
              <button
                type="button"
                onClick={() => setShowQuickPw((s) => !s)}
                title="Gözetimsiz şifre ile bağlan"
                className={`p-2 rounded-lg cursor-pointer transition-colors shrink-0 mr-1 ${
                  showQuickPw || quickPassword
                    ? "bg-sky-500/15 text-sky-300"
                    : "text-slate-400 hover:text-slate-200 hover:bg-white/[0.06]"
                }`}
              >
                <IconKey className="w-4 h-4" />
              </button>
              <button
                type="submit"
                className="px-5 py-2.5 rounded-lg bg-sky-500 hover:bg-sky-400 text-slate-950 text-xs font-bold flex items-center gap-1.5 cursor-pointer shrink-0 transition-colors"
              >
                <span>{t.connect}</span>
                <IconArrowRight className="w-3.5 h-3.5" />
              </button>
            </div>
            {showQuickPw && (
              <input
                type="password"
                value={quickPassword}
                onChange={(e) => setQuickPassword(e.target.value)}
                placeholder="Gözetimsiz erişim şifresi (opsiyonel — boşsa karşıdan onay istenir)"
                className="w-full px-3 py-2 rounded-lg text-xs text-slate-100 focus:outline-none focus:border-sky-400/70"
                style={{
                  background: "var(--surface-input)",
                  border: "1px solid var(--hairline)",
                }}
              />
            )}
            <div className="flex items-center justify-between text-[11px] text-slate-500 px-0.5">
              <span>
                Örnek: <span className="text-sky-400 font-mono">murat@myldesk</span> veya{" "}
                <span className="text-slate-300 font-mono">4829 1037 5920 8412</span>
              </span>
              <span className="hidden sm:inline text-emerald-400/80">
                E2EE · Ücretsiz P2P/DHT
              </span>
            </div>
          </form>
        </section>

        {/* Center Hub Navigation Bar (Segmented Pills + Filter) */}
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div
            className="inline-flex items-center p-1 rounded-xl gap-0.5 overflow-x-auto no-scrollbar max-w-full"
            style={{
              background: "var(--surface-card)",
              border: "1px solid var(--hairline)",
            }}
          >
            {tabs.map((item) => {
              const active = section === item.id;
              return (
                <button
                  key={item.id}
                  onClick={() => setSection(item.id)}
                  className={`px-3 py-1.5 rounded-lg text-xs font-medium flex items-center gap-2 shrink-0 cursor-pointer transition-colors ${
                    active
                      ? "bg-sky-500/15 text-sky-300 border border-sky-400/25"
                      : "text-slate-400 hover:text-slate-200 border border-transparent"
                  }`}
                >
                  {item.dot && (
                    <span className="w-1.5 h-1.5 rounded-full bg-emerald-400 shrink-0" />
                  )}
                  <span>{item.label}</span>
                  <span
                    className={`px-1.5 py-0.2 rounded-md text-[10px] font-mono ${
                      active ? "bg-sky-500/20 text-sky-200" : "bg-white/[0.05] text-slate-500"
                    }`}
                  >
                    {item.count}
                  </span>
                </button>
              );
            })}
          </div>

          <div className="flex items-center gap-2">
            <div className="relative">
              <IconSearch className="w-3.5 h-3.5 text-slate-500 absolute left-2.5 top-1/2 -translate-y-1/2" />
              <input
                value={listFilter}
                onChange={(e) => setListFilter(e.target.value)}
                placeholder={t.filterPlaceholder}
                className="w-44 sm:w-52 pl-8 pr-2.5 py-1.5 rounded-lg text-xs text-slate-100 focus:outline-none focus:border-sky-400/60"
                style={{
                  background: "var(--surface-card)",
                  border: "1px solid var(--hairline)",
                }}
              />
            </div>
            <button
              onClick={onRefreshNetwork}
              title="Ağı yenile"
              className="p-2 rounded-lg text-slate-400 hover:text-slate-100 cursor-pointer transition-colors"
              style={{
                background: "var(--surface-card)",
                border: "1px solid var(--hairline)",
              }}
            >
              <IconRefresh className="w-3.5 h-3.5" />
            </button>
            <button
              onClick={onAddDevice}
              className="px-3 py-1.5 rounded-lg text-xs font-medium text-slate-200 hover:text-white flex items-center gap-1.5 cursor-pointer transition-colors"
              style={{
                background: "var(--surface-card)",
                border: "1px solid var(--hairline)",
              }}
            >
              <IconPlus className="w-3.5 h-3.5 text-sky-400" />
              <span className="hidden sm:inline">{t.newDevice}</span>
            </button>
          </div>
        </div>

        {/* Section 1: Favorites */}
        {showFavorites && (
          <section className="space-y-3">
            <div className="flex items-center gap-2 text-xs font-semibold text-slate-300">
              <IconStar className="w-3.5 h-3.5 text-amber-400" filled />
              <span>{t.tabFavorites}</span>
              <span className="text-[11px] font-mono text-slate-500">{filteredFavorites.length}</span>
            </div>
            {filteredFavorites.length === 0 ? (
              <div
                className="rounded-xl px-5 py-6 text-xs text-slate-500 text-center"
                style={{
                  background: "rgba(255,255,255,0.015)",
                  border: "1px dashed var(--hairline-strong)",
                }}
              >
                {t.noFavorites}
              </div>
            ) : (
              <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 gap-3.5">
                {filteredFavorites.map((dev) => {
                  const onlineState = getPeerOnlineState(dev.target);
                  return (
                    <div
                      key={dev.id}
                      className="hub-card rounded-xl p-4 flex flex-col gap-3 group"
                    >
                      <div className="flex items-start justify-between gap-2">
                        <div className="flex items-center gap-2.5 min-w-0">
                          <div className="w-9 h-9 rounded-lg bg-amber-500/10 border border-amber-400/20 flex items-center justify-center text-amber-300 shrink-0">
                            <IconMonitor className="w-4 h-4" />
                          </div>
                          <div className="min-w-0">
                            <div className="text-sm font-semibold text-slate-100 truncate">
                              {dev.name}
                            </div>
                            <div className="text-[11px] font-mono text-slate-400 truncate">
                              {formatId(dev.target)}
                            </div>
                          </div>
                        </div>
                        <button
                          onClick={() => onToggleFavorite(dev.target, dev.name)}
                          className="p-1 rounded-md text-amber-400 hover:bg-white/[0.06] cursor-pointer shrink-0"
                          title="Favorilerden çıkar"
                        >
                          <IconStar className="w-4 h-4" filled />
                        </button>
                      </div>

                      <div className="flex items-center justify-between pt-2 border-t border-white/[0.05]">
                        <div className="flex items-center gap-2 text-[11px]">
                          <span
                            className={`w-2 h-2 rounded-full shrink-0 ${
                              onlineState === true
                                ? "bg-emerald-400 shadow-[0_0_8px_rgba(52,211,153,0.8)]"
                                : onlineState === false
                                  ? "bg-red-500 shadow-[0_0_6px_rgba(239,68,68,0.65)]"
                                  : "bg-slate-600"
                            }`}
                          />
                          <span
                            className={
                              onlineState === true
                                ? "text-emerald-300"
                                : onlineState === false
                                  ? "text-red-400/90"
                                  : "text-slate-500"
                            }
                          >
                            {onlineState === true
                              ? "Çevrimiçi"
                              : onlineState === false
                                ? "Çevrimdışı"
                                : "Kayıtlı"}
                          </span>
                          {dev.saved_password && (
                            <span className="text-sky-400" title="Kayıtlı şifre var">
                              <IconKey className="w-3.5 h-3.5" />
                            </span>
                          )}
                        </div>
                        <div className="flex items-center gap-1">
                          <button
                            onClick={() => onEditDevice(dev)}
                            className="p-1 rounded hover:bg-white/[0.08] text-slate-500 hover:text-slate-200 opacity-0 group-hover:opacity-100 transition-opacity cursor-pointer"
                            title="Düzenle"
                          >
                            <IconEdit className="w-3.5 h-3.5" />
                          </button>
                          <button
                            onClick={() => onDeleteDevice(dev.id)}
                            className="p-1 rounded hover:bg-white/[0.08] text-slate-500 hover:text-red-400 opacity-0 group-hover:opacity-100 transition-opacity cursor-pointer"
                            title="Sil"
                          >
                            <IconTrash className="w-3.5 h-3.5" />
                          </button>
                          <button
                            onClick={() =>
                              onConnect(dev.target, dev.name, "#fbbf24", dev.saved_password)
                            }
                            className="ml-1 px-3 py-1 rounded-md bg-sky-500/15 hover:bg-sky-500 text-sky-300 hover:text-slate-950 text-[11px] font-semibold cursor-pointer transition-colors"
                          >
                            {t.connect}
                          </button>
                        </div>
                      </div>
                    </div>
                  );
                })}
              </div>
            )}
          </section>
        )}

        {/* Section 2: Recent Connections */}
        {showRecent && (
          <section className="space-y-3">
            <div className="flex items-center gap-2 text-xs font-semibold text-slate-300">
              <IconClock className="w-3.5 h-3.5 text-sky-400" />
              <span>{t.tabRecent}</span>
              <span className="text-[11px] font-mono text-slate-500">{filteredRecent.length}</span>
            </div>
            {filteredRecent.length === 0 ? (
              <div
                className="rounded-xl px-5 py-6 text-xs text-slate-500 text-center"
                style={{
                  background: "rgba(255,255,255,0.015)",
                  border: "1px dashed var(--hairline-strong)",
                }}
              >
                {t.noRecent}
              </div>
            ) : (
              <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 gap-3.5">
                {filteredRecent.map((item) => {
                  const fav = isFavorite(item.target, item.device_id);
                  const onlineState = getPeerOnlineState(item.target, item.device_id);
                  return (
                    <div key={`${item.device_id || item.target}`} className="hub-card rounded-xl p-4 flex flex-col gap-3">
                      <div className="flex items-start justify-between gap-2">
                        <div className="flex items-center gap-2.5 min-w-0">
                          <div className="w-9 h-9 rounded-lg bg-sky-500/10 border border-sky-400/20 flex items-center justify-center text-sky-300 shrink-0">
                            <IconMonitor className="w-4 h-4" />
                          </div>
                          <div className="min-w-0">
                            <div className="text-sm font-semibold text-slate-100 truncate">
                              {item.display_name}
                            </div>
                            <div className="text-[11px] font-mono text-slate-400 truncate">
                              {item.target}
                            </div>
                          </div>
                        </div>
                        <button
                          onClick={() =>
                            onToggleFavorite(item.target, item.display_name, item.device_id)
                          }
                          className={`p-1 rounded-md hover:bg-white/[0.06] cursor-pointer shrink-0 ${
                            fav ? "text-amber-400" : "text-slate-500 hover:text-amber-300"
                          }`}
                          title={fav ? "Favorilerden çıkar" : "Favorilere ekle"}
                        >
                          <IconStar className="w-4 h-4" filled={fav} />
                        </button>
                      </div>

                      <div className="flex items-center justify-between pt-2 border-t border-white/[0.05]">
                        <div className="flex items-center gap-2 text-[11px] min-w-0">
                          <span
                            className={`w-2 h-2 rounded-full shrink-0 ${
                              onlineState === true
                                ? "bg-emerald-400 shadow-[0_0_8px_rgba(52,211,153,0.8)]"
                                : onlineState === false
                                  ? "bg-red-500 shadow-[0_0_6px_rgba(239,68,68,0.65)]"
                                  : "bg-slate-600"
                            }`}
                            title={
                              onlineState === true
                                ? "Çevrimiçi"
                                : onlineState === false
                                  ? "Çevrimdışı"
                                  : "Kontrol ediliyor"
                            }
                          />
                          <span
                            className={
                              onlineState === true
                                ? "text-emerald-300 shrink-0"
                                : onlineState === false
                                  ? "text-red-400/90 shrink-0"
                                  : "text-slate-500 shrink-0"
                            }
                          >
                            {onlineState === true
                              ? "Çevrimiçi"
                              : onlineState === false
                                ? "Çevrimdışı"
                                : ""}
                          </span>
                          <span className="text-slate-500 truncate">
                            {fmtLastConnected(item.connected_at_ms)}
                          </span>
                        </div>
                        <button
                          onClick={() => onConnect(item.target, item.display_name, "#38bdf8")}
                          className="px-3 py-1 rounded-md bg-sky-500/15 hover:bg-sky-500 text-sky-300 hover:text-slate-950 text-[11px] font-semibold cursor-pointer transition-colors"
                        >
                          {t.connect}
                        </button>
                      </div>
                    </div>
                  );
                })}
              </div>
            )}
          </section>
        )}

        {/* Section 3: Network Computers (online + previously discovered MYL AI DESK peers) */}
        {showNetwork && (
          <section className="space-y-3 pb-4">
            <div className="flex items-center gap-2 text-xs font-semibold text-slate-300">
              <IconWifi className="w-3.5 h-3.5 text-emerald-400" />
              <span>{t.tabNetwork}</span>
              <span className="text-[11px] font-mono text-slate-500">{filteredNetwork.length}</span>
              {onlineCount > 0 && (
                <span className="px-2 py-0.5 rounded-full bg-emerald-500/15 text-emerald-300 text-[10px] font-medium">
                  {onlineCount} çevrimiçi
                </span>
              )}
            </div>
            {filteredNetwork.length === 0 ? (
              <div
                className="rounded-xl px-5 py-6 text-xs text-slate-500 text-center"
                style={{
                  background: "rgba(255,255,255,0.015)",
                  border: "1px dashed var(--hairline-strong)",
                }}
              >
                {t.noNetwork}
              </div>
            ) : (
              <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 gap-3.5">
                {filteredNetwork.map((peer) => {
                  const label = peer.alias || peer.hostname;
                  const connectTarget = peer.alias || peer.device_id;
                  const fav = isFavorite(connectTarget, peer.device_id);
                  return (
                    <div
                      key={peer.endpoint_id}
                      className="hub-card rounded-xl p-4 flex flex-col gap-3"
                    >
                      <div className="flex items-start justify-between gap-2">
                        <div className="flex items-center gap-2.5 min-w-0">
                          <div
                            className={`w-9 h-9 rounded-lg flex items-center justify-center shrink-0 border ${
                              peer.online
                                ? "bg-emerald-500/10 border-emerald-400/25 text-emerald-300"
                                : "bg-white/[0.04] border-white/[0.08] text-slate-400"
                            }`}
                          >
                            <IconMonitor className="w-4 h-4" />
                          </div>
                          <div className="min-w-0">
                            <div className="text-sm font-semibold text-slate-100 truncate">
                              {label}
                            </div>
                            <div className="text-[11px] font-mono text-slate-400 truncate">
                              {formatId(peer.device_id)}
                            </div>
                          </div>
                        </div>
                        <button
                          onClick={() => onToggleFavorite(connectTarget, label, peer.device_id)}
                          className={`p-1 rounded-md hover:bg-white/[0.06] cursor-pointer shrink-0 ${
                            fav ? "text-amber-400" : "text-slate-500 hover:text-amber-300"
                          }`}
                          title={fav ? "Favorilerden çıkar" : "Favorilere ekle"}
                        >
                          <IconStar className="w-4 h-4" filled={fav} />
                        </button>
                      </div>

                      <div className="flex items-center justify-between pt-2 border-t border-white/[0.05]">
                        <div className="flex items-center gap-2 text-[11px]">
                          <span
                            className="w-2 h-2 rounded-full lamp"
                            data-level={peer.online ? "online" : "unknown"}
                          />
                          <span className={peer.online ? "text-emerald-300" : "text-slate-500"}>
                            {peer.online
                              ? t.onlineOnLan
                              : `${t.offlineSeen}: ${timeAgo(peer.last_seen_ms)}`}
                          </span>
                        </div>
                        <button
                          onClick={() => onConnect(connectTarget, label, "#10b981")}
                          className="px-3 py-1 rounded-md bg-emerald-500/15 hover:bg-emerald-500 text-emerald-300 hover:text-slate-950 text-[11px] font-semibold cursor-pointer transition-colors"
                        >
                          {t.connect}
                        </button>
                      </div>
                    </div>
                  );
                })}
              </div>
            )}
          </section>
        )}
      </div>
      </div>
    </div>
  );
};
