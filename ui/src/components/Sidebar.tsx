import React, { useMemo, useState } from "react";
import type { Folder, LanPeer, SavedDevice } from "../types";
import { dict } from "../i18n";
import {
  IconBolt,
  IconChevron,
  IconEdit,
  IconFolder,
  IconMonitor,
  IconPlus,
  IconRefresh,
  IconSearch,
  IconSettings,
  IconSidebar,
  IconTrash,
} from "./Icons";

interface Props {
  lang: string;
  folders: Folder[];
  devices: SavedDevice[];
  lanPeers: LanPeer[];
  selectedDeviceId: string | null;
  onSelectDevice: (d: SavedDevice) => void;
  onConnect: (target: string, label: string, tone?: string, password?: string | null) => void;
  onAddDevice: () => void;
  onEditDevice: (d: SavedDevice) => void;
  onDeleteDevice: (id: string) => void;
  onAddFolder: () => void;
  onToggleFolder: (id: string) => void;
  onOpenSettings: () => void;
  onFocusQuickConnect: () => void;
  onRefreshLan: () => void;
  onCollapse: () => void;
}

export const Sidebar: React.FC<Props> = ({
  lang,
  folders,
  devices,
  lanPeers,
  selectedDeviceId,
  onSelectDevice,
  onConnect,
  onAddDevice,
  onEditDevice,
  onDeleteDevice,
  onAddFolder,
  onToggleFolder,
  onOpenSettings,
  onFocusQuickConnect,
  onRefreshLan,
  onCollapse,
}) => {
  const t = dict(lang);
  const [filter, setFilter] = useState("");
  const [propsOpen, setPropsOpen] = useState(false);

  const selected = devices.find((d) => d.id === selectedDeviceId) ?? null;

  const isLanOnline = (target: string) => {
    const clean = target.replace(/[\s-]/g, "").toLowerCase();
    return lanPeers.some(
      (p) =>
        p.device_id === clean ||
        (p.alias && p.alias.toLowerCase() === clean) ||
        p.endpoint_id.toLowerCase() === clean,
    );
  };

  const filteredDevices = useMemo(() => {
    const q = filter.trim().toLowerCase();
    if (!q) return devices;
    return devices.filter((d) => {
      if (q.startsWith("#")) {
        const tag = q.slice(1);
        return d.tags.some((tg) => tg.toLowerCase().includes(tag));
      }
      return (
        d.name.toLowerCase().includes(q) ||
        d.target.toLowerCase().includes(q) ||
        d.tags.some((tg) => tg.toLowerCase().includes(q))
      );
    });
  }, [devices, filter]);

  const ungrouped = filteredDevices.filter(
    (d) => !d.folder_id || !folders.some((f) => f.id === d.folder_id),
  );

  const formatId = (raw: string) =>
    raw.length === 16
      ? `${raw.slice(0, 4)} ${raw.slice(4, 8)} ${raw.slice(8, 12)} ${raw.slice(12, 16)}`
      : raw;

  return (
    <aside className="w-[272px] shrink-0 bg-slate-900 border-r border-slate-800 flex flex-col min-h-0">
      {/* Top compact icon toolbar matching rustremote */}
      <div className="h-10 px-2 border-b border-slate-800 flex items-center justify-between shrink-0">
        <div className="flex items-center gap-0.5">
          <button
            onClick={onOpenSettings}
            title={t.settings}
            className="p-1.5 rounded hover:bg-slate-800 text-slate-400 hover:text-slate-100 cursor-pointer"
          >
            <IconSettings />
          </button>
          <button
            onClick={onCollapse}
            title="Paneli gizle"
            className="p-1.5 rounded hover:bg-slate-800 text-slate-400 hover:text-slate-100 cursor-pointer"
          >
            <IconSidebar />
          </button>
          <button
            onClick={onAddDevice}
            title={t.newDevice}
            className="p-1.5 rounded hover:bg-slate-800 text-slate-400 hover:text-slate-100 cursor-pointer"
          >
            <IconPlus />
          </button>
          <button
            onClick={onFocusQuickConnect}
            title="Hızlı Bağlantı (Ctrl+K)"
            className="p-1.5 rounded hover:bg-slate-800 text-slate-400 hover:text-sky-400 cursor-pointer"
          >
            <IconSearch />
          </button>
        </div>
        <div className="flex items-center gap-0.5">
          <button
            onClick={onAddFolder}
            title={t.newFolder}
            className="p-1.5 rounded hover:bg-slate-800 text-slate-400 hover:text-slate-100 cursor-pointer"
          >
            <IconFolder />
          </button>
          <button
            onClick={onFocusQuickConnect}
            title="Hızlı bağlan"
            className="p-1.5 rounded hover:bg-slate-800 text-sky-400 hover:text-sky-300 cursor-pointer"
          >
            <IconBolt />
          </button>
        </div>
      </div>

      {/* Section header */}
      <div className="px-3 py-2 flex items-center justify-between text-xs shrink-0">
        <div className="flex items-center gap-2 font-semibold text-slate-200">
          <span>{t.connections}</span>
          <span className="px-1.5 py-0.5 rounded bg-slate-800 text-slate-400 text-[10px] font-mono">
            {devices.length + lanPeers.length}
          </span>
        </div>
        <button
          onClick={onRefreshLan}
          title="Yerel ağı yenile"
          className="p-1 rounded hover:bg-slate-800 text-slate-400 hover:text-slate-100 cursor-pointer"
        >
          <IconRefresh className="w-3.5 h-3.5" />
        </button>
      </div>

      {/* Folder & device tree */}
      <div className="flex-1 overflow-y-auto px-1.5 pb-2 space-y-1 min-h-0">
        {folders.map((folder) => {
          const items = filteredDevices.filter((d) => d.folder_id === folder.id);
          return (
            <div key={folder.id}>
              <button
                onClick={() => onToggleFolder(folder.id)}
                className="w-full flex items-center gap-1.5 px-1.5 py-1.5 rounded hover:bg-slate-800/70 text-xs text-slate-200 cursor-pointer"
              >
                <IconChevron open={folder.expanded} className="w-3 h-3 text-slate-500" />
                <IconFolder className="w-3.5 h-3.5 shrink-0" color={folder.color} />
                <span className="font-medium truncate flex-1 text-left">{folder.name}</span>
                <span className="text-[10px] text-slate-500 font-mono">{items.length}</span>
              </button>
              {folder.expanded && (
                <div className="pl-3.5 space-y-0.5 mt-0.5">
                  {items.map((dev) => {
                    const online = isLanOnline(dev.target);
                    const isSel = dev.id === selectedDeviceId;
                    return (
                      <div
                        key={dev.id}
                        onClick={() => onSelectDevice(dev)}
                        onDoubleClick={() =>
                          onConnect(dev.target, dev.name, folder.color, dev.saved_password)
                        }
                        className={`group flex items-center gap-2 px-2 py-1.5 rounded text-xs cursor-pointer transition-colors ${
                          isSel
                            ? "bg-sky-900/50 text-sky-200 border border-sky-700/40"
                            : "text-slate-300 hover:bg-slate-800/80 border border-transparent"
                        }`}
                      >
                        <IconMonitor className="w-3.5 h-3.5 shrink-0 text-slate-400" />
                        <span className="truncate flex-1">{dev.name}</span>
                        <span className="text-[9px] font-mono uppercase tracking-wider text-slate-500 group-hover:hidden">
                          DESK
                        </span>
                        <div className="hidden group-hover:flex items-center gap-0.5">
                          <button
                            onClick={(e) => {
                              e.stopPropagation();
                              onEditDevice(dev);
                            }}
                            className="p-0.5 rounded hover:bg-slate-700 text-slate-400 hover:text-slate-100"
                          >
                            <IconEdit className="w-3 h-3" />
                          </button>
                          <button
                            onClick={(e) => {
                              e.stopPropagation();
                              onDeleteDevice(dev.id);
                            }}
                            className="p-0.5 rounded hover:bg-slate-700 text-slate-400 hover:text-red-400"
                          >
                            <IconTrash className="w-3 h-3" />
                          </button>
                        </div>
                        <span
                          className="w-2 h-2 rounded-full shrink-0 lamp"
                          data-level={online ? "online" : "unknown"}
                          title={online ? "Yerel ağda çevrimiçi" : "Kayıtlı cihaz"}
                        />
                      </div>
                    );
                  })}
                  {items.length === 0 && !filter && (
                    <div className="px-2 py-1 text-[11px] text-slate-500 italic">Boş klasör</div>
                  )}
                </div>
              )}
            </div>
          );
        })}

        {ungrouped.length > 0 && (
          <div className="pt-1 space-y-0.5">
            {ungrouped.map((dev) => {
              const online = isLanOnline(dev.target);
              return (
                <div
                  key={dev.id}
                  onClick={() => onSelectDevice(dev)}
                  onDoubleClick={() =>
                    onConnect(dev.target, dev.name, "#38bdf8", dev.saved_password)
                  }
                  className={`flex items-center gap-2 px-2 py-1.5 rounded text-xs cursor-pointer ${
                    dev.id === selectedDeviceId
                      ? "bg-sky-900/50 text-sky-200"
                      : "text-slate-300 hover:bg-slate-800/80"
                  }`}
                >
                  <IconMonitor className="w-3.5 h-3.5 shrink-0 text-slate-400" />
                  <span className="truncate flex-1">{dev.name}</span>
                  <span
                    className="w-2 h-2 rounded-full shrink-0 lamp"
                    data-level={online ? "online" : "unknown"}
                  />
                </div>
              );
            })}
          </div>
        )}

        {/* Live LAN discovery section */}
        <div className="pt-3 mt-2 border-t border-slate-800/80">
          <div className="px-2 pb-1.5 flex items-center justify-between text-[11px] font-medium text-slate-400">
            <span>{t.lanDevices}</span>
            <span className="font-mono text-[10px] text-emerald-400">{lanPeers.length}</span>
          </div>
          {lanPeers.length === 0 ? (
            <div className="px-2 py-1.5 text-[11px] text-slate-500 leading-relaxed">
              {t.noLan}
            </div>
          ) : (
            <div className="space-y-0.5">
              {lanPeers.map((peer) => {
                const label = peer.alias || peer.hostname;
                const target = peer.alias || peer.device_id;
                return (
                  <button
                    key={peer.endpoint_id}
                    onDoubleClick={() => onConnect(target, label, "#10b981")}
                    onClick={() => onConnect(target, label, "#10b981")}
                    className="w-full flex items-center gap-2 px-2 py-1.5 rounded text-xs text-slate-200 hover:bg-slate-800 cursor-pointer text-left"
                    title={`Tıkla ve bağlan: ${formatId(peer.device_id)}`}
                  >
                    <IconMonitor className="w-3.5 h-3.5 text-emerald-400 shrink-0" />
                    <div className="min-w-0 flex-1">
                      <div className="truncate font-medium">{label}</div>
                      <div className="truncate text-[10px] font-mono text-slate-500">
                        {formatId(peer.device_id)}
                      </div>
                    </div>
                    <span className="w-2 h-2 rounded-full shrink-0 lamp" data-level="online" />
                  </button>
                );
              })}
            </div>
          )}
        </div>
      </div>

      {/* Bottom filter box */}
      <div className="p-2 border-t border-slate-800 shrink-0">
        <div className="relative">
          <IconSearch className="w-3.5 h-3.5 text-slate-500 absolute left-2.5 top-1/2 -translate-y-1/2" />
          <input
            value={filter}
            onChange={(e) => setFilter(e.target.value)}
            placeholder={t.searchPlaceholder}
            className="w-full pl-8 pr-2 py-1.5 rounded-md bg-slate-950 border border-slate-800 text-xs text-slate-100 focus:outline-none focus:border-sky-500"
          />
        </div>
      </div>

      {/* Collapsible Properties panel */}
      <div className="border-t border-slate-800 shrink-0">
        <button
          onClick={() => setPropsOpen((v) => !v)}
          className="w-full px-3 py-2 flex items-center justify-between text-xs font-medium text-slate-300 hover:bg-slate-800/50 cursor-pointer"
        >
          <span>{t.properties}</span>
          <IconChevron open={propsOpen} className="w-3.5 h-3.5 text-slate-500" />
        </button>
        {propsOpen && (
          <div className="px-3 pb-3 text-[11px] space-y-1.5 text-slate-400">
            {selected ? (
              <>
                <div className="flex justify-between gap-2">
                  <span className="text-slate-500">Ad:</span>
                  <span className="text-slate-200 truncate">{selected.name}</span>
                </div>
                <div className="flex justify-between gap-2">
                  <span className="text-slate-500">Hedef:</span>
                  <span className="text-sky-300 font-mono truncate selectable">
                    {selected.target}
                  </span>
                </div>
                {selected.tags.length > 0 && (
                  <div className="flex flex-wrap gap-1 pt-1">
                    {selected.tags.map((tg) => (
                      <span
                        key={tg}
                        className="px-1.5 py-0.5 rounded bg-slate-800 text-slate-300 text-[10px]"
                      >
                        #{tg}
                      </span>
                    ))}
                  </div>
                )}
                <button
                  onClick={() =>
                    onConnect(selected.target, selected.name, "#38bdf8", selected.saved_password)
                  }
                  className="mt-2 w-full py-1.5 rounded bg-sky-600 hover:bg-sky-500 text-white font-medium text-xs cursor-pointer"
                >
                  {t.connect}
                </button>
              </>
            ) : (
              <div className="text-slate-500">Özelliklerini görmek için bir cihaz seçin.</div>
            )}
          </div>
        )}
      </div>
    </aside>
  );
};
