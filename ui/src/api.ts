import { Channel, invoke } from "@tauri-apps/api/core";
import type {
  AdminMessage,
  AliasCheckResult,
  AppSettings,
  BootstrapState,
  CaptivePortalView,
  ClaimAliasResponse,
  DeviceOnlineStatus,
  IdentityView,
  InputEvent,
  InstallOptions,
  InstallResult,
  InstallStatus,
  NetworkDiagnosticsReport,
  NetworkPeerView,
  QualityPreset,
  RecoveryChallengeResponse,
  SavedDevice,
  SessionStarted,
  StartRecordingResult,
  SyncFilesResult,
  TrustedPeer,
  UpdateInfo,
} from "./types";

export const api = {
  getBootstrapState: () => invoke<BootstrapState>("get_bootstrap_state"),
  getInstallStatus: () => invoke<InstallStatus>("get_install_status"),
  installApp: (options: InstallOptions) =>
    invoke<InstallResult>("install_app", { options }),
  launchInstalledApp: () => invoke<void>("launch_installed_app"),
  uninstallApp: () => invoke<string>("uninstall_app"),
  republishDirectory: () => invoke<boolean>("republish_directory"),
  diagnoseNetwork: () => invoke<NetworkDiagnosticsReport>("diagnose_network"),
  setAlias: (alias: string) => invoke<IdentityView>("set_alias", { alias }),
  checkAliasAvailability: (name: string) =>
    invoke<AliasCheckResult>("check_alias_availability", { name }),
  claimAlias: (name: string, email: string) =>
    invoke<ClaimAliasResponse>("claim_alias", { name, email }),
  requestAliasRecovery: (alias: string, email: string, recoveryKey: string) =>
    invoke<RecoveryChallengeResponse>("request_alias_recovery", {
      alias,
      email,
      recoveryKey,
    }),
  confirmAliasRecovery: (
    challengeId: string,
    otpCode: string,
    restoreDeviceId: boolean,
  ) =>
    invoke<IdentityView>("confirm_alias_recovery", {
      challengeId,
      otpCode,
      restoreDeviceId,
    }),
  dismissAliasPrompt: () => invoke<void>("dismiss_alias_prompt"),
  updateSettings: (settings: AppSettings) =>
    invoke<AppSettings>("update_settings", { settings }),
  setUnattendedPassword: (password: string, enabled: boolean) =>
    invoke<AppSettings>("set_unattended_password", { password, enabled }),
  saveDevice: (device: SavedDevice) =>
    invoke<SavedDevice[]>("save_device", { device }),
  deleteDevice: (deviceId: string) =>
    invoke<SavedDevice[]>("delete_device", { deviceId }),
  saveDevicePassword: (target: string, name: string, password: string) =>
    invoke<SavedDevice[]>("save_device_password", { target, name, password }),
  toggleFavorite: (target: string, name: string, deviceId?: string | null) =>
    invoke<SavedDevice[]>("toggle_favorite", {
      target,
      name,
      deviceId: deviceId ?? null,
    }),
  removeTrustedPeer: (key: string) =>
    invoke<Record<string, TrustedPeer>>("remove_trusted_peer", { key }),
  listNetworkPeers: () => invoke<NetworkPeerView[]>("list_network_peers"),
  checkPeersOnlineStatus: (targets: string[]) =>
    invoke<Record<string, DeviceOnlineStatus>>("check_peers_online_status", { targets }),
  checkAppUpdate: () => invoke<UpdateInfo>("check_app_update"),
  installAppUpdate: (downloadUrl: string, version: string) =>
    invoke<void>("install_app_update", { downloadUrl, version }),
  cancelAutoUpdate: (version: string) =>
    invoke<void>("cancel_auto_update", { version }),
  connectRemote: (
    target: string,
    password: string | null,
    trustOverride: boolean,
    frameChannel: Channel<ArrayBuffer>,
    manualConsent = false,
  ) =>
    invoke<SessionStarted>("connect_remote", {
      target,
      password,
      trustOverride,
      manualConsent,
      frameChannel,
    }),
  disconnectRemote: (sessionId: string) =>
    invoke<void>("disconnect_remote", { sessionId }),
  sendInput: (sessionId: string, event: InputEvent) =>
    invoke<void>("send_input", { sessionId, event }),
  selectMonitor: (sessionId: string, index: number) =>
    invoke<void>("select_monitor", { sessionId, index }),
  setSessionQuality: (sessionId: string, preset: QualityPreset) =>
    invoke<void>("set_session_quality", { sessionId, preset }),
  adaptRemoteResolution: (
    sessionId: string,
    width: number,
    height: number,
    restore: boolean,
  ) =>
    invoke<void>("adapt_remote_resolution", {
      sessionId,
      width,
      height,
      restore,
    }),
  setAutoDetectLink: (sessionId: string, enabled: boolean) =>
    invoke<void>("set_auto_detect_link", { sessionId, enabled }),
  syncClipboard: (sessionId: string, text: string) =>
    invoke<void>("sync_clipboard", { sessionId, text }),
  respondIncoming: (
    requestId: string,
    accept: boolean,
    allowInput: boolean,
    allowClipboard: boolean,
  ) =>
    invoke<void>("respond_incoming", {
      requestId,
      accept,
      allowInput,
      allowClipboard,
    }),
  disconnectHostSession: (sessionId: string) =>
    invoke<void>("disconnect_host_session", { sessionId }),
  saveRecoveryKeyFile: (
    alias: string,
    deviceIdFormatted: string,
    recoveryKey: string,
  ) =>
    invoke<string>("save_recovery_key_file", {
      alias,
      deviceIdFormatted,
      recoveryKey,
    }),
  replyAdminMessage: (body: string) =>
    invoke<AdminMessage>("reply_admin_message", { body }),
  getCaptivePortalState: () =>
    invoke<CaptivePortalView>("get_captive_portal_state"),
  saveCaptivePortalConfig: (params: {
    enabled: boolean;
    username: string;
    password?: string | null;
    portalUrl?: string | null;
    checkIntervalSecs?: number;
    clearPassword?: boolean;
  }) =>
    invoke<CaptivePortalView>("save_captive_portal_config", {
      enabled: params.enabled,
      username: params.username,
      password: params.password ?? null,
      portalUrl: params.portalUrl ?? null,
      checkIntervalSecs: params.checkIntervalSecs ?? 60,
      clearPassword: params.clearPassword ?? false,
    }),
  testCaptivePortalNow: () =>
    invoke<CaptivePortalView>("test_captive_portal_now"),
  openExternalUrl: (url: string) =>
    invoke<void>("open_external_url", { url }),
  requestSwitchSides: (sessionId: string, peerTarget: string) =>
    invoke<void>("request_switch_sides", { sessionId, peerTarget }),
  restartRemoteHost: (sessionId: string) =>
    invoke<void>("restart_remote_host", { sessionId }),
  markRemoteClipboardActive: (sessionId: string) =>
    invoke<void>("mark_remote_clipboard_active", { sessionId }),
  syncClipboardFiles: (
    sessionId: string,
    autoPaste: boolean,
    forceLocal = false,
  ) =>
    invoke<SyncFilesResult>("sync_clipboard_files", {
      sessionId,
      autoPaste,
      forceLocal,
    }),
  saveRemoteScreenshot: (peerLabel: string, pngBase64: string) =>
    invoke<string>("save_remote_screenshot", { peerLabel, pngBase64 }),
  startRecordingFile: (peerLabel: string, ext: string) =>
    invoke<StartRecordingResult>("start_recording_file", { peerLabel, ext }),
  appendRecordingChunk: (recordingId: string, chunkBase64: string) =>
    invoke<void>("append_recording_chunk", { recordingId, chunkBase64 }),
  finishRecordingFile: (recordingId: string) =>
    invoke<string>("finish_recording_file", { recordingId }),
  openFileLocation: (path: string) =>
    invoke<void>("open_file_location", { path }),
};
