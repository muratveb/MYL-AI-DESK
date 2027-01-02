import { useCallback, useEffect, useRef, useState } from "react";
import { Channel } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { api } from "./api";
import type {
  AdminMessage,
  AppSettings,
  BootstrapState,
  ConnectErrorPayload,
  DeviceOnlineStatus,
  HostSessionEvent,
  IncomingRequestPayload,
  InputEvent,
  NetworkPeerView,
  NetworkStatus,
  QualityPreset,
  RemoteTab,
  SavedDevice,
  SessionClosedEvent,
  SessionCursorEvent,
  SessionStatsEvent,
  SwitchSidesEvent,
  UpdateInfo,
  UpdateProgress,
} from "./types";
import { TitleTabBar } from "./components/TitleTabBar";
import { HubView } from "./components/HubView";
import { RemoteView } from "./components/RemoteView";
import { StatusBar } from "./components/StatusBar";
import { getThemeMeta } from "./themes";
import {
  AdminMessageModal,
  AliasModal,
  DeviceModal,
  DiagnosticsModal,
  IdentityMismatchModal,
  IncomingModal,
  InstallModal,
  PasswordPromptModal,
  SettingsModal,
} from "./components/Modals";
import { dict } from "./i18n";

export default function App() {
  const [boot, setBoot] = useState<BootstrapState | null>(null);
  const [tabs, setTabs] = useState<RemoteTab[]>([]);
  const [activeTabId, setActiveTabId] = useState<string>("home");

  const [incoming, setIncoming] = useState<IncomingRequestPayload | null>(null);
  const [hostSession, setHostSession] = useState<HostSessionEvent | null>(null);
  const [showAliasModal, setShowAliasModal] = useState(false);
  const [showSettings, setShowSettings] = useState(false);
  const [showDiagnostics, setShowDiagnostics] = useState(false);
  const [showInstallModal, setShowInstallModal] = useState(false);
  const [adminMessages, setAdminMessages] = useState<AdminMessage[]>([]);
  const [showAdminChat, setShowAdminChat] = useState(false);
  const [peerStatuses, setPeerStatuses] = useState<Record<string, DeviceOnlineStatus>>({});
  const [updateInfo, setUpdateInfo] = useState<UpdateInfo | null>(null);
  const [updateDismissed, setUpdateDismissed] = useState(false);
  const [updatingApp, setUpdatingApp] = useState(false);
  const [updateProgress, setUpdateProgress] = useState<UpdateProgress | null>(null);
  const [updateError, setUpdateError] = useState<string | null>(null);
  const [autoUpdateSecs, setAutoUpdateSecs] = useState<number | null>(null);
  const [autoUpdateCancelledVer, setAutoUpdateCancelledVer] = useState<string | null>(null);
  const [passwordPrompt, setPasswordPrompt] = useState<{
    target: string;
    label: string;
    tone: string;
    error: string | null;
    remember: boolean;
  } | null>(null);
  const [editingDevice, setEditingDevice] = useState<SavedDevice | null | undefined>(undefined);
  const [mismatch, setMismatch] = useState<{
    target: string;
    label: string;
    tone: string;
    password: string | null;
    err: ConnectErrorPayload;
  } | null>(null);

  const quickInputRef = useRef<HTMLInputElement | null>(null);
  const canvasesRef = useRef<Map<string, HTMLCanvasElement>>(new Map());
  const canvasCtxRef = useRef<Map<string, CanvasRenderingContext2D>>(new Map());
  const localWsRef = useRef<Map<string, WebSocket>>(new Map());
  const sessionToTabRef = useRef<Map<string, string>>(new Map());
  const drainingRef = useRef<Map<string, boolean>>(new Map());
  const decodeQueueRef = useRef<
    Map<
      string,
      Array<{
        fullW: number;
        fullH: number;
        dx: number;
        dy: number;
        dw: number;
        dh: number;
        promise: Promise<ImageBitmap | null>;
        cancelled: boolean;
      }>
    >
  >(new Map());

  const sendFastInput = useCallback((sessionId: string, ev: InputEvent) => {
    const ws = localWsRef.current.get(sessionId);
    if (ws && ws.readyState === WebSocket.OPEN) {
      if (ev.kind === "mouse_move") {
        const buf = new ArrayBuffer(9);
        const dv = new DataView(buf);
        dv.setUint8(0, 1);
        dv.setFloat32(1, ev.x, true);
        dv.setFloat32(5, ev.y, true);
        ws.send(buf);
        return;
      }
      if (ev.kind === "mouse_button") {
        const b = ev.button === "left" ? 0 : ev.button === "middle" ? 1 : 2;
        ws.send(new Uint8Array([2, b, ev.down ? 1 : 0]));
        return;
      }
      if (ev.kind === "mouse_wheel") {
        const buf = new ArrayBuffer(9);
        const dv = new DataView(buf);
        dv.setUint8(0, 3);
        dv.setInt32(1, ev.dx, true);
        dv.setInt32(5, ev.dy, true);
        ws.send(buf);
        return;
      }
      if (ev.kind === "key") {
        const enc = new TextEncoder().encode(ev.code);
        const out = new Uint8Array(2 + enc.length);
        out[0] = 4;
        out[1] = ev.down ? 1 : 0;
        out.set(enc, 2);
        ws.send(out);
        return;
      }
      if (ev.kind === "release_all_keys") {
        ws.send(new Uint8Array([5]));
        return;
      }
      if (ev.kind === "send_sas") {
        ws.send(new Uint8Array([6]));
        return;
      }
    }
    void api.sendInput(sessionId, ev);
  }, []);

  const registerCanvas = useCallback((tabId: string, canvas: HTMLCanvasElement | null) => {
    if (canvas) {
      canvasesRef.current.set(tabId, canvas);
    } else {
      canvasesRef.current.delete(tabId);
      canvasCtxRef.current.delete(tabId);
    }
  }, []);

  const refreshBootstrap = useCallback(async () => {
    const st = await api.getBootstrapState();
    setBoot(st);
    return st;
  }, []);

  // Initial load — NO periodic LAN polling! Backend pushes `lan-peers-updated` only on real changes.
  useEffect(() => {
    void refreshBootstrap().then((st) => {
      if (!st.identity.alias && !st.settings.alias_prompt_done) {
        setShowAliasModal(true);
      }
    });
  }, [refreshBootstrap]);

  const triggerAppUpdate = useCallback(async (info: UpdateInfo, isAuto = false) => {
    if (!info.download_url || updatingApp) return;
    try {
      if (isAuto) {
        localStorage.setItem(
          "myl_auto_upd_attempt",
          JSON.stringify({
            from: info.current_version,
            to: info.latest_version,
            ts: Date.now(),
          }),
        );
      } else {
        localStorage.removeItem("myl_auto_upd_attempt");
      }
    } catch {
      // ignore storage errors
    }
    setUpdatingApp(true);
    setUpdateError(null);
    setUpdateProgress({
      stage: "downloading",
      percent: 0,
      message: "Güncelleme başlatılıyor...",
    });
    try {
      await api.installAppUpdate(info.download_url, info.latest_version);
    } catch (e) {
      setUpdateError(String(e));
      setUpdatingApp(false);
      setUpdateProgress(null);
    }
  }, [updatingApp]);

  // Auto-check GitHub / server releases 4s after launch and every 15 minutes.
  useEffect(() => {
    const check = () => {
      void api
        .checkAppUpdate()
        .then((info) => setUpdateInfo(info))
        .catch(() => {});
    };
    const timer = setTimeout(check, 4000);
    const interval = setInterval(check, 15 * 60 * 1000);
    return () => {
      clearTimeout(timer);
      clearInterval(interval);
    };
  }, []);

  // 20-second automatic update countdown when `settings.auto_update` is enabled.
  useEffect(() => {
    const enabled = Boolean(boot?.settings.auto_update);
    const info = updateInfo;
    if (
      !enabled ||
      !info?.update_available ||
      !info.download_url ||
      updatingApp ||
      autoUpdateCancelledVer === info.latest_version
    ) {
      setAutoUpdateSecs(null);
      return;
    }
    // Loop guard: if we already auto-attempted this exact version transition within 30 min
    // and the app restarted on the same old version, stop looping and surface a clear message.
    try {
      const raw = localStorage.getItem("myl_auto_upd_attempt");
      if (raw) {
        const prev = JSON.parse(raw) as { from?: string; to?: string; ts?: number };
        if (
          prev.from === info.current_version &&
          prev.to === info.latest_version &&
          typeof prev.ts === "number" &&
          Date.now() - prev.ts < 30 * 60 * 1000
        ) {
          setAutoUpdateCancelledVer(info.latest_version);
          setUpdateError(
            `v${info.latest_version} otomatik güncellenemedi (tekrar döngüsü durduruldu). 'Şimdi Güncelle' ile manuel deneyebilirsiniz.`,
          );
          setAutoUpdateSecs(null);
          return;
        }
      }
    } catch {
      // ignore storage errors
    }
    setUpdateDismissed(false);
    setAutoUpdateSecs(20);
    let remaining = 20;
    const id = setInterval(() => {
      remaining -= 1;
      if (remaining <= 0) {
        clearInterval(id);
        setAutoUpdateSecs(0);
        void triggerAppUpdate(info, true);
      } else {
        setAutoUpdateSecs(remaining);
      }
    }, 1000);
    return () => clearInterval(id);
  }, [
    boot?.settings.auto_update,
    updateInfo?.update_available,
    updateInfo?.latest_version,
    updateInfo?.download_url,
    updatingApp,
    autoUpdateCancelledVer,
    triggerAppUpdate,
  ]);

  // Refresh online/offline green/red status dots for Favorites & Recent devices while on Home.
  const refreshPeerStatuses = useCallback(async (st?: BootstrapState | null) => {
    const cur = st ?? boot;
    if (!cur) return;
    const set = new Set<string>();
    for (const d of cur.devices) {
      if (d.target.trim()) set.add(d.target.trim());
    }
    for (const r of cur.recent) {
      if (r.device_id) set.add(r.device_id);
      if (r.alias) set.add(r.alias);
      if (r.target.trim()) set.add(r.target.trim());
    }
    const targets = Array.from(set);
    if (targets.length === 0) return;
    try {
      const res = await api.checkPeersOnlineStatus(targets);
      setPeerStatuses(res);
    } catch {
      // ignore offline check failure
    }
  }, [boot]);

  useEffect(() => {
    if (!boot || activeTabId !== "home") return;
    void refreshPeerStatuses(boot);
    const id = setInterval(() => void refreshPeerStatuses(boot), 15000);
    return () => clearInterval(id);
  }, [boot?.devices.length, boot?.recent.length, activeTabId]);

  // Apply theme & look attributes on <html>
  useEffect(() => {
    if (!boot) return;
    const html = document.documentElement;
    const meta = getThemeMeta(boot.settings.theme);
    html.setAttribute("data-mode", meta.mode);
    html.setAttribute("data-theme", meta.id);
    html.setAttribute("data-look", boot.settings.look);
    html.setAttribute("data-fresh", "1");
    if (boot.settings.look === "neon") {
      html.setAttribute("data-glow", "1");
    } else {
      html.removeAttribute("data-glow");
    }
  }, [boot?.settings.theme, boot?.settings.look]);

  // Keyboard shortcut: Ctrl+K focuses Quick Connect
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        setActiveTabId("home");
        setTimeout(() => quickInputRef.current?.focus(), 20);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  // Event-driven listeners pushed from Rust backend
  useEffect(() => {
    const unsubs: Array<() => void> = [];

    void listen<NetworkStatus>("network-status", (ev) => {
      setBoot((prev) => (prev ? { ...prev, network: ev.payload } : prev));
    }).then((u) => unsubs.push(u));

    void listen<NetworkPeerView[]>("lan-peers-updated", (ev) => {
      setBoot((prev) => (prev ? { ...prev, network_peers: ev.payload } : prev));
    }).then((u) => unsubs.push(u));

    void listen<AdminMessage[]>("admin-message", (ev) => {
      const incomingMsgs = Array.isArray(ev.payload) ? ev.payload : [];
      if (incomingMsgs.length === 0) return;
      setAdminMessages((prev) => {
        const seen = new Set(prev.map((m) => m.id));
        const next = [...prev];
        for (const m of incomingMsgs) {
          if (!seen.has(m.id)) {
            seen.add(m.id);
            next.push(m);
          }
        }
        return next;
      });
      setShowAdminChat(true);
    }).then((u) => unsubs.push(u));

    void listen<IncomingRequestPayload>("incoming-request", (ev) => {
      setIncoming(ev.payload);
    }).then((u) => unsubs.push(u));

    void listen<HostSessionEvent>("host-session-status", (ev) => {
      if (ev.payload.active) {
        setHostSession(ev.payload);
      } else {
        setHostSession((prev) =>
          prev?.session_id === ev.payload.session_id ? null : prev,
        );
      }
    }).then((u) => unsubs.push(u));

    void listen<SessionStatsEvent>("session-stats", (ev) => {
      const tabId = sessionToTabRef.current.get(ev.payload.session_id);
      if (!tabId) return;
      setTabs((prev) =>
        prev.map((tab) =>
          tab.tabId === tabId
            ? {
                ...tab,
                rttMs: ev.payload.rtt_ms,
                fps: ev.payload.fps,
                transport: ev.payload.transport,
              }
            : tab,
        ),
      );
    }).then((u) => unsubs.push(u));

    void listen<SessionCursorEvent>("session-cursor", (ev) => {
      const tabId = sessionToTabRef.current.get(ev.payload.session_id);
      if (!tabId) return;
      const nextCursor = ev.payload.cursor || "default";
      setTabs((prev) => {
        const idx = prev.findIndex((tab) => tab.tabId === tabId);
        if (idx === -1 || prev[idx].cursor === nextCursor) return prev;
        const copy = [...prev];
        copy[idx] = { ...copy[idx], cursor: nextCursor };
        return copy;
      });
    }).then((u) => unsubs.push(u));

    void listen<SessionClosedEvent>("session-closed", (ev) => {
      const ws = localWsRef.current.get(ev.payload.session_id);
      if (ws) {
        try {
          ws.close();
        } catch {
          // ignore
        }
        localWsRef.current.delete(ev.payload.session_id);
      }
      const tabId = sessionToTabRef.current.get(ev.payload.session_id);
      if (!tabId) return;
      sessionToTabRef.current.delete(ev.payload.session_id);
      setTabs((prev) =>
        prev.map((tab) =>
          tab.tabId === tabId
            ? {
                ...tab,
                status: "closed",
                errorMessage: ev.payload.reason,
              }
            : tab,
        ),
      );
    }).then((u) => unsubs.push(u));

    void listen<UpdateInfo>("update-available", (ev) => {
      setUpdateInfo(ev.payload);
      setUpdateDismissed(false);
    }).then((u) => unsubs.push(u));

    void listen<UpdateProgress>("update-progress", (ev) => {
      setUpdateProgress(ev.payload);
    }).then((u) => unsubs.push(u));

    void listen<SwitchSidesEvent>("switch-sides-requested", (ev) => {
      const { session_id, target, label } = ev.payload;
      if (session_id) {
        void api.disconnectHostSession(session_id);
        setHostSession((prev) => (prev?.session_id === session_id ? null : prev));
      }
      if (target) {
        void handleConnect(target, label || target, "#38bdf8", null, false);
      }
    }).then((u) => unsubs.push(u));

    void listen("tray-new-connection", () => {
      setActiveTabId("home");
      setTimeout(() => quickInputRef.current?.focus(), 40);
    }).then((u) => unsubs.push(u));

    void listen("tray-disconnect-all", () => {
      sessionToTabRef.current.clear();
      setHostSession(null);
      setTabs((prev) =>
        prev.map((tab) =>
          tab.status === "connected" || tab.status === "connecting"
            ? {
                ...tab,
                status: "closed",
                errorMessage: "Oturum sistem tepsisinden sonlandırıldı.",
              }
            : tab,
        ),
      );
    }).then((u) => unsubs.push(u));

    return () => {
      for (const u of unsubs) u();
    };
  }, []);

  const handleConnect = useCallback(
    async (
      target: string,
      label: string,
      tone = "#38bdf8",
      password: string | null = null,
      trustOverride = false,
      existingTabId?: string,
      manualConsent = false,
      rememberPassword = false,
    ) => {
      const tabId = existingTabId ?? crypto.randomUUID();
      const newTab: RemoteTab = {
        tabId,
        sessionId: null,
        title: label,
        target,
        tone,
        status: "connecting",
        startedAt: Date.now(),
        monitors: [],
        activeMonitor: 0,
        quality: boot?.settings.default_quality ?? "auto",
        permissions: { allow_input: true, allow_clipboard: true },
        fingerprint: "",
        rttMs: 0,
        fps: 0,
        transport: "p2p",
      };

      setTabs((prev) =>
        existingTabId
          ? prev.map((t) => (t.tabId === existingTabId ? newTab : t))
          : [...prev, newTab],
      );
      setActiveTabId(tabId);

      // Parallel pre-decoding ordered paint queue:
      //   codec 1 (full frame): [1][w LE][h LE][jpeg...]
      //   codec 2 (dirty rect / parallel strip): [2][fullW LE][fullH LE][rx LE][ry LE][rw LE][rh LE][jpeg...]
      const drainPaintQueue = async (tabKey: string) => {
        if (drainingRef.current.get(tabKey)) return;
        drainingRef.current.set(tabKey, true);
        try {
          while (true) {
            const q = decodeQueueRef.current.get(tabKey);
            if (!q || q.length === 0) break;
            const job = q.shift()!;
            const bitmap = await job.promise;
            if (!bitmap) continue;
            if (job.cancelled) {
              bitmap.close();
              continue;
            }
            const canvas = canvasesRef.current.get(tabKey);
            if (!canvas) {
              bitmap.close();
              continue;
            }
            if (canvas.width !== job.fullW || canvas.height !== job.fullH) {
              canvas.width = job.fullW;
              canvas.height = job.fullH;
              canvas.dispatchEvent(new Event("myl-resize"));
            }
            let ctx = canvasCtxRef.current.get(tabKey);
            if (!ctx || ctx.canvas !== canvas) {
              ctx =
                canvas.getContext("2d", { alpha: false, desynchronized: true }) ??
                canvas.getContext("2d", { alpha: false }) ??
                undefined;
              if (ctx) {
                canvasCtxRef.current.set(tabKey, ctx);
              }
            }
            if (ctx) {
              ctx.imageSmoothingEnabled = false;
              ctx.drawImage(bitmap, job.dx, job.dy, job.dw, job.dh);
            }
            bitmap.close();
          }
        } finally {
          drainingRef.current.set(tabKey, false);
        }
      };

      const enqueueFrameBuffer = (buf: ArrayBuffer) => {
        if (buf.byteLength < 7) return;
        const view = new DataView(buf);
        const codec = view.getUint8(0);
        const fullW = view.getUint16(1, true);
        const fullH = view.getUint16(3, true);
        let dx = 0;
        let dy = 0;
        let dw = fullW;
        let dh = fullH;
        let jpegOffset = 5;
        if (codec === 2) {
          if (buf.byteLength < 15) return;
          dx = view.getUint16(5, true);
          dy = view.getUint16(7, true);
          dw = view.getUint16(9, true);
          dh = view.getUint16(11, true);
          jpegOffset = 13;
        }
        const blob = new Blob([new Uint8Array(buf, jpegOffset)], { type: "image/jpeg" });
        const job = {
          fullW,
          fullH,
          dx,
          dy,
          dw,
          dh,
          promise: createImageBitmap(blob).catch(() => null),
          cancelled: false,
        };
        let q = decodeQueueRef.current.get(tabId);
        if (!q) {
          q = [];
          decodeQueueRef.current.set(tabId, q);
        }
        if (codec === 1) {
          for (const old of q) old.cancelled = true;
          q.length = 0;
          q.push(job);
        } else {
          if (q.length >= 48) {
            const dropped = q.shift();
            if (dropped) dropped.cancelled = true;
          }
          q.push(job);
        }
        void drainPaintQueue(tabId);
      };

      const channel = new Channel<ArrayBuffer>();
      channel.onmessage = (buf) => {
        if (buf instanceof ArrayBuffer) {
          enqueueFrameBuffer(buf);
        }
      };

      try {
        const started = await api.connectRemote(
          target,
          password,
          trustOverride,
          channel,
          manualConsent,
        );
        if (started.local_ws_url && started.local_ws_token) {
          try {
            const ws = new WebSocket(started.local_ws_url);
            ws.binaryType = "arraybuffer";
            const tok = started.local_ws_token;
            const sid = started.session_id;
            ws.onopen = () => {
              ws.send(JSON.stringify({ token: tok, session_id: sid }));
              localWsRef.current.set(sid, ws);
            };
            ws.onmessage = (ev) => {
              if (ev.data instanceof ArrayBuffer) {
                enqueueFrameBuffer(ev.data);
              }
            };
            ws.onclose = () => {
              if (localWsRef.current.get(sid) === ws) {
                localWsRef.current.delete(sid);
              }
            };
            ws.onerror = () => {
              try {
                ws.close();
              } catch {
                // ignore
              }
            };
          } catch {
            // fallback to Tauri Channel automatically
          }
        }
        if (rememberPassword && password) {
          void api
            .saveDevicePassword(target, started.host_alias || label || started.host_hostname, password)
            .then((devices) => setBoot((prev) => (prev ? { ...prev, devices } : prev)))
            .catch(() => {});
        }
        sessionToTabRef.current.set(started.session_id, tabId);
        if (newTab.quality !== "auto") {
          void api.setSessionQuality(started.session_id, newTab.quality);
        }
        setTabs((prev) =>
          prev.map((t) =>
            t.tabId === tabId
              ? {
                  ...t,
                  sessionId: started.session_id,
                  title: started.host_alias || label || started.host_hostname,
                  hostId: started.host_id,
                  fingerprint: started.fingerprint,
                  monitors: started.monitors,
                  permissions: started.permissions,
                  transport: started.transport,
                  status: "connected",
                  startedAt: Date.now(),
                }
              : t,
          ),
        );
        void refreshBootstrap();
      } catch (rawErr) {
        const err = (rawErr ?? {}) as ConnectErrorPayload;
        if (err.code === "password_required" || err.code === "invalid_password") {
          setTabs((prev) => prev.filter((t) => t.tabId !== tabId));
          setActiveTabId("home");
          setPasswordPrompt({
            target,
            label,
            tone,
            error: err.code === "invalid_password" ? err.message : null,
            remember: rememberPassword,
          });
          return;
        }
        if (err.code === "identity_mismatch") {
          setMismatch({ target, label, tone, password, err });
          setTabs((prev) => prev.filter((t) => t.tabId !== tabId));
          setActiveTabId("home");
          return;
        }
        setTabs((prev) =>
          prev.map((t) =>
            t.tabId === tabId
              ? {
                  ...t,
                  status: "error",
                  errorMessage: err.message || String(rawErr),
                }
              : t,
          ),
        );
      }
    },
    [boot?.settings.default_quality, refreshBootstrap],
  );

  const handleCloseTab = useCallback(
    async (tabId: string) => {
      const tab = tabs.find((t) => t.tabId === tabId);
      if (tab?.sessionId) {
        const ws = localWsRef.current.get(tab.sessionId);
        if (ws) {
          try {
            ws.close();
          } catch {
            // ignore
          }
          localWsRef.current.delete(tab.sessionId);
        }
        sessionToTabRef.current.delete(tab.sessionId);
        void api.disconnectRemote(tab.sessionId);
      }
      setTabs((prev) => prev.filter((t) => t.tabId !== tabId));
      setActiveTabId((cur) => (cur === tabId ? "home" : cur));
    },
    [tabs],
  );

  if (!boot) {
    return (
      <div
        className="h-full text-slate-400 flex items-center justify-center text-sm"
        style={{ background: "var(--surface-canvas)" }}
      >
        MYL AI DESK başlatılıyor...
      </div>
    );
  }

  const t = dict(boot.settings.language);
  const activeTab = tabs.find((tab) => tab.tabId === activeTabId) ?? null;

  return (
    <div
      className="h-full flex flex-col text-slate-100 overflow-hidden"
      style={{
        background: "var(--surface-canvas)",
        border: "1px solid var(--hairline)",
      }}
    >
      {/* Unified Frameless Top Bar + Session Tabs */}
      <TitleTabBar
        lang={boot.settings.language}
        tabs={tabs}
        activeTabId={activeTabId}
        onSelectTab={setActiveTabId}
        onCloseTab={(id) => void handleCloseTab(id)}
        onAddDevice={() => setEditingDevice(null)}
        onOpenSettings={() => setShowSettings(true)}
      />

      {/* Auto-update notification banner */}
      {updateInfo?.update_available && !updateDismissed && (
        <div
          className={`min-h-9 px-4 py-1.5 border-b flex flex-wrap items-center justify-between gap-2 text-xs shrink-0 ${
            autoUpdateSecs !== null && !updatingApp
              ? "bg-amber-950/90 border-amber-500/50 text-amber-100"
              : "bg-sky-950/90 border-sky-500/40 text-sky-100"
          }`}
        >
          <div className="flex items-center gap-2 min-w-0">
            <span
              className={`w-2 h-2 rounded-full shrink-0 ${
                autoUpdateSecs !== null && !updatingApp
                  ? "bg-amber-400 animate-pulse"
                  : "bg-sky-400"
              }`}
            />
            <span>
              {autoUpdateSecs !== null && !updatingApp ? (
                <>
                  Uygulama otomatik güncellenecek (<strong className="font-mono">v{updateInfo.latest_version}</strong>) ·{" "}
                  <strong className="font-mono text-amber-300">{autoUpdateSecs} sn</strong> sonra kapanacak
                </>
              ) : (
                <>
                  Yeni sürüm mevcut: <strong className="font-mono">v{updateInfo.latest_version}</strong>{" "}
                  <span className="text-sky-300/70">(Mevcut: v{updateInfo.current_version})</span>
                </>
              )}
            </span>
            {updateError && <span className="text-red-300">· {updateError}</span>}
          </div>
          <div className="flex items-center gap-2 shrink-0">
            <button
              disabled={updatingApp || !updateInfo.download_url}
              onClick={() => void triggerAppUpdate(updateInfo)}
              className="px-3 py-1 rounded bg-sky-500 hover:bg-sky-400 text-slate-950 font-bold cursor-pointer disabled:opacity-60"
            >
              {updatingApp
                ? updateProgress?.message || "İndiriliyor ve kuruluyor..."
                : "Şimdi Güncelle"}
            </button>
            {autoUpdateSecs !== null && !updatingApp ? (
              <button
                onClick={() => {
                  setAutoUpdateCancelledVer(updateInfo.latest_version);
                  setAutoUpdateSecs(null);
                  void api.cancelAutoUpdate(updateInfo.latest_version);
                }}
                className="px-2 py-1 rounded text-amber-200 hover:bg-white/10 cursor-pointer"
              >
                İptal Et
              </button>
            ) : (
              <button
                onClick={() => setUpdateDismissed(true)}
                className="px-2 py-1 rounded text-sky-300 hover:bg-white/10 cursor-pointer"
              >
                Sonra
              </button>
            )}
          </div>
        </div>
      )}

      {/* Active host session warning banner */}
      {hostSession && (
        <div className="h-9 px-4 bg-amber-950/90 border-b border-amber-700/60 flex items-center justify-between text-xs text-amber-200 shrink-0">
          <span>
            <strong>{t.hostBanner}:</strong> {hostSession.caller_label} ({hostSession.caller_id})
          </span>
          <button
            onClick={() => {
              void api.disconnectHostSession(hostSession.session_id);
              setHostSession(null);
            }}
            className="px-3 py-1 rounded bg-red-700 hover:bg-red-600 text-white font-semibold cursor-pointer"
          >
            {t.terminate}
          </button>
        </div>
      )}

      {/* Seamless Monolithic Content Area */}
      <main className="flex-1 flex flex-col min-h-0 overflow-hidden">
        {activeTabId === "home" && (
          <HubView
            identity={boot.identity}
            network={boot.network}
            installStatus={boot.install_status}
            settings={boot.settings}
            devices={boot.devices}
            recent={boot.recent}
            networkPeers={boot.network_peers}
            peerStatuses={peerStatuses}
            quickInputRef={quickInputRef}
            onConnect={(target, label, tone, pw) => void handleConnect(target, label, tone, pw)}
            onEditAlias={() => setShowAliasModal(true)}
            onOpenSettings={() => setShowSettings(true)}
            onOpenDiagnostics={() => setShowDiagnostics(true)}
            onOpenInstall={() => setShowInstallModal(true)}
            onLaunchInstalled={() => void api.launchInstalledApp()}
            onAddDevice={() => setEditingDevice(null)}
            onEditDevice={(d) => setEditingDevice(d)}
            onDeleteDevice={async (id) => {
              const devices = await api.deleteDevice(id);
              setBoot((prev) => (prev ? { ...prev, devices } : prev));
            }}
            onToggleFavorite={async (target, name, deviceId) => {
              const devices = await api.toggleFavorite(target, name, deviceId);
              setBoot((prev) => (prev ? { ...prev, devices } : prev));
            }}
            onRefreshNetwork={async () => {
              const network_peers = await api.listNetworkPeers();
              setBoot((prev) => (prev ? { ...prev, network_peers } : prev));
              void api.republishDirectory();
              void refreshPeerStatuses(boot);
            }}
          />
        )}

        {tabs.map((tab) => (
          <div
            key={tab.tabId}
            className={tab.tabId === activeTabId ? "flex-1 flex flex-col min-h-0" : "hidden"}
          >
            <RemoteView
              tab={tab}
              lang={boot.settings.language}
              clipboardFileTransfer={boot.settings.clipboard_file_transfer ?? true}
              registerCanvas={registerCanvas}
              onSendInput={sendFastInput}
              onChangeMonitor={(tabId, idx) => {
                const found = tabs.find((x) => x.tabId === tabId);
                if (found?.sessionId) void api.selectMonitor(found.sessionId, idx);
                setTabs((prev) =>
                  prev.map((x) => (x.tabId === tabId ? { ...x, activeMonitor: idx } : x)),
                );
              }}
              onChangeQuality={(tabId, preset: QualityPreset) => {
                const found = tabs.find((x) => x.tabId === tabId);
                if (found?.sessionId) void api.setSessionQuality(found.sessionId, preset);
                setTabs((prev) =>
                  prev.map((x) => (x.tabId === tabId ? { ...x, quality: preset } : x)),
                );
              }}
              onReconnect={(tabObj) =>
                void handleConnect(
                  tabObj.target,
                  tabObj.title,
                  tabObj.tone,
                  null,
                  false,
                  tabObj.tabId,
                )
              }
              onDisconnect={(tabId) => void handleCloseTab(tabId)}
            />
          </div>
        ))}
      </main>

      <StatusBar
        lang={boot.settings.language}
        appVersion={boot.app_version}
        network={boot.network}
        activeTab={activeTab}
        tabCount={tabs.length}
      />

      {/* Modals */}
      {showAliasModal && (
        <AliasModal
          identity={boot.identity}
          isFirstRun={!boot.settings.alias_prompt_done && !boot.identity.alias}
          onClaimed={(identity) => {
            setBoot((prev) =>
              prev
                ? {
                    ...prev,
                    identity,
                    settings: { ...prev.settings, alias_prompt_done: true },
                  }
                : prev,
            );
            setShowAliasModal(false);
          }}
          onRecovered={(identity) => {
            setBoot((prev) =>
              prev
                ? {
                    ...prev,
                    identity,
                    settings: { ...prev.settings, alias_prompt_done: true },
                  }
                : prev,
            );
            setShowAliasModal(false);
          }}
          onSkip={() => {
            void api.dismissAliasPrompt();
            setBoot((prev) =>
              prev ? { ...prev, settings: { ...prev.settings, alias_prompt_done: true } } : prev,
            );
            setShowAliasModal(false);
          }}
        />
      )}

      {incoming && (
        <IncomingModal
          lang={boot.settings.language}
          req={incoming}
          onRespond={(accept, allowInput, allowClipboard) => {
            void api.respondIncoming(incoming.request_id, accept, allowInput, allowClipboard);
            setIncoming(null);
          }}
        />
      )}

      {editingDevice !== undefined && (
        <DeviceModal
          initial={editingDevice}
          onSave={async (dev) => {
            const devices = await api.saveDevice(dev);
            setBoot((prev) => (prev ? { ...prev, devices } : prev));
          }}
          onClose={() => setEditingDevice(undefined)}
        />
      )}

      {showSettings && (
        <SettingsModal
          identity={boot.identity}
          installStatus={boot.install_status}
          settings={boot.settings}
          trustedPeers={boot.trusted_peers}
          updateInfo={updateInfo}
          onCheckUpdate={async () => {
            const info = await api.checkAppUpdate();
            setUpdateInfo(info);
            setUpdateDismissed(false);
            return info;
          }}
          onInstallUpdate={async (info) => {
            await triggerAppUpdate(info);
          }}
          onUpdateSettings={async (s: AppSettings) => {
            const saved = await api.updateSettings(s);
            setBoot((prev) => (prev ? { ...prev, settings: saved } : prev));
          }}
          onSetUnattended={async (pw, enabled) => {
            try {
              const saved = await api.setUnattendedPassword(pw, enabled);
              setBoot((prev) => (prev ? { ...prev, settings: saved } : prev));
              return null;
            } catch (e) {
              return String(e);
            }
          }}
          onRemoveTrusted={async (key) => {
            const trusted_peers = await api.removeTrustedPeer(key);
            setBoot((prev) => (prev ? { ...prev, trusted_peers } : prev));
          }}
          onOpenInstall={() => {
            setShowSettings(false);
            setShowInstallModal(true);
          }}
          onUninstall={async () => {
            try {
              const msg = await api.uninstallApp();
              await refreshBootstrap();
              return msg;
            } catch (e) {
              return String(e);
            }
          }}
          onClose={() => setShowSettings(false)}
        />
      )}

      {showDiagnostics && (
        <DiagnosticsModal onClose={() => setShowDiagnostics(false)} />
      )}

      {showInstallModal && (
        <InstallModal
          installStatus={boot.install_status}
          onInstalled={() => {
            setShowInstallModal(false);
            void refreshBootstrap();
          }}
          onClose={() => setShowInstallModal(false)}
        />
      )}

      {mismatch && (
        <IdentityMismatchModal
          target={mismatch.target}
          err={mismatch.err}
          onCancel={() => setMismatch(null)}
          onTrustAndRetry={() => {
            const m = mismatch;
            setMismatch(null);
            void handleConnect(m.target, m.label, m.tone, m.password, true);
          }}
        />
      )}

      {passwordPrompt && (
        <PasswordPromptModal
          target={passwordPrompt.target}
          label={passwordPrompt.label}
          errorMessage={passwordPrompt.error}
          initialRemember={passwordPrompt.remember}
          onSubmit={(pw, remember) => {
            const pp = passwordPrompt;
            setPasswordPrompt(null);
            void handleConnect(
              pp.target,
              pp.label,
              pp.tone,
              pw,
              false,
              undefined,
              false,
              remember,
            );
          }}
          onRequestManualConsent={() => {
            const pp = passwordPrompt;
            setPasswordPrompt(null);
            void handleConnect(
              pp.target,
              pp.label,
              pp.tone,
              null,
              false,
              undefined,
              true,
              false,
            );
          }}
          onCancel={() => setPasswordPrompt(null)}
        />
      )}

      {showAdminChat && adminMessages.length > 0 && (
        <AdminMessageModal
          messages={adminMessages}
          onReply={async (body) => {
            const sent = await api.replyAdminMessage(body);
            setAdminMessages((prev) =>
              prev.some((m) => m.id === sent.id) ? prev : [...prev, sent],
            );
          }}
          onClose={() => setShowAdminChat(false)}
        />
      )}

      {/* Clickable Floating Update Notification Toast */}
      {updateInfo?.update_available && !updateDismissed && (
        <div
          role="button"
          tabIndex={0}
          onClick={() => void triggerAppUpdate(updateInfo)}
          onKeyDown={(e) => {
            if (e.key === "Enter" || e.key === " ") {
              e.preventDefault();
              void triggerAppUpdate(updateInfo);
            }
          }}
          className={`fixed bottom-10 right-4 z-40 w-80 max-w-[calc(100vw-2rem)] rounded-2xl bg-slate-900/95 border shadow-2xl p-4 space-y-2.5 cursor-pointer transition-colors ${
            autoUpdateSecs !== null && !updatingApp
              ? "border-amber-400/60 hover:border-amber-300"
              : "border-sky-400/50 hover:border-sky-300"
          }`}
        >
          <div className="flex items-start justify-between gap-2">
            <div className="min-w-0">
              <div
                className={`flex items-center gap-2 text-xs font-bold ${
                  autoUpdateSecs !== null && !updatingApp ? "text-amber-300" : "text-sky-300"
                }`}
              >
                <span
                  className={`w-2 h-2 rounded-full animate-pulse shrink-0 ${
                    autoUpdateSecs !== null && !updatingApp ? "bg-amber-400" : "bg-sky-400"
                  }`}
                />
                <span>
                  {autoUpdateSecs !== null && !updatingApp
                    ? `Otomatik Güncelleme — v${updateInfo.latest_version}`
                    : `Güncelleme Var — v${updateInfo.latest_version}`}
                </span>
              </div>
              <p className="text-[11px] text-slate-300 mt-1 leading-relaxed">
                {updatingApp
                  ? updateProgress?.message || "Arka planda indiriliyor..."
                  : autoUpdateSecs !== null
                    ? `Uygulama otomatik güncellenecek. ${autoUpdateSecs} saniye sonra kapanıp yeni sürüme geçecek.`
                    : "Tıklayın: arka planda indirilip otomatik yeniden başlatılacak."}
              </p>
            </div>
            {!updatingApp && (
              <button
                type="button"
                onClick={(e) => {
                  e.stopPropagation();
                  if (autoUpdateSecs !== null) {
                    setAutoUpdateCancelledVer(updateInfo.latest_version);
                    setAutoUpdateSecs(null);
                    void api.cancelAutoUpdate(updateInfo.latest_version);
                  } else {
                    setUpdateDismissed(true);
                  }
                }}
                className="text-slate-500 hover:text-white text-xs px-1 cursor-pointer"
                aria-label="Kapat"
              >
                ✕
              </button>
            )}
          </div>
          {autoUpdateSecs !== null && !updatingApp && (
            <div className="space-y-2">
              <div className="w-full h-1.5 rounded-full bg-slate-800 overflow-hidden">
                <div
                  className="h-full bg-amber-400 transition-all duration-1000 linear"
                  style={{ width: `${Math.min(100, Math.round(((20 - autoUpdateSecs) / 20) * 100))}%` }}
                />
              </div>
              <div className="flex items-center justify-end gap-2">
                <button
                  type="button"
                  onClick={(e) => {
                    e.stopPropagation();
                    setAutoUpdateCancelledVer(updateInfo.latest_version);
                    setAutoUpdateSecs(null);
                    void api.cancelAutoUpdate(updateInfo.latest_version);
                  }}
                  className="px-2.5 py-1 rounded bg-slate-800 hover:bg-slate-700 text-slate-200 text-[10.5px] font-medium cursor-pointer"
                >
                  İptal Et
                </button>
                <button
                  type="button"
                  onClick={(e) => {
                    e.stopPropagation();
                    void triggerAppUpdate(updateInfo);
                  }}
                  className="px-2.5 py-1 rounded bg-amber-400 hover:bg-amber-300 text-slate-950 text-[10.5px] font-bold cursor-pointer"
                >
                  Şimdi Güncelle
                </button>
              </div>
            </div>
          )}
          {updatingApp && (
            <div className="w-full h-1.5 rounded-full bg-slate-800 overflow-hidden">
              <div
                className="h-full bg-sky-400 transition-all duration-200"
                style={{ width: `${Math.max(4, updateProgress?.percent ?? 4)}%` }}
              />
            </div>
          )}
          {updateError && (
            <div className="text-[10.5px] text-red-400 break-words">{updateError}</div>
          )}
        </div>
      )}
    </div>
  );
}
