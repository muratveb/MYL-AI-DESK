import React from "react";
import type { RemoteTab } from "../types";
import { IconHome, IconMonitor, IconSidebar, IconX } from "./Icons";

interface Props {
  tabs: RemoteTab[];
  activeTabId: string; // "home" or tabId
  sidebarVisible: boolean;
  onShowSidebar: () => void;
  onSelectTab: (id: string) => void;
  onCloseTab: (id: string) => void;
}

export const TabBar: React.FC<Props> = ({
  tabs,
  activeTabId,
  sidebarVisible,
  onShowSidebar,
  onSelectTab,
  onCloseTab,
}) => {
  return (
    <div className="h-10 bg-slate-900 border-b border-slate-800 flex items-center px-1.5 gap-1 shrink-0 overflow-x-auto no-scrollbar">
      {!sidebarVisible && (
        <button
          onClick={onShowSidebar}
          className="p-1.5 rounded hover:bg-slate-800 text-slate-400 hover:text-slate-100 cursor-pointer shrink-0"
          title="Kenar çubuğunu göster"
        >
          <IconSidebar />
        </button>
      )}
      <button
        onClick={() => onSelectTab("home")}
        data-on={activeTabId === "home" ? "1" : undefined}
        className={`relative h-8 px-2.5 rounded-md flex items-center gap-1.5 text-xs shrink-0 cursor-pointer transition-colors ${
          activeTabId === "home"
            ? "bg-slate-800 text-sky-300"
            : "text-slate-400 hover:bg-slate-800/60 hover:text-slate-200"
        }`}
        title="Ana Sayfa"
      >
        <IconHome className="w-3.5 h-3.5" />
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
            className={`look-tab relative h-8 pl-2.5 pr-1.5 rounded-md flex items-center gap-2 text-xs shrink-0 max-w-[200px] cursor-pointer transition-colors ${
              active
                ? "bg-slate-800/90 text-slate-100"
                : "text-slate-400 hover:bg-slate-800/50 hover:text-slate-200"
            }`}
          >
            <span className="tab-line" />
            <IconMonitor className="w-3.5 h-3.5 shrink-0 opacity-85" />
            <span className="truncate">{tab.title}</span>
            <button
              onClick={(e) => {
                e.stopPropagation();
                onCloseTab(tab.tabId);
              }}
              className="p-0.5 rounded hover:bg-slate-700/80 text-slate-500 hover:text-slate-100 cursor-pointer"
              title="Sekmeyi kapat"
            >
              <IconX className="w-3 h-3" />
            </button>
          </div>
        );
      })}
    </div>
  );
};
