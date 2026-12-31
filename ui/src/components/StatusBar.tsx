import React, { useEffect, useState } from "react";
import type { NetworkStatus, RemoteTab } from "../types";
import { dict } from "../i18n";
import { IconLock, IconShield, IconUnlock } from "./Icons";

interface Props {
  lang: string;
  network: NetworkStatus;
  activeTab: RemoteTab | null;
  tabCount: number;
  vaultLocked: boolean;
  hasMasterPassword: boolean;
  onToggleVaultLock: () => void;
}

export const StatusBar: React.FC<Props> = ({
  lang,
  network,
  activeTab,
  tabCount,
  vaultLocked,
  hasMasterPassword,
  onToggleVaultLock,
}) => {
  const t = dict(lang);
  const [elapsed, setElapsed] = useState("00:00:00");

  useEffect(() => {
    if (!activeTab || activeTab.status !== "connected") {
      setElapsed("00:00:00");
      return;
    }
    const update = () => {
      const s = Math.max(0, Math.floor((Date.now() - activeTab.startedAt) / 1000));
      const h = String(Math.floor(s / 3600)).padStart(2, "0");
      const m = String(Math.floor((s % 3600) / 60)).padStart(2, "0");
      const sec = String(s % 60).padStart(2, "0");
      setElapsed(`${h}:${m}:${sec}`);
    };
    update();
    const id = setInterval(update, 1000);
    return () => clearInterval(id);
  }, [activeTab?.tabId, activeTab?.status, activeTab?.startedAt]);

  return (
    <footer
      className="h-6 px-3.5 flex items-center justify-between text-[10px] text-slate-400 shrink-0 font-mono"
      style={{
        background: "var(--surface-chrome)",
        borderTop: "1px solid var(--hairline)",
      }}
    >
      <div className="flex items-center gap-3 min-w-0">
        {activeTab ? (
          <>
            <span className="text-slate-200 truncate">{activeTab.target}</span>
            <span
              className={`px-1.5 rounded text-[9px] font-semibold uppercase ${
                activeTab.transport === "lan"
                  ? "bg-emerald-900/60 text-emerald-300"
                  : activeTab.transport === "p2p"
                    ? "bg-sky-900/60 text-sky-300"
                    : "bg-amber-900/60 text-amber-300"
              }`}
            >
              {activeTab.transport}
            </span>
            {activeTab.status === "connected" && (
              <>
                <span className="text-emerald-400">{activeTab.rttMs} ms</span>
                <span className="text-slate-300">{activeTab.fps.toFixed(0)} FPS</span>
                <span className="text-slate-500">{elapsed}</span>
              </>
            )}
          </>
        ) : (
          <span className="flex items-center gap-1.5">
            <span
              className="w-1.5 h-1.5 rounded-full lamp"
              data-level={network.online ? "online" : network.lan_ready ? "service" : "down"}
            />
            <span>{network.status_text}</span>
          </span>
        )}
      </div>

      <div className="flex items-center gap-3 shrink-0">
        <span className="hidden sm:flex items-center gap-1 text-emerald-400/90">
          <IconShield className="w-3 h-3" />
          E2EE TLS 1.3
        </span>
        {tabCount > 0 && (
          <span className="text-slate-500">
            {t.tabs}: {tabCount}
          </span>
        )}
        <button
          onClick={onToggleVaultLock}
          disabled={!hasMasterPassword && !vaultLocked}
          className="flex items-center gap-1 text-slate-400 hover:text-sky-300 disabled:opacity-75 cursor-pointer"
          title={hasMasterPassword ? "Kasayı kilitle/aç" : "Ayarlar'dan Ana Şifre belirleyebilirsiniz"}
        >
          {vaultLocked ? (
            <>
              <IconLock className="w-2.5 h-2.5 text-amber-400" />
              <span className="text-amber-300">{t.vaultLocked}</span>
            </>
          ) : (
            <>
              <IconUnlock className="w-2.5 h-2.5 text-emerald-400" />
              <span>{t.vaultUnlocked}</span>
            </>
          )}
        </button>
      </div>
    </footer>
  );
};
