pub mod addressbook;
pub mod identity;
pub mod protocol;
#[cfg(windows)]
pub mod secure_desktop;

pub use addressbook::{
    AppSettings, CaptivePortalConfig, DiscoveredPeer, Folder, LookMode, RecentSession, SavedDevice,
    ThemeMode, TrustedPeer, VaultData,
};
pub use identity::{
    ALIAS_DOMAIN, ConnectTarget, DeviceAlias, DeviceId, DeviceIdentity, IdentityError,
    RECOVERY_KEY_LEN, format_recovery_key, generate_otp_6, generate_recovery_key_64, mask_email,
    normalize_recovery_key, safety_fingerprint_from_pubkey, validate_email,
};
pub use protocol::{
    ALPN, AuthPayload, ControlMessage, FRAME_CODEC_JPEG, FRAME_CODEC_JPEG_RECT, FrameHeader,
    InputEvent, MonitorInfo, MonitorRect, MouseBtn, PROTOCOL_VERSION, QualityPreset,
    REASON_INVALID_PASSWORD_PREFIX, REASON_PASSWORD_REQUIRED, SessionPermissions, TransportKind,
};
