import React, { useState } from "react";
import type {
  AppSettings,
  Folder,
  IdentityView,
  LanPeer,
  NetworkStatus,
  RecentSession,
  SavedDevice,
} from "../types";
import { dict } from "../i18n";
import { IconCopy, IconEdit, IconLogo, IconMonitor, IconSearch, IconShield } from "./Icons";

interface Props {
  identity: IdentityView;
  network: NetworkStatus;
  settings: AppSettings;
  folders: Folder[];
  devices: SavedDevice[];
  lanPeers: LanPeer[];
  recent: RecentSession[];
  quickInputRef: React.RefObject<HTMLInputElement | null>;
  onConnect: (target: string, label: string, tone?: string, password?: string | null) => void;
  onEditAlias: () => void;
  onOpenSettings: () => void;
}

export const StartPage: React.FC<Props> = ({
  identity,
  network,
  settings,
  folders,
  devices,
  lanPeers,
  recent,
  quickInputRef,
  onConnect,
  onEditAlias,
  onOpenSettings,
}) => {
  const t = dict(settings.language);
  const [target, setTarget] = useState("");
  const [copiedField, setCopiedField] = useState<string | null>(null);

  const copyText = async (key: string, text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopiedField(key);
      setTimeout(() => setCopiedField(null), 1500);
    } catch {
      // ignore
    }
  };

  const handleSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    const trimmed = target.trim();
    if (!trimmed) return;
    onConnect(trimmed, trimmed, "#38bdf8");
    setTarget("");
  };

  const timeAgo = (ms: number) => {
    const diff = Math.max(0, Math.floor((Date.now() - ms) / 1000));
    if (diff < 60) return "az önce";
    if (diff < 3600) return `${Math.floor(diff / 60)} dk önce`;
    if (diff < 86400) return `${Math.floor(diff / 3600)} sa önce`;
    return `${Math.floor(diff / 86400)} g önce`;
  };

  const isLanOnline = (rawTarget: string) => {
    const clean = rawTarget.replace(/[\s-]/g, "").toLowerCase();
    return lanPeers.some(
      (p) =>
        p.device_id === clean ||
        (p.alias && p.alias.toLowerCase() === clean) ||
        p.endpoint_id.toLowerCase() === clean,
    );
  };

  return (
    <div className="start-page flex-1 overflow-y-auto px-8 py-10 flex flex-col items-center">
      <div className="w-full max-w-[780px] space-y-8">
        {/* Hero: Neon Logo + Quick Connect bar matching rustremote */}
        <div className="flex items-center gap-6">
          <div className="flex flex-col items-center shrink-0">
            <IconLogo className="w-16 h-14" />
            <div className="mt-1 text-[11px] font-semibold tracking-wider text-sky-300">
              MYL AI DESK
            </div>
            <div className="text-[10px] font-mono text-slate-500">v0.1.0</div>
          </div>

          <form onSubmit={handleSubmit} className="flex-1 space-y-2">
            <div className="relative flex items-center bg-slate-900/90 border border-slate-700/80 rounded-lg focus-within:border-sky-400 transition-colors shadow-lg">
              <IconSearch className="w-4 h-4 text-slate-400 ml-3.5 shrink-0" />
              <input
                ref={quickInputRef}
                value={target}
                onChange={(e) => setTarget(e.target.value)}
                placeholder={t.quickConnectPlaceholder}
                className="flex-1 px-3 py-3 bg-transparent text-sm text-slate-100 focus:outline-none"
              />
              <span className="hidden sm:inline text-[11px] font-mono px-1.5 py-0.5 mr-2 rounded bg-slate-800 border border-slate-700 text-slate-400">
                Ctrl+K
              </span>
              <button
                type="submit"
                className="mr-1.5 px-4 py-2 rounded-md bg-sky-600 hover:bg-sky-500 text-white text-xs font-semibold cursor-pointer transition-colors"
              >
                {t.connect}
              </button>
            </div>
            <div className="flex items-center justify-between px-1 text-[11px] text-slate-500">
              <span>
                Örnek: <code className="text-sky-400">murat@myldesk</code> veya{" "}
                <code className="text-slate-300">4829 1037 5920 8412</code>
              </span>
              <span className="flex items-center gap-1.5">
                <span
                  className="w-2 h-2 rounded-full lamp"
                  data-level={network.online ? "online" : network.lan_ready ? "service" : "down"}
                />
                <span className="text-slate-400">{network.status_text}</span>
              </span>
            </div>
          </form>
        </div>

        {/* This Device Connection Card (AnyDesk-style ID + Alias) */}
        <div className="bg-slate-900/80 border border-slate-800 rounded-xl p-5 shadow-lg">
          <div className="flex items-center justify-between mb-4">
            <div className="flex items-center gap-2">
              <IconMonitor className="w-4 h-4 text-sky-400" />
              <h2 className="text-xs font-semibold uppercase tracking-wider text-slate-300">
                {t.thisDevice}
              </h2>
            </div>
            <button
              onClick={onOpenSettings}
              className={`px-2.5 py-1 rounded-full text-[11px] font-medium flex items-center gap-1.5 cursor-pointer border ${
                settings.allow_unattended
                  ? "bg-emerald-950/60 border-emerald-700/50 text-emerald-300"
                  : "bg-slate-800/80 border-slate-700 text-slate-300 hover:border-slate-600"
              }`}
            >
              <IconShield className="w-3.5 h-3.5" />
              {settings.allow_unattended ? t.unattendedOn : t.unattendedOff}
            </button>
          </div>

          <div className="grid grid-cols-1 md:grid-cols-3 gap-4">
            {/* 16-digit ID */}
            <div className="md:col-span-1 bg-slate-950/70 border border-slate-800 rounded-lg p-3.5">
              <div className="text-[11px] text-slate-400 mb-1">{t.deviceId}</div>
              <div className="flex items-center justify-between gap-2">
                <div className="font-mono text-sm font-semibold tracking-wider text-slate-100 selectable">
                  {identity.device_id_formatted}
                </div>
                <button
                  onClick={() => copyText("id", identity.device_id_formatted)}
                  className="p-1.5 rounded hover:bg-slate-800 text-slate-400 hover:text-sky-300 cursor-pointer shrink-0"
                  title={t.copy}
                >
                  <IconCopy className="w-3.5 h-3.5" />
                </button>
              </div>
              {copiedField === "id" && (
                <div className="text-[10px] text-emerald-400 mt-1">{t.copied}!</div>
              )}
            </div>

            {/* Alias @myldesk */}
            <div className="md:col-span-1 bg-slate-950/70 border border-slate-800 rounded-lg p-3.5">
              <div className="text-[11px] text-slate-400 mb-1">{t.alias}</div>
              <div className="flex items-center justify-between gap-2">
                {identity.alias ? (
                  <>
                    <div className="font-mono text-sm font-semibold text-sky-300 truncate selectable">
                      {identity.alias}
                    </div>
                    <div className="flex items-center gap-0.5 shrink-0">
                      <button
                        onClick={onEditAlias}
                        className="p-1.5 rounded hover:bg-slate-800 text-slate-400 hover:text-slate-100 cursor-pointer"
                        title="Değiştir"
                      >
                        <IconEdit className="w-3.5 h-3.5" />
                      </button>
                      <button
                        onClick={() => copyText("alias", identity.alias!)}
                        className="p-1.5 rounded hover:bg-slate-800 text-slate-400 hover:text-sky-300 cursor-pointer"
                        title={t.copy}
                      >
                        <IconCopy className="w-3.5 h-3.5" />
                      </button>
                    </div>
                  </>
                ) : (
                  <button
                    onClick={onEditAlias}
                    className="text-xs font-medium text-sky-400 hover:text-sky-300 cursor-pointer"
                  >
                    + {t.setAlias}
                  </button>
                )}
              </div>
              {copiedField === "alias" && (
                <div className="text-[10px] text-emerald-400 mt-1">{t.copied}!</div>
              )}
            </div>

            {/* Safety fingerprint */}
            <div className="md:col-span-1 bg-slate-950/70 border border-slate-800 rounded-lg p-3.5">
              <div className="text-[11px] text-slate-400 mb-1">{t.fingerprint}</div>
              <div className="flex items-center justify-between gap-2">
                <div className="font-mono text-sm font-semibold tracking-widest text-emerald-300 selectable">
                  {identity.fingerprint}
                </div>
                <span className="text-[10px] px-1.5 py-0.5 rounded bg-emerald-950 text-emerald-400 border border-emerald-800/50">
                  E2EE
                </span>
              </div>
              <div className="text-[10px] text-slate-500 mt-1 truncate">
                {identity.hostname} · Ed25519
              </div>
            </div>
          </div>
        </div>

        {/* Lower two-column section matching rustremote start.png */}
        <div className="grid grid-cols-1 md:grid-cols-2 gap-8">
          {/* Recent sessions */}
          <div>
            <h3 className="text-xs font-semibold text-slate-200 mb-3">{t.recent}</h3>
            {recent.length === 0 ? (
              <div className="text-xs text-slate-500 py-3">{t.noRecent}</div>
            ) : (
              <div className="space-y-1">
                {recent.slice(0, 6).map((r) => (
                  <button
                    key={r.target}
                    onClick={() => onConnect(r.target, r.display_name, "#38bdf8")}
                    className="w-full flex items-center gap-3 px-2.5 py-2 rounded-lg hover:bg-slate-900/90 text-left cursor-pointer group border-l-2 border-sky-500/40 hover:border-sky-400"
                  >
                    <IconMonitor className="w-4 h-4 text-slate-400 group-hover:text-sky-300 shrink-0" />
                    <div className="min-w-0 flex-1">
                      <div className="text-xs font-medium text-slate-200 truncate">
                        {r.display_name}
                      </div>
                      <div className="text-[11px] font-mono text-slate-500 truncate">
                        {r.target}
                      </div>
                    </div>
                    <span className="text-[11px] text-slate-500 shrink-0">
                      {timeAgo(r.connected_at_ms)}
                    </span>
                  </button>
                ))}
              </div>
            )}
          </div>

          {/* Device lamps summary */}
          <div>
            <div className="flex items-center justify-between mb-3">
              <h3 className="text-xs font-semibold text-slate-200">{t.deviceStatus}</h3>
              <span className="text-[11px] text-slate-400">
                {lanPeers.length} {t.lanOnline} · {devices.length} {t.savedCount}
              </span>
            </div>
            <div className="space-y-2.5">
              {folders.map((folder) => {
                const items = devices.filter((d) => d.folder_id === folder.id);
                return (
                  <div key={folder.id} className="flex items-center gap-4 text-xs">
                    <span className="w-24 text-slate-400 truncate">{folder.name}</span>
                    <div className="flex items-center gap-1.5 flex-wrap">
                      {items.length === 0 ? (
                        <span className="text-[11px] text-slate-600">—</span>
                      ) : (
                        items.map((dev) => (
                          <button
                            key={dev.id}
                            onClick={() =>
                              onConnect(dev.target, dev.name, folder.color, dev.saved_password)
                            }
                            title={`${dev.name} (${dev.target})`}
                            className="w-2.5 h-4 rounded-sm lamp cursor-pointer"
                            data-level={isLanOnline(dev.target) ? "online" : "unknown"}
                          />
                        ))
                      )}
                    </div>
                  </div>
                );
              })}

              {/* LAN peers quick lamps */}
              <div className="flex items-center gap-4 text-xs pt-2 border-t border-slate-800/80">
                <span className="w-24 text-emerald-400 truncate">LAN Canlı</span>
                <div className="flex items-center gap-1.5 flex-wrap">
                  {lanPeers.length === 0 ? (
                    <span className="text-[11px] text-slate-500">Aranıyor...</span>
                  ) : (
                    lanPeers.map((peer) => (
                      <button
                        key={peer.endpoint_id}
                        onClick={() =>
                          onConnect(
                            peer.alias || peer.device_id,
                            peer.alias || peer.hostname,
                            "#10b981",
                          )
                        }
                        title={`${peer.alias || peer.hostname} · ${peer.device_id}`}
                        className="w-2.5 h-4 rounded-sm lamp cursor-pointer"
                        data-level="online"
                      />
                    ))
                  )}
                </div>
              </div>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
};
