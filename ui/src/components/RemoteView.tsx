import React, { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import type {
  FileTransferAckEvent,
  FileTransferProgressEvent,
  InputEvent,
  QualityPreset,
  RemoteActionResultEvent,
  RemoteTab,
} from "../types";
import { api } from "../api";
import { dict } from "../i18n";
import {
  IconBolt,
  IconCamera,
  IconClipboard,
  IconMaximize,
  IconMonitor,
  IconPower,
  IconRecord,
  IconRefresh,
  IconSwitch,
  IconTerminal,
  IconX,
} from "./Icons";

type ViewMode = "original" | "shrink" | "stretch";

interface Props {
  tab: RemoteTab;
  lang: string;
  clipboardFileTransfer: boolean;
  registerCanvas: (tabId: string, canvas: HTMLCanvasElement | null) => void;
  onSendInput: (sessionId: string, ev: InputEvent) => void;
  onChangeMonitor: (tabId: string, index: number) => void;
  onChangeQuality: (tabId: string, preset: QualityPreset) => void;
  onReconnect: (tab: RemoteTab) => void;
  onDisconnect: (tabId: string) => void;
}

function arrayBufferToBase64(buffer: ArrayBuffer): string {
  const bytes = new Uint8Array(buffer);
  const chunkSize = 0x8000;
  let binary = "";
  for (let i = 0; i < bytes.length; i += chunkSize) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunkSize));
  }
  return btoa(binary);
}

function formatBytesShort(b: number): string {
  if (b < 1024) return `${b} B`;
  if (b < 1024 * 1024) return `${(b / 1024).toFixed(1)} KB`;
  return `${(b / (1024 * 1024)).toFixed(1)} MB`;
}

function pickRecordingMime(): { mime: string; ext: "mp4" | "webm" } {
  const isSafari = /^((?!chrome|android|edg).)*safari/i.test(navigator.userAgent);
  const candidates: Array<{ mime: string; ext: "mp4" | "webm" }> = isSafari
    ? [
        { mime: "video/mp4;codecs=avc1.42E01E", ext: "mp4" },
        { mime: "video/mp4", ext: "mp4" },
        { mime: "video/webm", ext: "webm" },
      ]
    : [
        { mime: "video/webm;codecs=vp8", ext: "webm" },
        { mime: "video/webm;codecs=vp9", ext: "webm" },
        { mime: "video/webm", ext: "webm" },
        { mime: "video/mp4", ext: "mp4" },
      ];
  for (const c of candidates) {
    if (typeof MediaRecorder !== "undefined" && MediaRecorder.isTypeSupported(c.mime)) {
      return c;
    }
  }
  return isSafari ? { mime: "video/mp4", ext: "mp4" } : { mime: "video/webm", ext: "webm" };
}

