import React, { useCallback, useEffect, useRef, useState } from "react";
import type { InputEvent, QualityPreset, RemoteTab } from "../types";
import { api } from "../api";
import { dict } from "../i18n";
import { IconClipboard, IconMaximize, IconMonitor, IconRefresh, IconX } from "./Icons";

type ViewMode = "original" | "shrink" | "stretch";

interface Props {
  tab: RemoteTab;
  lang: string;
  registerCanvas: (tabId: string, canvas: HTMLCanvasElement | null) => void;
  onSendInput: (sessionId: string, ev: InputEvent) => void;
  onChangeMonitor: (tabId: string, index: number) => void;
  onChangeQuality: (tabId: string, preset: QualityPreset) => void;
  onReconnect: (tab: RemoteTab) => void;
  onDisconnect: (tabId: string) => void;
}

export const RemoteView: React.FC<Props> = ({
  tab,
  lang,
  registerCanvas,
  onSendInput,
  onChangeMonitor,
  onChangeQuality,
  onReconnect,
  onDisconnect,
}) => {
  const t = dict(lang);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const stageRef = useRef<HTMLDivElement | null>(null);
  const containerRef = useRef<HTMLDivElement | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);
  const lastMoveRef = useRef<number>(0);

  const [menuOpen, setMenuOpen] = useState(false);
  const [viewMode, setViewMode] = useState<ViewMode>("shrink");
  const [adaptResolution, setAdaptResolution] = useState(false);
  const [autoDetectLink, setAutoDetectLink] = useState(true);
  const [showRemoteCursor, setShowRemoteCursor] = useState(true);
  const [followRemoteCursor, setFollowRemoteCursor] = useState(false);
  const [dragAssist, setDragAssist] = useState(true);
  const [isFullscreen, setIsFullscreen] = useState(false);

  const fitCanvas = useCallback(() => {
    const stage = stageRef.current;
    const canvas = canvasRef.current;
    if (!stage || !canvas || canvas.width <= 0 || canvas.height <= 0) return;
    if (viewMode === "original") {
      canvas.style.width = `${canvas.width}px`;
      canvas.style.height = `${canvas.height}px`;
      return;
    }
    const sw = stage.clientWidth;
    const sh = stage.clientHeight;
    if (sw <= 0 || sh <= 0) return;
    const rawScale = Math.min(sw / canvas.width, sh / canvas.height);
    const scale = viewMode === "shrink" ? Math.min(1, rawScale) : rawScale;
    canvas.style.width = `${Math.max(1, Math.floor(canvas.width * scale))}px`;
    canvas.style.height = `${Math.max(1, Math.floor(canvas.height * scale))}px`;
  }, [viewMode]);

  useEffect(() => {
    const canvas = canvasRef.current;
    const stage = stageRef.current;
    registerCanvas(tab.tabId, canvas);

    fitCanvas();
    const ro = stage ? new ResizeObserver(fitCanvas) : null;
    if (ro && stage) ro.observe(stage);
    canvas?.addEventListener("myl-resize", fitCanvas);

    return () => {
      ro?.disconnect();
      canvas?.removeEventListener("myl-resize", fitCanvas);
      registerCanvas(tab.tabId, null);
    };
  }, [tab.tabId, tab.status, registerCanvas, fitCanvas]);

  // Close monitor display popover on outside click or Escape.
  useEffect(() => {
    if (!menuOpen) return;
    const onDocDown = (e: MouseEvent) => {
      if (menuRef.current && !menuRef.current.contains(e.target as Node)) {
        setMenuOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setMenuOpen(false);
    };
    document.addEventListener("mousedown", onDocDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDocDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [menuOpen]);

  useEffect(() => {
    const onFs = () => setIsFullscreen(Boolean(document.fullscreenElement));
    document.addEventListener("fullscreenchange", onFs);
    return () => document.removeEventListener("fullscreenchange", onFs);
  }, []);

  const toNormalized = (
    e: React.PointerEvent<HTMLCanvasElement> | React.MouseEvent<HTMLCanvasElement>,
  ) => {
    const canvas = canvasRef.current;
    if (!canvas) return null;
    const rect = canvas.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return null;
    return {
      x: Math.max(0, Math.min(1, (e.clientX - rect.left) / rect.width)),
      y: Math.max(0, Math.min(1, (e.clientY - rect.top) / rect.height)),
    };
  };

  const mapButton = (btn: number): "left" | "right" | "middle" | null => {
    if (btn === 0) return "left";
    if (btn === 1) return "middle";
    if (btn === 2) return "right";
    return null;
  };

  const sendInput = (ev: InputEvent) => {
    if (!tab.sessionId || tab.status !== "connected" || !tab.permissions.allow_input) return;
    onSendInput(tab.sessionId, ev);
  };

  const handlePointerMove = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const now = performance.now();
    const isDirect = tab.transport !== "relay";
    const dragging = e.buttons !== 0;
    const minDelta = isDirect
      ? dragging
        ? dragAssist
          ? 6
          : 10
        : 12
      : dragging
        ? dragAssist
          ? 12
          : 20
        : 30;
    if (now - lastMoveRef.current < minDelta) return;
    lastMoveRef.current = now;
    const pos = toNormalized(e);
    if (pos) {
      sendInput({ kind: "mouse_move", x: pos.x, y: pos.y });
      if (followRemoteCursor && viewMode === "original" && stageRef.current && canvasRef.current) {
        const st = stageRef.current;
        const cv = canvasRef.current;
        const tx = pos.x * cv.width - st.clientWidth / 2;
        const ty = pos.y * cv.height - st.clientHeight / 2;
        st.scrollLeft = Math.max(0, tx);
        st.scrollTop = Math.max(0, ty);
      }
    }
  };

  const handlePointerDown = (e: React.PointerEvent<HTMLCanvasElement>) => {
    canvasRef.current?.focus();
    try {
      e.currentTarget.setPointerCapture(e.pointerId);
    } catch {
      // ignore if capture unavailable
    }
    const pos = toNormalized(e);
    if (pos) sendInput({ kind: "mouse_move", x: pos.x, y: pos.y });
    const button = mapButton(e.button);
    if (button) sendInput({ kind: "mouse_button", button, down: true });
  };

  const handlePointerUp = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const pos = toNormalized(e);
    if (pos) sendInput({ kind: "mouse_move", x: pos.x, y: pos.y });
    const button = mapButton(e.button);
    if (button) sendInput({ kind: "mouse_button", button, down: false });
    try {
      if (e.currentTarget.hasPointerCapture(e.pointerId)) {
        e.currentTarget.releasePointerCapture(e.pointerId);
      }
    } catch {
      // ignore
    }
  };

  const handleWheel = (e: React.WheelEvent<HTMLCanvasElement>) => {
    e.preventDefault();
    const dy = e.deltaY > 0 ? -120 : e.deltaY < 0 ? 120 : 0;
    const dx = e.deltaX > 0 ? 120 : e.deltaX < 0 ? -120 : 0;
    if (dx !== 0 || dy !== 0) sendInput({ kind: "mouse_wheel", dx, dy });
  };

  const handleKeyDown = (e: React.KeyboardEvent<HTMLCanvasElement>) => {
    if (!tab.sessionId || tab.status !== "connected" || !tab.permissions.allow_input) return;
    e.preventDefault();
    sendInput({ kind: "key", code: e.code, down: true });
  };

  const handleKeyUp = (e: React.KeyboardEvent<HTMLCanvasElement>) => {
    if (!tab.sessionId || tab.status !== "connected" || !tab.permissions.allow_input) return;
    e.preventDefault();
    sendInput({ kind: "key", code: e.code, down: false });
  };

  const handleBlur = () => {
    if (tab.sessionId && tab.status === "connected") {
      sendInput({ kind: "release_all_keys" });
    }
  };

  const handleSendClipboard = async () => {
    if (!tab.sessionId || !tab.permissions.allow_clipboard) return;
    try {
      const text = await navigator.clipboard.readText();
      if (text) await api.syncClipboard(tab.sessionId, text);
    } catch {
      // clipboard denied
    }
  };

  const handleFullscreen = () => {
    if (!document.fullscreenElement) {
      void containerRef.current?.requestFullscreen();
    } else {
      void document.exitFullscreen();
    }
  };

  const handleToggleAdaptResolution = (next: boolean) => {
    setAdaptResolution(next);
    if (!tab.sessionId || tab.status !== "connected") return;
    const st = stageRef.current;
    const w = Math.max(800, Math.floor(st?.clientWidth || window.innerWidth));
    const h = Math.max(600, Math.floor(st?.clientHeight || window.innerHeight));
    void api.adaptRemoteResolution(tab.sessionId, w, h, !next);
  };

  const handleToggleAutoDetectLink = (next: boolean) => {
    setAutoDetectLink(next);
    if (!tab.sessionId || tab.status !== "connected") return;
    void api.setAutoDetectLink(tab.sessionId, next);
  };

  const qualityLabel =
    tab.quality === "auto"
      ? "Otomatik"
      : tab.quality === "ultra"
        ? "Orijinal"
        : tab.quality === "high"
          ? "Yüksek"
          : tab.quality === "balanced"
            ? "Eşitlendi"
            : "Hızlı";

  return (
    <div ref={containerRef} className="flex-1 flex flex-col min-h-0 bg-black relative">
      {/* Slim remote session toolbar */}
      <div className="h-9 px-3 bg-slate-900/95 border-b border-slate-800 flex items-center justify-between gap-2 text-xs shrink-0">
        <div className="flex items-center gap-2 min-w-0">
          <span
            className="w-2 h-2 rounded-full lamp shrink-0"
            data-level={
              tab.status === "connected"
                ? "online"
                : tab.status === "connecting"
                  ? "service"
                  : "down"
            }
          />
          <span className="font-semibold text-slate-100 truncate">{tab.title}</span>
          <span className="text-[11px] font-mono text-slate-500 hidden sm:inline truncate">
            {tab.target}
          </span>
          {tab.fingerprint && (
            <span className="text-[10px] font-mono px-1.5 py-0.5 rounded bg-emerald-950/70 text-emerald-300 border border-emerald-800/40 hidden md:inline">
              {tab.fingerprint}
            </span>
          )}
          {tab.status === "connected" && (
            <span className="flex items-center gap-1.5 text-[10px] font-mono shrink-0">
              <span
                className={`px-1.5 py-0.5 rounded font-semibold uppercase ${
                  tab.transport === "lan"
                    ? "bg-emerald-900/60 text-emerald-300"
                    : tab.transport === "p2p"
                      ? "bg-sky-900/60 text-sky-300"
                      : "bg-amber-900/60 text-amber-300"
                }`}
              >
                {tab.transport.toUpperCase()}
              </span>
              <span className="text-emerald-400">{tab.rttMs} ms</span>
              <span className="text-slate-300">{tab.fps.toFixed(0)} FPS</span>
            </span>
          )}
        </div>

        <div className="flex items-center gap-1.5 shrink-0">
          {/* Monitor switcher */}
          {tab.monitors.length > 1 && (
            <div className="flex items-center gap-0.5 mr-1">
              {tab.monitors.map((m) => (
                <button
                  key={m.index}
                  onClick={() => onChangeMonitor(tab.tabId, m.index)}
                  className={`px-2 py-1 rounded text-[11px] flex items-center gap-1 cursor-pointer ${
                    tab.activeMonitor === m.index
                      ? "bg-sky-600 text-white"
                      : "bg-slate-800 text-slate-300 hover:bg-slate-700"
                  }`}
                  title={`${m.name} (${m.width}x${m.height})`}
                >
                  <IconMonitor className="w-3 h-3" />
                  {m.index + 1}
                </button>
              ))}
            </div>
          )}

          {/* AnyDesk-style Display & Quality Monitor Popover */}
          <div ref={menuRef} className="relative">
            <button
              type="button"
              onClick={() => setMenuOpen((o) => !o)}
              title="Görünüm, çözünürlük ve kalite ayarları"
              className={`px-2 py-1 rounded border text-[11px] flex items-center gap-1.5 cursor-pointer transition-colors ${
                menuOpen
                  ? "bg-sky-600/25 border-sky-400/60 text-sky-200"
                  : "bg-slate-800 border-slate-700 text-slate-200 hover:bg-slate-700"
              }`}
            >
              <IconMonitor className="w-3.5 h-3.5 text-sky-300" />
              <span className="hidden sm:inline">{qualityLabel}</span>
            </button>

            {menuOpen && (
              <div className="absolute right-0 top-[calc(100%+6px)] z-50 w-64 rounded-xl bg-slate-900/98 border border-slate-700/90 shadow-2xl p-2 text-xs text-slate-200 backdrop-blur-md">
                {/* Görünüm */}
                <div className="px-2 pt-1 pb-1 text-[10px] font-semibold uppercase tracking-wider text-slate-500">
                  Görünüm
                </div>
                <button
                  type="button"
                  onClick={() => {
                    handleFullscreen();
                    setMenuOpen(false);
                  }}
                  className="w-full px-2 py-1.5 rounded-lg hover:bg-white/[0.07] flex items-center justify-between gap-2 text-left cursor-pointer"
                >
                  <span className="flex items-center gap-2">
                    <IconMaximize className="w-3.5 h-3.5 text-slate-400" />
                    <span>Tam ekran modu</span>
                  </span>
                  {isFullscreen && <span className="text-[10px] text-emerald-400">Aktif</span>}
                </button>

                {(
                  [
                    ["original", "Orijinal boyut"],
                    ["shrink", "Küçültüldü"],
                    ["stretch", "Uyarlandı"],
                  ] as Array<[ViewMode, string]>
                ).map(([mode, label]) => (
                  <button
                    key={mode}
                    type="button"
                    onClick={() => setViewMode(mode)}
                    className="w-full px-2 py-1.5 rounded-lg hover:bg-white/[0.07] flex items-center gap-2.5 text-left cursor-pointer"
                  >
                    <span
                      className={`w-3.5 h-3.5 rounded-full border flex items-center justify-center shrink-0 ${
                        viewMode === mode ? "border-sky-400" : "border-slate-500"
                      }`}
                    >
                      {viewMode === mode && <span className="w-1.5 h-1.5 rounded-full bg-sky-400" />}
                    </span>
                    <span>{label}</span>
                  </button>
                ))}

                <label className="w-full px-2 py-1.5 rounded-lg hover:bg-white/[0.07] flex items-center justify-between gap-2 cursor-pointer">
                  <span className="flex items-center gap-2.5">
                    <input
                      type="checkbox"
                      checked={adaptResolution}
                      disabled={tab.status !== "connected"}
                      onChange={(e) => handleToggleAdaptResolution(e.target.checked)}
                      className="setting-check"
                    />
                    <span className={tab.status !== "connected" ? "text-slate-500" : ""}>
                      Çözünürlüğü uyarla
                    </span>
                  </span>
                </label>

                <div className="my-1.5 border-t border-slate-800" />

                {/* Kalite */}
                <div className="px-2 pt-0.5 pb-1 text-[10px] font-semibold uppercase tracking-wider text-slate-500">
                  Kalite
                </div>
                {(
                  [
                    ["auto", "Otomatik (En Yüksek)", "Hıza göre en iyi kalite"],
                    ["ultra", "Orijinaline uygun", "Kayıpsıza yakın (4:4:4)"],
                    ["balanced", "Eşitlendi", "Kalite ve hız dengesi"],
                    ["low_bandwidth", "Hızlı reaksiyon", "En düşük gecikme"],
                  ] as Array<[QualityPreset, string, string]>
                ).map(([preset, label, hint]) => {
                  const selected = tab.quality === preset;
                  return (
                    <button
                      key={preset}
                      type="button"
                      onClick={() => onChangeQuality(tab.tabId, preset)}
                      className="w-full px-2 py-1.5 rounded-lg hover:bg-white/[0.07] flex items-center gap-2.5 text-left cursor-pointer"
                    >
                      <span
                        className={`w-3.5 h-3.5 rounded-full border flex items-center justify-center shrink-0 ${
                          selected ? "border-sky-400" : "border-slate-500"
                        }`}
                      >
                        {selected && <span className="w-1.5 h-1.5 rounded-full bg-sky-400" />}
                      </span>
                      <span className="min-w-0">
                        <span className="block leading-tight">{label}</span>
                        <span className="block text-[10px] text-slate-500 leading-tight">
                          {hint}
                        </span>
                      </span>
                    </button>
                  );
                })}

                <label className="w-full px-2 py-1.5 mt-0.5 rounded-lg hover:bg-white/[0.07] flex items-center gap-2.5 cursor-pointer">
                  <input
                    type="checkbox"
                    checked={autoDetectLink}
                    onChange={(e) => handleToggleAutoDetectLink(e.target.checked)}
                    className="setting-check"
                  />
                  <span>Bağlantı tipini algıla</span>
                </label>

                <div className="my-1.5 border-t border-slate-800" />

                {/* İmleç & Kontrol */}
                <label className="w-full px-2 py-1.5 rounded-lg hover:bg-white/[0.07] flex items-center gap-2.5 cursor-pointer">
                  <input
                    type="checkbox"
                    checked={showRemoteCursor}
                    onChange={(e) => setShowRemoteCursor(e.target.checked)}
                    className="setting-check"
                  />
                  <span>Diğer fare imlecini göster</span>
                </label>
                <label className="w-full px-2 py-1.5 rounded-lg hover:bg-white/[0.07] flex items-center gap-2.5 cursor-pointer">
                  <input
                    type="checkbox"
                    checked={followRemoteCursor}
                    onChange={(e) => setFollowRemoteCursor(e.target.checked)}
                    className="setting-check"
                  />
                  <span>Uzaktan imleci takip et</span>
                </label>
                <label className="w-full px-2 py-1.5 rounded-lg hover:bg-white/[0.07] flex items-center gap-2.5 cursor-pointer">
                  <input
                    type="checkbox"
                    checked={dragAssist}
                    onChange={(e) => setDragAssist(e.target.checked)}
                    className="setting-check"
                  />
                  <span>Pencere taşıma yardımı</span>
                </label>
              </div>
            )}
          </div>

          <button
            onClick={() => sendInput({ kind: "send_sas" })}
            disabled={!tab.permissions.allow_input || tab.status !== "connected"}
            className="px-2 py-1 rounded bg-slate-800 hover:bg-slate-700 text-slate-200 border border-slate-700 text-[10.5px] font-mono disabled:opacity-40 cursor-pointer"
            title="Kilit ekranını uyandır (Ctrl+Alt+Del)"
          >
            Ctrl+Alt+Del
          </button>

          <button
            onClick={handleSendClipboard}
            disabled={!tab.permissions.allow_clipboard || tab.status !== "connected"}
            className="p-1.5 rounded hover:bg-slate-800 text-slate-300 disabled:opacity-40 cursor-pointer"
            title={t.clipboard}
          >
            <IconClipboard className="w-3.5 h-3.5" />
          </button>

          <button
            onClick={handleFullscreen}
            className="p-1.5 rounded hover:bg-slate-800 text-slate-300 cursor-pointer"
            title={t.fullscreen}
          >
            <IconMaximize className="w-3.5 h-3.5" />
          </button>

          {tab.status !== "connected" && tab.status !== "connecting" && (
            <button
              onClick={() => onReconnect(tab)}
              className="px-2 py-1 rounded bg-sky-600 hover:bg-sky-500 text-white flex items-center gap-1 cursor-pointer"
            >
              <IconRefresh className="w-3 h-3" />
              {t.reconnect}
            </button>
          )}

          <button
            onClick={() => onDisconnect(tab.tabId)}
            className="px-2 py-1 rounded bg-red-900/60 hover:bg-red-700 text-red-100 flex items-center gap-1 cursor-pointer"
            title={t.disconnect}
          >
            <IconX className="w-3 h-3" />
            <span className="hidden sm:inline">{t.disconnect}</span>
          </button>
        </div>
      </div>

      {/* Canvas stage */}
      <div
        ref={stageRef}
        className={`flex-1 flex bg-slate-950 relative ${
          viewMode === "original"
            ? "overflow-auto items-start justify-start"
            : "overflow-hidden items-center justify-center"
        }`}
      >
        <canvas
          ref={canvasRef}
          tabIndex={0}
          onPointerMove={handlePointerMove}
          onPointerDown={handlePointerDown}
          onPointerUp={handlePointerUp}
          onPointerCancel={handlePointerUp}
          onWheel={handleWheel}
          onKeyDown={handleKeyDown}
          onKeyUp={handleKeyUp}
          onBlur={handleBlur}
          onContextMenu={(e) => e.preventDefault()}
          style={{ cursor: showRemoteCursor ? tab.cursor || "default" : "default" }}
          className={`outline-none touch-none select-none shrink-0 ${
            tab.status === "connected" ? "block" : "hidden"
          }`}
        />

        {tab.status === "connecting" && (
          <div className="flex flex-col items-center gap-3 text-slate-300">
            <div className="w-8 h-8 rounded-full border-2 border-sky-400 border-t-transparent animate-spin" />
            <div className="text-sm font-medium">{tab.target} cihazına bağlanılıyor...</div>
            <div className="text-xs text-slate-500">
              P2P/DHT çözümleme ve karşı tarafın onayı bekleniyor
            </div>
          </div>
        )}

        {(tab.status === "error" || tab.status === "closed") && (
          <div className="max-w-md text-center space-y-3 p-6 bg-slate-900 border border-slate-800 rounded-xl">
            <div className="text-sm font-semibold text-red-300">
              {tab.status === "error" ? "Bağlantı Kurulamadı" : "Oturum Kapandı"}
            </div>
            <div className="text-xs text-slate-400 leading-relaxed">
              {tab.errorMessage || "Uzak oturum sonlandırıldı."}
            </div>
            <div className="flex items-center justify-center gap-2 pt-2">
              <button
                onClick={() => onReconnect(tab)}
                className="px-4 py-1.5 rounded bg-sky-600 hover:bg-sky-500 text-white text-xs font-medium cursor-pointer"
              >
                {t.reconnect}
              </button>
              <button
                onClick={() => onDisconnect(tab.tabId)}
                className="px-4 py-1.5 rounded bg-slate-800 hover:bg-slate-700 text-slate-200 text-xs cursor-pointer"
              >
                Kapat
              </button>
            </div>
          </div>
        )}
      </div>
    </div>
  );
};
