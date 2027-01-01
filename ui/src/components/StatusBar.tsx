import React, { useEffect, useState } from "react";
import { api } from "../api";
import type { NetworkStatus, RemoteTab } from "../types";
import { dict } from "../i18n";
import { IconShield } from "./Icons";

interface Props {
  lang: string;
  appVersion: string;
  network: NetworkStatus;
  activeTab: RemoteTab | null;
  tabCount: number;
}

export const StatusBar: React.FC<Props> = ({
  lang,
  appVersion,
  network,
  activeTab,
  tabCount,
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
      className="h-7 px-3.5 grid grid-cols-3 items-center gap-2 text-[10px] text-slate-400 shrink-0 font-mono"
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
                <span className="text-slate-500 hidden lg:inline">{elapsed}</span>
              </>
            )}
          </>
        ) : (
          <span className="flex items-center gap-1.5 truncate">
            <span
              className="w-1.5 h-1.5 rounded-full lamp shrink-0"
              data-level={network.online ? "online" : network.lan_ready ? "service" : "down"}
            />
            <span className="truncate">{network.status_text}</span>
          </span>
        )}
      </div>

      {/* Centered Neon Branding Footer */}
      <div className="flex items-center justify-center gap-2 whitespace-nowrap text-[10.5px] font-semibold tracking-wide">
        <button
          type="button"
          onClick={() => void api.openExternalUrl("https://www.muratyalcin.com.tr")}
          title="https://www.muratyalcin.com.tr"
          className="cursor-pointer bg-gradient-to-r from-cyan-300 via-sky-400 to-fuchsia-400 bg-clip-text text-transparent hover:brightness-125 transition-all"
          style={{
            filter: "drop-shadow(0 0 6px rgba(56, 189, 248, 0.72))",
          }}
        >
          Powered By Murat Yalçın
        </button>
        <span className="text-fuchsia-400/75 select-none">|</span>
        <span
          className="text-cyan-300"
          style={{
            textShadow: "0 0 7px rgba(34, 211, 238, 0.65)",
          }}
        >
          MYL AI Desk v{appVersion}
        </span>
      </div>

      <div className="flex items-center justify-end gap-3 shrink-0">
        <span className="hidden sm:flex items-center gap-1 text-emerald-400/90">
          <IconShield className="w-3 h-3" />
          E2EE TLS 1.3
        </span>
        {tabCount > 0 && (
          <span className="text-slate-500">
            {t.tabs}: {tabCount}
          </span>
        )}
      </div>
    </footer>
  );
};
