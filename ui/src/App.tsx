import { useCallback, useEffect, useRef, useState } from "react";
import { Channel } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { api } from "./api";
import type {
  AdminMessage,
  AppSettings,
  BootstrapState,
  ConnectErrorPayload,
  HostSessionEvent,
  IncomingRequestPayload,
  NetworkPeerView,
  NetworkStatus,
  QualityPreset,
  RemoteTab,
  SavedDevice,
  SessionClosedEvent,
  SessionStatsEvent,
} from "./types";
import { TitleTabBar } from "./components/TitleTabBar";
import { HubView } from "./components/HubView";
import { RemoteView } from "./components/RemoteView";
import { StatusBar } from "./components/StatusBar";
import {
  AdminMessageModal,
  AliasModal,
  DeviceModal,
  DiagnosticsModal,
  IdentityMismatchModal,
  IncomingModal,
  InstallModal,
  SettingsModal,
  VaultUnlockModal,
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
  const sessionToTabRef = useRef<Map<string, string>>(new Map());
  const decodingRef = useRef<Map<string, boolean>>(new Map());

  const registerCanvas = useCallback((tabId: string, canvas: HTMLCanvasElement | null) => {
    if (canvas) {
      canvasesRef.current.set(tabId, canvas);
    } else {
      canvasesRef.current.delete(tabId);
    }
  }, []);

  const refreshBootstrap = useCallback(async () => {
    const st = await api.getBootstrapState();
    setBoot(st);
    return st;
  }, []);

  // Initial load — NO periodic polling! Backend pushes `lan-peers-updated` only on real changes.
  useEffect(() => {
    void refreshBootstrap().then((st) => {
      if (!st.vault_locked && !st.identity.alias && !st.settings.alias_prompt_done) {
        setShowAliasModal(true);
      }
    });
  }, [refreshBootstrap]);

  // Apply theme & look attributes on <html>
  useEffect(() => {
    if (!boot) return;
    const html = document.documentElement;
    html.setAttribute("data-mode", boot.settings.theme);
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

    void listen<SessionClosedEvent>("session-closed", (ev) => {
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

      // Binary frame channel -> HTML5 <canvas> via createImageBitmap (zero React re-renders!)
      const channel = new Channel<ArrayBuffer>();
      channel.onmessage = (buf) => {
        if (decodingRef.current.get(tabId)) return;
        const canvas = canvasesRef.current.get(tabId);
        if (!canvas || !(buf instanceof ArrayBuffer) || buf.byteLength < 6) return;
        const view = new DataView(buf);
        const w = view.getUint16(0, true);
        const h = view.getUint16(2, true);
        const jpegSlice = new Uint8Array(buf, 4);
        const blob = new Blob([jpegSlice], { type: "image/jpeg" });
        decodingRef.current.set(tabId, true);
        createImageBitmap(blob)
          .then((bitmap) => {
            if (canvas.width !== w || canvas.height !== h) {
              canvas.width = w;
              canvas.height = h;
            }
            const ctx = canvas.getContext("2d");
            if (ctx) {
              ctx.drawImage(bitmap, 0, 0, w, h);
            }
            bitmap.close();
          })
          .catch(() => {})
          .finally(() => decodingRef.current.set(tabId, false));
      };

      try {
        const started = await api.connectRemote(target, password, trustOverride, channel);
        sessionToTabRef.current.set(started.session_id, tabId);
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
              registerCanvas={registerCanvas}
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
        network={boot.network}
        activeTab={activeTab}
        tabCount={tabs.length}
        vaultLocked={boot.vault_locked}
        hasMasterPassword={boot.vault_has_master_password}
        onToggleVaultLock={async () => {
          if (boot.vault_has_master_password && !boot.vault_locked) {
            await api.lockVault();
            await refreshBootstrap();
          }
        }}
      />

      {/* Modals */}
      {boot.vault_locked && (
        <VaultUnlockModal
          onUnlock={async (pw) => {
            try {
              const st = await api.unlockVault(pw);
              setBoot(st);
              return null;
            } catch (e) {
              return String(e);
            }
          }}
        />
      )}

      {!boot.vault_locked && showAliasModal && (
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
          hasMasterPassword={boot.vault_has_master_password}
          trustedPeers={boot.trusted_peers}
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
          onSetMasterPassword={async (pw) => {
            try {
              await api.setMasterPassword(pw);
              await refreshBootstrap();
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
    </div>
  );
}
