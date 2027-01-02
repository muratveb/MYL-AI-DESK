import React, { useEffect, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import type { RemoteTab } from "../types";
import { dict } from "../i18n";
import {
  IconHome,
  IconLogo,
  IconMaxWin,
  IconMinimize,
  IconMonitor,
  IconPlus,
  IconSettings,
  IconX,
} from "./Icons";

interface Props {
  lang: string;
  tabs: RemoteTab[];
  activeTabId: string;
  onSelectTab: (id: string) => void;
  onCloseTab: (id: string) => void;
  onAddDevice: () => void;
  onOpenSettings: () => void;
}

export const TitleTabBar: React.FC<Props> = ({
  lang,
  tabs,
  activeTabId,
  onSelectTab,
  onCloseTab,
  onAddDevice,
  onOpenSettings,
}) => {
  const t = dict(lang);
  const [maximized, setMaximized] = useState(false);

  useEffect(() => {
    const win = getCurrentWindow();
    void win.isMaximized().then(setMaximized).catch(() => {});
    const unlisten = win.onResized(async () => {
      try {
        setMaximized(await win.isMaximized());
      } catch {
        // ignore
      }
    });
    return () => {
      void unlisten.then((fn) => fn());
    };
  }, []);

  const handleMinimize = () => void getCurrentWindow().minimize();
  const handleToggleMax = () => void getCurrentWindow().toggleMaximize();
  const handleClose = () => void getCurrentWindow().close();

  return (
    <header
      className="h-11 shrink-0 flex items-center justify-between select-none"
      style={{
        background: "var(--surface-chrome)",
        borderBottom: "1px solid var(--hairline)",
      }}
    >
      {/* Left: Brand + Home + Session Tabs */}
      <div className="flex items-center h-full min-w-0 flex-1 overflow-x-auto no-scrollbar">
        <div
          data-tauri-drag-region
          className="h-full pl-3.5 pr-3 flex items-center gap-2 shrink-0 cursor-default"
        >
          <IconLogo className="w-5 h-4 pointer-events-none" />
          <span className="text-[11px] font-semibold tracking-[0.14em] text-slate-300 pointer-events-none">
            {t.appName}
          </span>
        </div>

        <div
          className="w-px h-4 mr-1.5 shrink-0"
          style={{ background: "var(--hairline-strong)" }}
        />

        <button
          onClick={() => onSelectTab("home")}
          data-on={activeTabId === "home" ? "1" : undefined}
          data-status="connected"
          className={`look-tab relative h-full px-3 flex items-center gap-1.5 text-xs shrink-0 cursor-pointer transition-colors ${
            activeTabId === "home"
              ? "text-sky-300 font-medium"
              : "text-slate-400 hover:text-slate-200"
          }`}
          title={t.home}
        >
          <span className="tab-line" />
          <IconHome className="w-3.5 h-3.5" />
          <span>{t.home}</span>
        </button>

        {tabs.map((tab) => {
          const active = tab.tabId === activeTabId;
          return (
            <div
              key={tab.tabId}
              onClick={() => onSelectTab(tab.tabId)}
              data-on={active ? "1" : undefined}
              data-status={tab.status}
              style={{ "--tone": tab.tone } as React.CSSProperties}
              className={`look-tab relative h-full pl-3 pr-2 flex items-center gap-2 text-xs shrink-0 max-w-[190px] cursor-pointer transition-colors ${
                active
                  ? "text-slate-100 font-medium"
                  : "text-slate-400 hover:text-slate-200"
              }`}
            >
              <span className="tab-line" />
              <span
                className="w-1.5 h-1.5 rounded-full shrink-0 lamp"
                data-level={
                  tab.status === "connected"
                    ? "online"
                    : tab.status === "connecting"
                      ? "service"
                      : "down"
                }
              />
              <IconMonitor className="w-3.5 h-3.5 shrink-0 opacity-80" />
              <span className="truncate">{tab.title}</span>
              <button
                onClick={(e) => {
                  e.stopPropagation();
                  onCloseTab(tab.tabId);
                }}
                className="chrome-btn p-0.5 rounded text-slate-500 hover:text-slate-100 cursor-pointer"
                title="Sekmeyi kapat"
              >
                <IconX className="w-3 h-3" />
              </button>
            </div>
          );
        })}

        {/* Remaining empty bar is draggable */}
        <div
          data-tauri-drag-region
          onDoubleClick={handleToggleMax}
          className="flex-1 h-full min-w-[24px]"
        />
      </div>

      {/* Right: Compact utility buttons + native window controls */}
      <div className="flex items-center h-full shrink-0">
        <button
          onClick={onAddDevice}
          title={t.newDevice}
          className="chrome-btn h-full px-2.5 flex items-center gap-1.5 text-[11px] text-slate-400 hover:text-slate-100 cursor-pointer transition-colors"
        >
          <IconPlus className="w-3.5 h-3.5" />
          <span className="hidden md:inline">{t.newDevice}</span>
        </button>
        <button
          onClick={onOpenSettings}
          title={t.settings}
          className="chrome-btn h-full px-2.5 flex items-center justify-center text-slate-400 hover:text-slate-100 cursor-pointer transition-colors"
        >
          <IconSettings className="w-4 h-4" />
        </button>

        <div
          className="w-px h-4 mx-1 shrink-0"
          style={{ background: "var(--hairline-strong)" }}
        />

        <button
          onClick={handleMinimize}
          title="Küçült"
          className="chrome-btn h-full w-11 flex items-center justify-center text-slate-400 hover:text-slate-100 cursor-pointer transition-colors"
        >
          <IconMinimize />
        </button>
        <button
          onClick={handleToggleMax}
          title={maximized ? "Geri yükle" : "Ekranı kapla"}
          className="chrome-btn h-full w-11 flex items-center justify-center text-slate-400 hover:text-slate-100 cursor-pointer transition-colors"
        >
          <IconMaxWin maximized={maximized} />
        </button>
        <button
          onClick={handleClose}
          title="Sistem tepsisine küçült"
          className="h-full w-11 flex items-center justify-center text-slate-400 hover:text-white hover:bg-red-600/90 cursor-pointer transition-colors"
        >
          <IconX className="w-3.5 h-3.5" />
        </button>
      </div>
    </header>
  );
};
