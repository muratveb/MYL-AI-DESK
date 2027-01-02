use std::collections::HashMap;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::protocol::QualityPreset;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    #[default]
    Dark,
    ObsidianViolet,
    EmeraldMatrix,
    CrimsonCarbon,
    AmberGraphite,
    NordArctic,
    Light,
    PorcelainIndigo,
    MintBreeze,
    SandLatte,
    RoseQuartz,
    SlateMist,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LookMode {
    Classic,
    #[default]
    Neon,
    Cabin,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Folder {
    pub id: String,
    pub name: String,
    pub color: String,
    #[serde(default)]
    pub expanded: bool,
}

impl Folder {
    pub fn new(name: impl Into<String>, color: impl Into<String>) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            name: name.into(),
            color: color.into(),
            expanded: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedDevice {
    pub id: String,
    pub folder_id: Option<String>,
    pub name: String,
    /// Target string: `kullanici@myldesk`, 16-digit ID, or direct endpoint ID.
    pub target: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub notes: String,
    /// Optional saved unattended access password (stored inside the encrypted vault only!).
    #[serde(default)]
    pub saved_password: Option<String>,
    #[serde(default)]
    pub preferred_quality: QualityPreset,
    #[serde(default)]
    pub last_connected_ms: Option<u64>,
    #[serde(default)]
    pub favorite: bool,
}

/// Previously discovered MYL AI DESK peer on the local network (persisted in vault).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredPeer {
    pub device_id: String,
    pub alias: Option<String>,
    pub endpoint_id: String,
    pub hostname: String,
    pub first_seen_ms: u64,
    pub last_seen_ms: u64,
}

/// TOFU (Trust On First Use) pinned peer identity to prevent directory hijacking / MITM.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrustedPeer {
    pub target_key: String,
    pub endpoint_id: String,
    pub fingerprint: String,
    pub device_id: String,
    pub alias: Option<String>,
    pub first_seen_ms: u64,
    pub last_seen_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecentSession {
    pub target: String,
    pub display_name: String,
    pub device_id: Option<String>,
    pub alias: Option<String>,
    pub connected_at_ms: u64,
    pub duration_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    #[serde(default = "default_lang")]
    pub language: String,
    #[serde(default)]
    pub theme: ThemeMode,
    #[serde(default)]
    pub look: LookMode,
    #[serde(default)]
    pub default_quality: QualityPreset,
    /// If true, incoming connections always prompt unless valid unattended password is supplied.
    #[serde(default = "default_true")]
    pub require_consent: bool,
    /// If true, allow unattended access using `unattended_password_hash`.
    #[serde(default)]
    pub allow_unattended: bool,
    #[serde(default)]
    pub unattended_password_hash: Option<String>,
    /// Whether the user already dismissed or completed the first-run alias prompt.
    #[serde(default)]
    pub alias_prompt_done: bool,
    #[serde(default = "default_true")]
    pub lan_discovery_enabled: bool,
    /// If true, allow copy-pasting files (Ctrl+C / Ctrl+V) across remote sessions.
    #[serde(default = "default_true")]
    pub clipboard_file_transfer: bool,
    /// If true, automatically downloads and installs new releases after a 20-second countdown.
    #[serde(default)]
    pub auto_update: bool,
    /// Registry server URL (local dev default; set to `https://mylaidesk.muratyalcin.com.tr` in production).
    #[serde(default = "default_registry_url")]
    pub registry_url: String,
}

fn default_lang() -> String {
    "tr".to_string()
}

fn default_true() -> bool {
    true
}

fn default_registry_url() -> String {
    "https://muratyalcin.com.tr/mylaidesk".to_string()
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            language: default_lang(),
            theme: ThemeMode::Dark,
            look: LookMode::Neon,
            default_quality: QualityPreset::Auto,
            require_consent: true,
            allow_unattended: false,
            unattended_password_hash: None,
            alias_prompt_done: false,
            lan_discovery_enabled: true,
            clipboard_file_transfer: true,
            auto_update: false,
            registry_url: default_registry_url(),
        }
    }
}

fn default_captive_interval() -> u64 {
    60
}

/// Encrypted local captive-portal (e.g. FortiGate /fgtauth) auto-login configuration.
/// Stored strictly inside `vault.myldesk` (AES-256-GCM) and never transmitted to any server.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaptivePortalConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub portal_url: Option<String>,
    #[serde(default = "default_captive_interval")]
    pub check_interval_secs: u64,
}

impl Default for CaptivePortalConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            username: String::new(),
            password: None,
            portal_url: None,
            check_interval_secs: default_captive_interval(),
        }
    }
}

/// Complete encrypted local vault contents (never leaves the user's disk).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultData {
    pub version: u32,
    #[serde(default)]
    pub folders: Vec<Folder>,
    #[serde(default)]
    pub devices: Vec<SavedDevice>,
    #[serde(default)]
    pub discovered_peers: Vec<DiscoveredPeer>,
    #[serde(default)]
    pub trusted_peers: HashMap<String, TrustedPeer>,
    #[serde(default)]
    pub recent: Vec<RecentSession>,
    #[serde(default)]
    pub settings: AppSettings,
    #[serde(default)]
    pub captive_portal: CaptivePortalConfig,
}

impl Default for VaultData {
    fn default() -> Self {
        Self {
            version: 1,
            folders: Vec::new(),
            devices: Vec::new(),
            discovered_peers: Vec::new(),
            trusted_peers: HashMap::new(),
            recent: Vec::new(),
            settings: AppSettings::default(),
            captive_portal: CaptivePortalConfig::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_and_look_modes_roundtrip_json() {
        let themes = [
            (ThemeMode::Dark, "\"dark\""),
            (ThemeMode::ObsidianViolet, "\"obsidian_violet\""),
            (ThemeMode::EmeraldMatrix, "\"emerald_matrix\""),
            (ThemeMode::CrimsonCarbon, "\"crimson_carbon\""),
            (ThemeMode::AmberGraphite, "\"amber_graphite\""),
            (ThemeMode::NordArctic, "\"nord_arctic\""),
            (ThemeMode::Light, "\"light\""),
            (ThemeMode::PorcelainIndigo, "\"porcelain_indigo\""),
            (ThemeMode::MintBreeze, "\"mint_breeze\""),
            (ThemeMode::SandLatte, "\"sand_latte\""),
            (ThemeMode::RoseQuartz, "\"rose_quartz\""),
            (ThemeMode::SlateMist, "\"slate_mist\""),
        ];
        for (variant, expected) in themes {
            let enc = serde_json::to_string(&variant).expect("serialize theme");
            assert_eq!(enc, expected);
            let dec: ThemeMode = serde_json::from_str(&enc).expect("deserialize theme");
            assert_eq!(dec, variant);
        }

        let looks = [
            (LookMode::Classic, "\"classic\""),
            (LookMode::Neon, "\"neon\""),
            (LookMode::Cabin, "\"cabin\""),
        ];
        for (variant, expected) in looks {
            let enc = serde_json::to_string(&variant).expect("serialize look");
            assert_eq!(enc, expected);
            let dec: LookMode = serde_json::from_str(&enc).expect("deserialize look");
            assert_eq!(dec, variant);
        }
    }
}
