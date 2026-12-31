import { useCallback, useEffect, useRef, useState } from "react";
import { Channel } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { api } from "./api";
import type {
  AppSettings,
  BootstrapState,
  ConnectErrorPayload,
  HostSessionEvent,
  IncomingRequestPayload,
  NetworkStatus,
  QualityPreset,
  RemoteTab,
  SavedDevice,
  SessionClosedEvent,
  SessionStatsEvent,
} from "./types";
import { Sidebar } from "./components/Sidebar";
import { TabBar } from "./components/TabBar";
import { StartPage } from "./components/StartPage";
import { RemoteView } from "./components/RemoteView";
import { StatusBar } from "./components/StatusBar";
import {
  AliasModal,
  DeviceModal,
  IdentityMismatchModal,
  IncomingModal,
  SettingsModal,
  VaultUnlockModal,
} from "./components/Modals";
import { dict } from "./i18n";

const FOLDER_COLORS = ["#38bdf8", "#34d399", "#a78bfa", "#fbbf24", "#fb7185", "#2dd4bf"];

export default function App() {
  const [boot, setBoot] = useState<BootstrapState | null>(null);
  const [sidebarVisible, setSidebarVisible] = useState(true);
  const [tabs, setTabs] = useState<RemoteTab[]>([]);
  const [activeTabId, setActiveTabId] = useState<string>("home");
  const [selectedDeviceId, setSelectedDeviceId] = useState<string | null>(null);

  const [incoming, setIncoming] = useState<IncomingRequestPayload | null>(null);
  const [hostSession, setHostSession] = useState<HostSessionEvent | null>(null);
  const [showAliasModal, setShowAliasModal] = useState(false);
  const [showSettings, setShowSettings] = useState(false);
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

  // Initial load + LAN peer polling
  useEffect(() => {
    void refreshBootstrap().then((st) => {
      if (!st.vault_locked && !st.identity.alias && !st.settings.alias_prompt_done) {
        setShowAliasModal(true);
      }
    });
    const poll = setInterval(async () => {
      try {
        const lanPeers = await api.listLanPeers();
        setBoot((prev) => (prev ? { ...prev, lan_peers: lanPeers } : prev));
      } catch {
        // ignore
      }
    }, 3000);
    return () => clearInterval(poll);
  }, [refreshBootstrap]);

  // Apply theme & look attributes on <html> matching rustremote
  useEffect(() => {
    if (!boot) return;
    const html = document.documentElement;
    html.setAttribute("data-mode", boot.settings.theme);
    html.setAttribute("data-fresh", "1");
    if (boot.settings.look === "neon") {
      html.setAttribute("data-glow", "1");
      html.removeAttribute("data-cabin");
    } else if (boot.settings.look === "cabin") {
      html.setAttribute("data-cabin", "1");
      html.removeAttribute("data-glow");
    } else {
      html.removeAttribute("data-glow");
      html.removeAttribute("data-cabin");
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

  // Subscribe to Tauri backend events
  useEffect(() => {
    const unsubs: Array<() => void> = [];

    void listen<NetworkStatus>("network-status", (ev) => {
      setBoot((prev) => (prev ? { ...prev, network: ev.payload } : prev));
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

      // Binary frame channel -> straight to HTML5 <canvas> via createImageBitmap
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

  const handleCloseTab = useCallback(async (tabId: string) => {
    const tab = tabs.find((t) => t.tabId === tabId);
    if (tab?.sessionId) {
      sessionToTabRef.current.delete(tab.sessionId);
      void api.disconnectRemote(tab.sessionId);
    }
    setTabs((prev) => prev.filter((t) => t.tabId !== tabId));
    setActiveTabId((cur) => (cur === tabId ? "home" : cur));
  }, [tabs]);

  if (!boot) {
    return (
      <div className="h-full bg-slate-950 text-slate-400 flex items-center justify-center text-sm">
        MYL AI DESK başlatılıyor...
      </div>
    );
  }

  const t = dict(boot.settings.language);
  const activeTab = tabs.find((tab) => tab.tabId === activeTabId) ?? null;

  return (
    <div className="h-full flex flex-col bg-slate-950 text-slate-100">
      {/* Active host session warning banner */}
      {hostSession && (
        <div className="h-9 px-4 bg-amber-950 border-b border-amber-700/70 flex items-center justify-between text-xs text-amber-200 shrink-0">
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

      {/* Main split frame matching rustremote */}
      <div className="app-frame flex-1 flex min-h-0">
        {sidebarVisible && (
          <Sidebar
            lang={boot.settings.language}
            folders={boot.folders}
            devices={boot.devices}
            lanPeers={boot.lan_peers}
            selectedDeviceId={selectedDeviceId}
            onSelectDevice={(d) => setSelectedDeviceId(d.id)}
            onConnect={(target, label, tone, pw) => void handleConnect(target, label, tone, pw)}
            onAddDevice={() => setEditingDevice(null)}
            onEditDevice={(d) => setEditingDevice(d)}
            onDeleteDevice={async (id) => {
              const devices = await api.deleteDevice(id);
              setBoot((prev) => (prev ? { ...prev, devices } : prev));
              if (selectedDeviceId === id) setSelectedDeviceId(null);
            }}
            onAddFolder={async () => {
              const name = window.prompt("Yeni klasör adı:");
              if (!name?.trim()) return;
              const color = FOLDER_COLORS[boot.folders.length % FOLDER_COLORS.length];
              const folders = await api.saveFolder({
                id: crypto.randomUUID(),
                name: name.trim(),
                color,
                expanded: true,
              });
              setBoot((prev) => (prev ? { ...prev, folders } : prev));
            }}
            onToggleFolder={async (id) => {
              const target = boot.folders.find((f) => f.id === id);
              if (!target) return;
              const folders = await api.saveFolder({ ...target, expanded: !target.expanded });
              setBoot((prev) => (prev ? { ...prev, folders } : prev));
            }}
            onOpenSettings={() => setShowSettings(true)}
            onFocusQuickConnect={() => {
              setActiveTabId("home");
              setTimeout(() => quickInputRef.current?.focus(), 20);
            }}
            onRefreshLan={async () => {
              const lanPeers = await api.listLanPeers();
              setBoot((prev) => (prev ? { ...prev, lan_peers: lanPeers } : prev));
            }}
            onCollapse={() => setSidebarVisible(false)}
          />
        )}

        <main className="flex-1 flex flex-col min-w-0 min-h-0 bg-slate-950">
          <TabBar
            tabs={tabs}
            activeTabId={activeTabId}
            sidebarVisible={sidebarVisible}
            onShowSidebar={() => setSidebarVisible(true)}
            onSelectTab={setActiveTabId}
            onCloseTab={(id) => void handleCloseTab(id)}
          />

          {activeTabId === "home" ? (
            <StartPage
              identity={boot.identity}
              network={boot.network}
              settings={boot.settings}
              folders={boot.folders}
              devices={boot.devices}
              lanPeers={boot.lan_peers}
              recent={boot.recent}
              quickInputRef={quickInputRef}
              onConnect={(target, label, tone, pw) => void handleConnect(target, label, tone, pw)}
              onEditAlias={() => setShowAliasModal(true)}
              onOpenSettings={() => setShowSettings(true)}
            />
          ) : null}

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
      </div>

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
          onSave={async (raw) => {
            try {
              const identity = await api.setAlias(raw);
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
              return null;
            } catch (e) {
              return String(e);
            }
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
          folders={boot.folders}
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
          onClose={() => setShowSettings(false)}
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
    </div>
  );
}
