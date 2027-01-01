import React, { useEffect, useRef } from "react";
import type { InputEvent, QualityPreset, RemoteTab } from "../types";
import { api } from "../api";
import { dict } from "../i18n";
import { IconClipboard, IconMaximize, IconMonitor, IconRefresh, IconX } from "./Icons";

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
  const lastMoveRef = useRef<number>(0);

  useEffect(() => {
    const canvas = canvasRef.current;
    const stage = stageRef.current;
    registerCanvas(tab.tabId, canvas);

    const fitCanvas = () => {
      if (!stage || !canvas || canvas.width <= 0 || canvas.height <= 0) return;
      const sw = stage.clientWidth;
      const sh = stage.clientHeight;
      if (sw <= 0 || sh <= 0) return;
      const scale = Math.min(sw / canvas.width, sh / canvas.height);
      canvas.style.width = `${Math.max(1, Math.floor(canvas.width * scale))}px`;
      canvas.style.height = `${Math.max(1, Math.floor(canvas.height * scale))}px`;
    };

    fitCanvas();
    const ro = stage ? new ResizeObserver(fitCanvas) : null;
    if (ro && stage) ro.observe(stage);
    canvas?.addEventListener("myl-resize", fitCanvas);

    return () => {
      ro?.disconnect();
      canvas?.removeEventListener("myl-resize", fitCanvas);
      registerCanvas(tab.tabId, null);
    };
  }, [tab.tabId, tab.status, registerCanvas]);

  const toNormalized = (e: React.PointerEvent<HTMLCanvasElement> | React.MouseEvent<HTMLCanvasElement>) => {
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
    const minDelta = isDirect ? (e.buttons !== 0 ? 8 : 12) : e.buttons !== 0 ? 16 : 32;
    if (now - lastMoveRef.current < minDelta) return;
    lastMoveRef.current = now;
    const pos = toNormalized(e);
    if (pos) sendInput({ kind: "mouse_move", x: pos.x, y: pos.y });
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

          {/* Quality preset */}
          <select
            value={tab.quality}
            onChange={(e) => onChangeQuality(tab.tabId, e.target.value as QualityPreset)}
            className="bg-slate-800 border border-slate-700 rounded px-2 py-1 text-[11px] text-slate-200 focus:outline-none focus:border-sky-400 cursor-pointer"
            title={t.quality}
          >
            <option value="auto">{t.qAuto}</option>
            <option value="ultra">{t.qUltra}</option>
            <option value="high">{t.qHigh}</option>
            <option value="balanced">{t.qBalanced}</option>
            <option value="low_bandwidth">{t.qLow}</option>
          </select>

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
        className="flex-1 flex items-center justify-center overflow-hidden bg-slate-950 relative"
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
          style={{ cursor: tab.cursor || "default" }}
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