export const RemoteView: React.FC<Props> = ({
  tab,
  lang,
  clipboardFileTransfer,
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
  const actionsMenuRef = useRef<HTMLDivElement | null>(null);
  const lastMoveRef = useRef<number>(0);
  const suppressKeyVUpRef = useRef<boolean>(false);
  const recorderRef = useRef<MediaRecorder | null>(null);
  const recIdRef = useRef<string | null>(null);
  const recTimerRef = useRef<ReturnType<typeof setInterval> | null>(null);
  const recStreamRef = useRef<MediaStream | null>(null);
  const recChainRef = useRef<Promise<void>>(Promise.resolve());

  const [menuOpen, setMenuOpen] = useState(false);
  const [actionsOpen, setActionsOpen] = useState(false);
  const [confirmRestart, setConfirmRestart] = useState(false);
  const [recording, setRecording] = useState(false);
  const [recSecs, setRecSecs] = useState(0);
  const [toast, setToast] = useState<{
    message: string;
    tone: "info" | "ok" | "err";
    filePath?: string;
    progress?: number;
  } | null>(null);
  const toastTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const [viewMode, setViewMode] = useState<ViewMode>("shrink");
  const [autoDetectLink, setAutoDetectLink] = useState(true);
  const [showRemoteCursor, setShowRemoteCursor] = useState(true);
  const [followRemoteCursor, setFollowRemoteCursor] = useState(false);
  const [dragAssist, setDragAssist] = useState(true);
  const [isFullscreen, setIsFullscreen] = useState(false);

  const showToast = useCallback(
    (
      message: string,
      tone: "info" | "ok" | "err" = "ok",
      filePath?: string,
      autoHideMs = 4500,
      progress?: number,
    ) => {
      if (toastTimerRef.current) {
        clearTimeout(toastTimerRef.current);
        toastTimerRef.current = null;
      }
      setToast({ message, tone, filePath, progress });
      if (autoHideMs > 0) {
        toastTimerRef.current = setTimeout(() => setToast(null), autoHideMs);
      }
    },
    [],
  );

  // Stop recording timer & auto-finalize recording on unmount.
  useEffect(() => {
    if (!recording) {
      setRecSecs(0);
      return;
    }
    const id = setInterval(() => setRecSecs((s) => s + 1), 1000);
    return () => clearInterval(id);
  }, [recording]);

  const stopRecording = useCallback(async () => {
    if (recTimerRef.current) {
      clearInterval(recTimerRef.current);
      recTimerRef.current = null;
    }
    const rec = recorderRef.current;
    const recId = recIdRef.current;
    const stream = recStreamRef.current;
    recorderRef.current = null;
    recIdRef.current = null;
    recStreamRef.current = null;
    setRecording(false);
    if (rec && rec.state !== "inactive") {
      await new Promise<void>((resolve) => {
        rec.addEventListener("stop", () => resolve(), { once: true });
        try {
          rec.requestData();
        } catch {
          // ignore
        }
        try {
          rec.stop();
        } catch {
          resolve();
        }
      });
    }
    if (stream) {
      for (const track of stream.getTracks()) {
        try {
          track.stop();
        } catch {
          // ignore
        }
      }
    }
    await recChainRef.current;
    if (recId) {
      try {
        const savedPath = await api.finishRecordingFile(recId);
        showToast(
          "Ekran kaydı Resimler\\MYL AI DESK klasörüne kaydedildi.",
          "ok",
          savedPath,
          8000,
        );
      } catch (e) {
        showToast(`Kayıt sonlandırılamadı: ${String(e)}`, "err", undefined, 5000);
      }
    }
  }, [showToast]);

  const startRecording = useCallback(async () => {
    const canvas = canvasRef.current;
    if (!canvas || tab.status !== "connected") return;
    if (canvas.width <= 0 || canvas.height <= 0) {
      showToast("Henüz kaydedilecek ekran görüntüsü yok.", "err");
      return;
    }
    if (typeof MediaRecorder === "undefined") {
      showToast("Bu tarayıcıda ekran kaydı desteklenmiyor.", "err");
      return;
    }
    try {
      const recCanvas = document.createElement("canvas");
      recCanvas.width = canvas.width;
      recCanvas.height = canvas.height;
      if (!("captureStream" in recCanvas)) {
        showToast("Bu tarayıcıda ekran kaydı desteklenmiyor.", "err");
        return;
      }
      const recCtx = recCanvas.getContext("2d");
      if (!recCtx) {
        throw new Error("Kayıt tuvali oluşturulamadı.");
      }
      recCtx.drawImage(canvas, 0, 0);

      const { mime, ext } = pickRecordingMime();
      const started = await api.startRecordingFile(tab.title || tab.target, ext);
      const stream = recCanvas.captureStream(25);
      recStreamRef.current = stream;

      let recorder: MediaRecorder;
      try {
        recorder = new MediaRecorder(stream, {
          mimeType: mime,
          videoBitsPerSecond: 3_500_000,
        });
      } catch {
        recorder = new MediaRecorder(stream);
      }
      recIdRef.current = started.recording_id;
      recChainRef.current = Promise.resolve();

      recorder.ondataavailable = (ev) => {
        if (!ev.data || ev.data.size === 0 || !recIdRef.current) return;
        const targetId = recIdRef.current;
        const blob = ev.data;
        recChainRef.current = recChainRef.current.then(async () => {
          try {
            const buf = await blob.arrayBuffer();
            await api.appendRecordingChunk(targetId, arrayBufferToBase64(buf));
          } catch {
            // ignore chunk failure on closed recorder
          }
        });
      };

      recTimerRef.current = setInterval(() => {
        const src = canvasRef.current;
        if (!src || src.width <= 0 || src.height <= 0) return;
        if (recCanvas.width !== src.width || recCanvas.height !== src.height) {
          recCanvas.width = src.width;
          recCanvas.height = src.height;
        }
        recCtx.drawImage(src, 0, 0);
      }, 40);

      recorder.start(500);
      recorderRef.current = recorder;
      setRecording(true);
      showToast(
        `Ekran kaydı başladı (${ext.toUpperCase()}). Durdurmak için kırmızı REC butonuna basın.`,
        "info",
        undefined,
        3500,
      );
    } catch (e) {
      if (recTimerRef.current) {
        clearInterval(recTimerRef.current);
        recTimerRef.current = null;
      }
      if (recStreamRef.current) {
        for (const track of recStreamRef.current.getTracks()) {
          try {
            track.stop();
          } catch {
            // ignore
          }
        }
        recStreamRef.current = null;
      }
      showToast(`Ekran kaydı başlatılamadı: ${String(e)}`, "err", undefined, 5000);
    }
  }, [tab.status, tab.title, tab.target, showToast]);

  useEffect(() => {
    return () => {
      if (toastTimerRef.current) clearTimeout(toastTimerRef.current);
      if (recorderRef.current || recIdRef.current) {
        void stopRecording();
      }
    };
  }, [stopRecording]);

  // Listen for clipboard file transfer progress & host acknowledgement.
  useEffect(() => {
    if (!tab.sessionId) return;
    const sid = tab.sessionId;
    const unsubs: Array<() => void> = [];
    void listen<FileTransferProgressEvent>("file-transfer-progress", (ev) => {
      if (ev.payload.session_id !== sid) return;
      if (ev.payload.error) {
        showToast(`Dosya aktarım hatası: ${ev.payload.error}`, "err", undefined, 6000);
        return;
      }
      const pct =
        ev.payload.total_bytes > 0
          ? Math.min(100, Math.round((ev.payload.sent_bytes * 100) / ev.payload.total_bytes))
          : 100;
      showToast(
        ev.payload.done
          ? `Aktarıldı: ${ev.payload.filename} (${formatBytesShort(ev.payload.total_bytes)})`
          : `Gönderiliyor: ${ev.payload.filename} (%${pct})`,
        ev.payload.done ? "ok" : "info",
        undefined,
        ev.payload.done ? 3500 : 0,
        ev.payload.done ? undefined : pct,
      );
    }).then((u) => unsubs.push(u));
    void listen<FileTransferAckEvent>("file-transfer-ack", (ev) => {
      if (ev.payload.session_id !== sid) return;
      showToast(
        ev.payload.ok ? ev.payload.message : `Aktarım reddedildi: ${ev.payload.message}`,
        ev.payload.ok ? "ok" : "err",
        undefined,
        4500,
      );
    }).then((u) => unsubs.push(u));
    void listen<RemoteActionResultEvent>("remote-action-result", (ev) => {
      if (ev.payload.session_id !== sid) return;
      showToast(
        ev.payload.message,
        ev.payload.ok ? "ok" : "err",
        undefined,
        ev.payload.ok ? 4000 : 8000,
      );
    }).then((u) => unsubs.push(u));
    return () => {
      for (const u of unsubs) u();
    };
  }, [tab.sessionId, showToast]);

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
    if (viewMode === "stretch") {
      canvas.style.width = `${sw}px`;
      canvas.style.height = `${sh}px`;
      return;
    }
    const scale = Math.min(1, sw / canvas.width, sh / canvas.height);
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
    window.addEventListener("resize", fitCanvas);
    canvas?.addEventListener("myl-resize", fitCanvas);

    return () => {
      ro?.disconnect();
      window.removeEventListener("resize", fitCanvas);
      canvas?.removeEventListener("myl-resize", fitCanvas);
      registerCanvas(tab.tabId, null);
    };
  }, [tab.tabId, tab.status, registerCanvas, fitCanvas]);

  // Close display / actions popovers on outside click or Escape.
  useEffect(() => {
    if (!menuOpen && !actionsOpen) return;
    const onDocDown = (e: MouseEvent) => {
      if (menuRef.current && !menuRef.current.contains(e.target as Node)) {
        setMenuOpen(false);
      }
      if (actionsMenuRef.current && !actionsMenuRef.current.contains(e.target as Node)) {
        setActionsOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setMenuOpen(false);
        setActionsOpen(false);
      }
    };
    document.addEventListener("mousedown", onDocDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDocDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [menuOpen, actionsOpen]);

  useEffect(() => {
    const onFs = () => {
      setIsFullscreen(Boolean(document.fullscreenElement));
      fitCanvas();
      requestAnimationFrame(() => fitCanvas());
    };
    document.addEventListener("fullscreenchange", onFs);
    return () => document.removeEventListener("fullscreenchange", onFs);
  }, [fitCanvas]);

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
    if (
      clipboardFileTransfer &&
      tab.permissions.allow_clipboard &&
      (e.ctrlKey || e.metaKey) &&
      (e.code === "KeyC" || e.code === "KeyX") &&
      !e.repeat
    ) {
      void api.markRemoteClipboardActive(tab.sessionId).catch(() => {});
    }
    if (
      clipboardFileTransfer &&
      tab.permissions.allow_clipboard &&
      (e.ctrlKey || e.metaKey) &&
      e.code === "KeyV" &&
      !e.repeat
    ) {
      const sid = tab.sessionId;
      suppressKeyVUpRef.current = true;
      void api
        .syncClipboardFiles(sid, true, false)
        .then((res) => {
          if (!res.has_files || res.already_synced) {
            suppressKeyVUpRef.current = false;
            onSendInput(sid, { kind: "key", code: "KeyV", down: true });
          }
          // When transferring new files, host auto-pastes once the transfer finishes!
        })
        .catch(() => {
          suppressKeyVUpRef.current = false;
          onSendInput(sid, { kind: "key", code: "KeyV", down: true });
        });
      return;
    }
    sendInput({ kind: "key", code: e.code, down: true });
  };

  const handleKeyUp = (e: React.KeyboardEvent<HTMLCanvasElement>) => {
    if (!tab.sessionId || tab.status !== "connected" || !tab.permissions.allow_input) return;
    e.preventDefault();
    if (e.code === "KeyV" && suppressKeyVUpRef.current) {
      suppressKeyVUpRef.current = false;
      return;
    }
    sendInput({ kind: "key", code: e.code, down: false });
  };

  const handleBlur = () => {
    if (tab.sessionId && tab.status === "connected") {
      sendInput({ kind: "release_all_keys" });
    }
  };

  const handlePasteClipboardFiles = async () => {
    if (!tab.sessionId || tab.status !== "connected" || !tab.permissions.allow_clipboard) return;
    try {
      const res = await api.syncClipboardFiles(tab.sessionId, true, true);
      if (!res.has_files) {
        showToast("Yerel panoda kopyalanmış bir dosya bulunamadı.", "info", undefined, 3500);
      } else if (res.already_synced) {
        sendInput({ kind: "key", code: "ControlLeft", down: true });
        sendInput({ kind: "key", code: "KeyV", down: true });
        sendInput({ kind: "key", code: "KeyV", down: false });
        sendInput({ kind: "key", code: "ControlLeft", down: false });
      }
    } catch (e) {
      showToast(`Dosya aktarımı başlatılamadı: ${String(e)}`, "err", undefined, 5000);
    }
  };

  const handleSendClipboard = async () => {
    if (!tab.sessionId || !tab.permissions.allow_clipboard) return;
    if (clipboardFileTransfer) {
      try {
        const res = await api.syncClipboardFiles(tab.sessionId, true, true);
        if (res.has_files) {
          if (res.already_synced) {
            sendInput({ kind: "key", code: "ControlLeft", down: true });
            sendInput({ kind: "key", code: "KeyV", down: true });
            sendInput({ kind: "key", code: "KeyV", down: false });
            sendInput({ kind: "key", code: "ControlLeft", down: false });
          }
          return;
        }
      } catch {
        // fall through to text clipboard
      }
    }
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

  const handleTakeScreenshot = async () => {
    const canvas = canvasRef.current;
    if (!canvas || canvas.width <= 0 || canvas.height <= 0) {
      showToast("Henüz yakalanacak ekran görüntüsü yok.", "err");
      return;
    }
    try {
      const dataUrl = canvas.toDataURL("image/png");
      const b64 = dataUrl.split(",")[1] || "";
      const savedPath = await api.saveRemoteScreenshot(tab.title || tab.target, b64);
      showToast(
        "Ekran resmi Resimler\\MYL AI DESK klasörüne kaydedildi.",
        "ok",
        savedPath,
        8000,
      );
    } catch (e) {
      showToast(`Ekran resmi kaydedilemedi: ${String(e)}`, "err", undefined, 5000);
    }
  };

  const handleSwitchSides = async () => {
    if (!tab.sessionId || tab.status !== "connected") return;
    try {
      await api.requestSwitchSides(tab.sessionId, tab.hostId || tab.target);
      showToast("Erişim yönü değiştirme isteği karşı tarafa gönderildi.", "info", undefined, 5000);
    } catch (e) {
      showToast(`İstek gönderilemedi: ${String(e)}`, "err", undefined, 5000);
    }
  };

  const handleConfirmRestart = async () => {
    setConfirmRestart(false);
    if (!tab.sessionId || tab.status !== "connected") return;
    try {
      await api.restartRemoteHost(tab.sessionId);
      showToast("Yeniden başlatma komutu gönderildi.", "info", undefined, 6000);
    } catch (e) {
      showToast(`Komut gönderilemedi: ${String(e)}`, "err", undefined, 5000);
    }
  };

  const recTimerText = `${String(Math.floor(recSecs / 60)).padStart(2, "0")}:${String(
    recSecs % 60,
  ).padStart(2, "0")}`;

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
                    ["stretch", "Uyarla"],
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

          {/* Live Recording Pill */}
          {recording && (
            <button
              type="button"
              onClick={() => void stopRecording()}
              className="px-2 py-1 rounded bg-red-600/90 hover:bg-red-500 text-white text-[10.5px] font-mono font-semibold flex items-center gap-1.5 cursor-pointer animate-pulse"
              title="Ekran kaydını durdur ve kaydet"
            >
              <span className="w-2 h-2 rounded-full bg-white" />
              REC {recTimerText}
            </button>
          )}

          {/* AnyDesk-style Actions Dropdown (⚡ Eylemler) */}
          <div ref={actionsMenuRef} className="relative">
            <button
              type="button"
              onClick={() => {
                setMenuOpen(false);
                setActionsOpen((o) => !o);
              }}
              disabled={tab.status !== "connected"}
              title="Eylemler (Yön değiştir, Ctrl+Alt+Del, Ekran resmi, Kayıt, Yeniden başlat)"
              className={`px-2 py-1 rounded border text-[11px] flex items-center gap-1 cursor-pointer transition-colors disabled:opacity-40 ${
                actionsOpen
                  ? "bg-amber-500/20 border-amber-400/60 text-amber-200"
                  : "bg-slate-800 border-slate-700 text-slate-200 hover:bg-slate-700"
              }`}
            >
              <IconBolt className="w-3.5 h-3.5 text-amber-300" />
              <span className="hidden md:inline">Eylemler</span>
            </button>

            {actionsOpen && (
              <div className="absolute right-0 top-[calc(100%+6px)] z-50 w-60 rounded-xl bg-slate-900/98 border border-slate-700/90 shadow-2xl p-1.5 text-xs text-slate-200 backdrop-blur-md">
                <div className="px-2.5 pt-1 pb-1 text-[10px] font-semibold uppercase tracking-wider text-slate-500">
                  Eylemler
                </div>

                <button
                  type="button"
                  onClick={() => {
                    setActionsOpen(false);
                    void handleSwitchSides();
                  }}
                  className="w-full px-2.5 py-2 rounded-lg hover:bg-white/[0.08] flex items-center gap-2.5 text-left cursor-pointer"
                >
                  <IconSwitch className="w-4 h-4 text-sky-400 shrink-0" />
                  <span>Erişim yönünü değiştir</span>
                </button>

                <button
                  type="button"
                  disabled={!tab.permissions.allow_input}
                  onClick={() => {
                    setActionsOpen(false);
                    sendInput({ kind: "send_sas" });
                    showToast("Ctrl + Alt + Delete sinyali gönderildi.", "info", undefined, 2500);
                  }}
                  className="w-full px-2.5 py-2 rounded-lg hover:bg-white/[0.08] flex items-center gap-2.5 text-left cursor-pointer disabled:opacity-40"
                >
                  <IconTerminal className="w-4 h-4 text-cyan-300 shrink-0" />
                  <span>Ctrl + Alt + Delete</span>
                </button>

                <button
                  type="button"
                  disabled={!tab.permissions.allow_clipboard}
                  onClick={() => {
                    setActionsOpen(false);
                    void handlePasteClipboardFiles();
                  }}
                  className="w-full px-2.5 py-2 rounded-lg hover:bg-white/[0.08] flex items-center gap-2.5 text-left cursor-pointer disabled:opacity-40"
                >
                  <IconClipboard className="w-4 h-4 text-sky-300 shrink-0" />
                  <span>Panodaki Dosyayı Yapıştır (Ctrl+V)</span>
                </button>

                <button
                  type="button"
                  onClick={() => {
                    setActionsOpen(false);
                    void handleTakeScreenshot();
                  }}
                  className="w-full px-2.5 py-2 rounded-lg hover:bg-white/[0.08] flex items-center gap-2.5 text-left cursor-pointer"
                >
                  <IconCamera className="w-4 h-4 text-emerald-400 shrink-0" />
                  <span>Ekran resmi oluştur</span>
                </button>

                <button
                  type="button"
                  onClick={() => {
                    setActionsOpen(false);
                    if (recording) {
                      void stopRecording();
                    } else {
                      void startRecording();
                    }
                  }}
                  className="w-full px-2.5 py-2 rounded-lg hover:bg-white/[0.08] flex items-center gap-2.5 text-left cursor-pointer"
                >
                  <IconRecord
                    active={recording}
                    className={`w-4 h-4 shrink-0 ${recording ? "text-red-400" : "text-rose-400"}`}
                  />
                  <span>{recording ? "Ekran kaydını durdur" : "Ekran kaydı başlat"}</span>
                </button>

                <div className="my-1 border-t border-slate-800" />

                <button
                  type="button"
                  disabled={!tab.permissions.allow_input}
                  onClick={() => {
                    setActionsOpen(false);
                    setConfirmRestart(true);
                  }}
                  className="w-full px-2.5 py-2 rounded-lg hover:bg-red-900/40 text-red-200 flex items-center gap-2.5 text-left cursor-pointer disabled:opacity-40"
                >
                  <IconPower className="w-4 h-4 text-red-400 shrink-0" />
                  <span>Bilgisayarı yeniden başlat</span>
                </button>
              </div>
            )}
          </div>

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

        {/* Restart Confirmation Overlay */}
        {confirmRestart && (
          <div className="absolute inset-0 z-40 bg-black/65 flex items-center justify-center p-4">
            <div className="w-full max-w-sm rounded-xl bg-slate-900 border border-red-500/50 p-5 shadow-2xl space-y-4">
              <div className="flex items-center gap-2.5 text-red-300 font-semibold text-sm">
                <IconPower className="w-5 h-5 text-red-400" />
                <span>Uzak Bilgisayarı Yeniden Başlat</span>
              </div>
              <p className="text-xs text-slate-300 leading-relaxed">
                <strong className="font-mono text-sky-300">{tab.title}</strong> bilgisayarı yeniden
                başlatılsın mı? Mevcut oturum birkaç saniye içinde kesilecektir.
              </p>
              <div className="flex justify-end gap-2">
                <button
                  type="button"
                  onClick={() => setConfirmRestart(false)}
                  className="px-3.5 py-1.5 rounded-lg bg-slate-800 hover:bg-slate-700 text-slate-200 text-xs cursor-pointer"
                >
                  İptal
                </button>
                <button
                  type="button"
                  onClick={() => void handleConfirmRestart()}
                  className="px-3.5 py-1.5 rounded-lg bg-red-600 hover:bg-red-500 text-white text-xs font-semibold cursor-pointer"
                >
                  Yeniden Başlat
                </button>
              </div>
            </div>
          </div>
        )}

        {/* Action & File Transfer Toast */}
        {toast && (
          <div
            className={`absolute bottom-3 right-3 z-30 max-w-xs rounded-xl border px-3.5 py-2.5 shadow-xl text-xs space-y-1.5 backdrop-blur-md ${
              toast.tone === "err"
                ? "bg-red-950/95 border-red-500/50 text-red-100"
                : toast.tone === "ok"
                  ? "bg-emerald-950/95 border-emerald-500/50 text-emerald-100"
                  : "bg-slate-900/95 border-sky-500/50 text-sky-100"
            }`}
          >
            <div className="flex items-start justify-between gap-2">
              <span className="leading-snug">{toast.message}</span>
              <button
                type="button"
                onClick={() => setToast(null)}
                className="text-slate-400 hover:text-white cursor-pointer shrink-0"
              >
                <IconX className="w-3.5 h-3.5" />
              </button>
            </div>
            {typeof toast.progress === "number" && (
              <div className="w-full h-1 rounded-full bg-white/15 overflow-hidden">
                <div
                  className="h-full bg-sky-400 transition-all duration-150"
                  style={{ width: `${toast.progress}%` }}
                />
              </div>
            )}
            {toast.filePath && (
              <button
                type="button"
                onClick={() => void api.openFileLocation(toast.filePath!)}
                className="text-[11px] font-semibold underline text-emerald-300 hover:text-emerald-100 cursor-pointer"
              >
                Klasörü Aç
              </button>
            )}
          </div>
        )}
      </div>
    </div>
  );
};
