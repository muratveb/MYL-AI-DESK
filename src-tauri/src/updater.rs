use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};

use crate::state::AppState;

static UPDATE_IN_PROGRESS: AtomicBool = AtomicBool::new(false);
const AUTO_UPDATE_GUARD_FILE: &str = ".auto_update_attempt.json";
const AUTO_UPDATE_GUARD_WINDOW_MS: u64 = 30 * 60 * 1000;

pub fn is_update_in_progress() -> bool {
    UPDATE_IN_PROGRESS.load(Ordering::SeqCst)
}

struct UpdateInProgressGuard;

impl Drop for UpdateInProgressGuard {
    fn drop(&mut self) {
        UPDATE_IN_PROGRESS.store(false, Ordering::SeqCst);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AutoUpdateAttemptRecord {
    from: String,
    to: String,
    ts_ms: u64,
}

fn auto_update_guard_path(data_dir: &Path) -> std::path::PathBuf {
    data_dir.join(AUTO_UPDATE_GUARD_FILE)
}

pub fn should_skip_background_auto_update(data_dir: &Path, from: &str, to: &str) -> bool {
    let Ok(raw) = std::fs::read_to_string(auto_update_guard_path(data_dir)) else {
        return false;
    };
    let Ok(rec) = serde_json::from_str::<AutoUpdateAttemptRecord>(&raw) else {
        return false;
    };
    if rec.from != from || rec.to != to {
        return false;
    }
    crate::state::now_ms().saturating_sub(rec.ts_ms) < AUTO_UPDATE_GUARD_WINDOW_MS
}

pub fn record_background_auto_update_attempt(data_dir: &Path, from: &str, to: &str) {
    let rec = AutoUpdateAttemptRecord {
        from: from.to_string(),
        to: to.to_string(),
        ts_ms: crate::state::now_ms(),
    };
    if let Ok(json) = serde_json::to_string(&rec) {
        let _ = std::fs::create_dir_all(data_dir);
        let _ = std::fs::write(auto_update_guard_path(data_dir), json);
    }
}

#[allow(dead_code)]
fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[allow(dead_code)]
fn ps_single_quote(s: &str) -> String {
    s.replace('\'', "''")
}

#[allow(dead_code)]
pub(crate) fn build_windows_toast_script(title: &str, body: &str, icon_path: &str) -> String {
    let title_xml = ps_single_quote(&escape_xml(title));
    let body_xml = ps_single_quote(&escape_xml(body));
    let icon_ps = ps_single_quote(icon_path);
    format!(
        r#"$ErrorActionPreference = 'SilentlyContinue'
$appId = 'com.myl.aidesk'
$icon = '{icon_ps}'
$regPath = "HKCU:\Software\Classes\AppUserModelId\$appId"
if (-not (Test-Path $regPath)) {{
    New-Item -Path $regPath -Force | Out-Null
}}
Set-ItemProperty -Path $regPath -Name 'DisplayName' -Value 'MYL AI DESK' -Force
if ($icon -and (Test-Path $icon)) {{
    Set-ItemProperty -Path $regPath -Name 'IconUri' -Value $icon -Force
}}
Set-ItemProperty -Path $regPath -Name 'IconBackgroundColor' -Value '0F172A' -Force
[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] | Out-Null
[Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom.XmlDocument, ContentType = WindowsRuntime] | Out-Null
$xmlStr = '<toast><visual><binding template="ToastGeneric"><text>{title_xml}</text><text>{body_xml}</text></binding></visual></toast>'
$doc = New-Object Windows.Data.Xml.Dom.XmlDocument
$doc.LoadXml($xmlStr)
$toast = [Windows.UI.Notifications.ToastNotification]::new($doc)
$notifier = [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier($appId)
$notifier.Show($toast)
"#
    )
}

#[cfg(windows)]
pub fn show_tray_update_notification(data_dir: &Path, title: &str, body: &str) {
    let icon_path = data_dir.join("app-icon.png");
    if !icon_path.exists() {
        let _ = std::fs::create_dir_all(data_dir);
        let _ = std::fs::write(&icon_path, include_bytes!("../icons/128x128.png"));
    }
    let script = build_windows_toast_script(title, body, &icon_path.to_string_lossy());
    std::thread::spawn(move || {
        use base64::Engine as _;
        use std::os::windows::process::CommandExt;
        let utf16: Vec<u8> = script
            .encode_utf16()
            .flat_map(|u| u.to_le_bytes())
            .collect();
        let encoded = base64::engine::general_purpose::STANDARD.encode(utf16);
        let _ = std::process::Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-EncodedCommand",
                &encoded,
            ])
            .creation_flags(0x0800_0000)
            .spawn();
    });
}

#[cfg(target_os = "macos")]
pub fn show_tray_update_notification(_data_dir: &Path, title: &str, body: &str) {
    let t = title.replace('\\', "\\\\").replace('"', "\\\"");
    let b = body.replace('\\', "\\\\").replace('"', "\\\"");
    let expr = format!(
        "display notification \"{b}\" with title \"{t}\" sound name \"default\""
    );
    std::thread::spawn(move || {
        let _ = std::process::Command::new("/usr/bin/osascript")
            .args(["-e", &expr])
            .spawn();
    });
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn show_tray_update_notification(_data_dir: &Path, _title: &str, _body: &str) {}

pub const GITHUB_LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/muratveb/MYL-AI-DESK/releases/latest";

#[derive(Debug, Clone, Serialize)]
pub struct UpdateProgress {
    pub stage: String,
    pub percent: u8,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateInfo {
    pub current_version: String,
    pub latest_version: String,
    pub update_available: bool,
    pub notes: String,
    pub download_url: Option<String>,
    pub published_at: Option<String>,
    pub source: String,
}

#[derive(Debug, Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
}

#[derive(Debug, Deserialize)]
struct GithubRelease {
    tag_name: String,
    #[serde(default)]
    body: String,
    published_at: Option<String>,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

#[derive(Debug, Deserialize)]
struct ServerRelease {
    version: String,
    #[serde(default)]
    notes: String,
    download_url: Option<String>,
    published_at: Option<String>,
    #[serde(default)]
    source: String,
}

pub fn parse_semver(raw: &str) -> (u64, u64, u64) {
    let clean = raw.trim().trim_start_matches(['v', 'V']);
    let mut parts = clean.split(['.', '-', '+']);
    let major = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let minor = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let patch = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    (major, minor, patch)
}

fn is_compatible_download_url(url: &str, is_macos: bool) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or("").to_ascii_lowercase();
    if is_macos {
        path.ends_with(".app.zip") || path.ends_with(".dmg")
    } else {
        path.ends_with(".exe")
    }
}

#[allow(dead_code)]
pub(crate) fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

async fn fetch_github_release(client: &reqwest::Client) -> Option<UpdateInfo> {
    let resp = client
        .get(GITHUB_LATEST_RELEASE_API)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let rel: GithubRelease = resp.json().await.ok()?;
    let download_url = if cfg!(target_os = "macos") {
        rel.assets
            .iter()
            .find(|a| a.name.to_ascii_lowercase().ends_with(".app.zip"))
            .or_else(|| {
                rel.assets
                    .iter()
                    .find(|a| a.name.to_ascii_lowercase().ends_with(".dmg"))
            })
            .map(|a| a.browser_download_url.clone())
    } else {
        rel.assets
            .iter()
            .find(|a| a.name.to_ascii_lowercase().ends_with(".exe"))
            .map(|a| a.browser_download_url.clone())
    };
    let current = env!("CARGO_PKG_VERSION").to_string();
    let latest = rel.tag_name.trim_start_matches(['v', 'V']).to_string();
    let update_available =
        download_url.is_some() && parse_semver(&latest) > parse_semver(&current);
    Some(UpdateInfo {
        current_version: current,
        latest_version: latest,
        update_available,
        notes: rel.body,
        download_url,
        published_at: rel.published_at,
        source: "github".to_string(),
    })
}

async fn fetch_server_release(client: &reqwest::Client, registry_url: &str) -> Option<UpdateInfo> {
    let base = registry_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return None;
    }
    let resp = client
        .get(format!("{base}/api/v1/update/latest"))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let rel: ServerRelease = resp.json().await.ok()?;
    let current = env!("CARGO_PKG_VERSION").to_string();
    let latest = rel.version.trim_start_matches(['v', 'V']).to_string();
    let compatible_url = rel
        .download_url
        .filter(|u| is_compatible_download_url(u, cfg!(target_os = "macos")));
    let update_available =
        compatible_url.is_some() && parse_semver(&latest) > parse_semver(&current);
    Some(UpdateInfo {
        current_version: current,
        latest_version: latest,
        update_available,
        notes: rel.notes,
        download_url: compatible_url,
        published_at: rel.published_at,
        source: if rel.source.is_empty() {
            "server".to_string()
        } else {
            rel.source
        },
    })
}

pub async fn check_for_update(registry_url: &str) -> Result<UpdateInfo, String> {
    let client = desk_net::build_http_client(Duration::from_secs(10))
        .map_err(|e| format!("Güncelleme istemcisi oluşturulamadı: {e}"))?;
    let (gh, srv) = tokio::join!(
        fetch_github_release(&client),
        fetch_server_release(&client, registry_url)
    );

    let best = match (gh, srv) {
        (Some(a), Some(b)) => {
            if parse_semver(&b.latest_version) > parse_semver(&a.latest_version)
                && b.download_url.is_some()
            {
                Some(b)
            } else if a.download_url.is_some() {
                Some(a)
            } else {
                Some(b)
            }
        }
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };

    Ok(best.unwrap_or_else(|| UpdateInfo {
        current_version: env!("CARGO_PKG_VERSION").to_string(),
        latest_version: env!("CARGO_PKG_VERSION").to_string(),
        update_available: false,
        notes: String::new(),
        download_url: None,
        published_at: None,
        source: "none".to_string(),
    }))
}

pub async fn download_and_apply_update(
    download_url: String,
    version: String,
    app: AppHandle,
    state: Arc<AppState>,
    quit_flag: Arc<AtomicBool>,
) -> Result<(), String> {
    let trimmed = download_url.trim();
    if !trimmed.starts_with("https://") {
        return Err("Güvenlik nedeniyle yalnızca HTTPS güncelleme bağlantıları kabul edilir.".into());
    }
    if UPDATE_IN_PROGRESS
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err("Güncelleme zaten devam ediyor.".into());
    }
    let _in_progress_guard = UpdateInProgressGuard;
    let _ = app.emit(
        "update-progress",
        UpdateProgress {
            stage: "downloading".into(),
            percent: 0,
            message: "Güncelleme indiriliyor...".into(),
        },
    );
    let client = desk_net::build_http_client(Duration::from_secs(180))
        .map_err(|e| format!("İndirme istemcisi oluşturulamadı: {e}"))?;
    let mut resp = client
        .get(trimmed)
        .send()
        .await
        .map_err(|e| format!("Güncelleme indirilemedi: {}", desk_net::format_error_chain(&e)))?;
    if !resp.status().is_success() {
        return Err(format!("Güncelleme indirilemedi (HTTP {})", resp.status().as_u16()));
    }
    let total_len = resp.content_length().unwrap_or(0);
    let mut bytes: Vec<u8> = Vec::with_capacity(if total_len > 0 {
        total_len as usize
    } else {
        11 * 1024 * 1024
    });
    let mut last_pct: u8 = 0;
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("Güncelleme verisi okunamadı: {e}"))?
    {
        bytes.extend_from_slice(&chunk);
        if total_len > 0 {
            let pct = ((bytes.len() as u64 * 95) / total_len).min(95) as u8;
            if pct >= last_pct.saturating_add(2) {
                last_pct = pct;
                let _ = app.emit(
                    "update-progress",
                    UpdateProgress {
                        stage: "downloading".into(),
                        percent: pct,
                        message: format!("Güncelleme indiriliyor... %{pct}"),
                    },
                );
            }
        }
    }
    if cfg!(windows) && (bytes.len() < 1_000_000 || &bytes[..2] != b"MZ") {
        return Err("İndirilen dosya geçerli bir MYL AI DESK çalıştırılabilir dosyası değil.".into());
    }
    let is_zip = trimmed
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
        .ends_with(".zip");
    if cfg!(target_os = "macos") {
        if bytes.len() < 1_000_000 {
            return Err("İndirilen macOS güncelleme dosyası eksik veya bozuk.".into());
        }
        if is_zip && &bytes[..2] != b"PK" {
            return Err("İndirilen macOS .app.zip arşivi geçersiz.".into());
        }
    }
    let _ = app.emit(
        "update-progress",
        UpdateProgress {
            stage: "installing".into(),
            percent: 98,
            message: if cfg!(target_os = "macos") && !is_zip {
                "DMG paketi açılıyor...".into()
            } else {
                "Kuruluyor ve yeniden başlatılıyor...".into()
            },
        },
    );

    let safe_ver: String = version
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '.')
        .collect();

    #[cfg(target_os = "macos")]
    {
        if !is_zip {
            let dl_dir = std::env::var_os("HOME")
                .map(|h| std::path::PathBuf::from(h).join("Downloads"))
                .unwrap_or_else(std::env::temp_dir);
            std::fs::create_dir_all(&dl_dir)
                .map_err(|e| format!("İndirilenler klasörü oluşturulamadı: {e}"))?;
            let dmg_path = dl_dir.join(format!("MYL-AI-DESK-v{safe_ver}.dmg"));
            std::fs::write(&dmg_path, &bytes)
                .map_err(|e| format!("DMG dosyası yazılamadı: {e}"))?;
            let _ = std::process::Command::new("open").arg(&dmg_path).spawn();
            let _ = (app, state, quit_flag);
            return Ok(());
        }

        let updates_dir = std::env::var_os("HOME")
            .map(|h| {
                std::path::PathBuf::from(h)
                    .join("Library")
                    .join("Application Support")
                    .join("MYL AI DESK")
                    .join("updates")
            })
            .unwrap_or_else(std::env::temp_dir);
        std::fs::create_dir_all(&updates_dir)
            .map_err(|e| format!("Güncelleme klasörü oluşturulamadı: {e}"))?;
        let zip_path = updates_dir.join(format!("MYL-AI-DESK-v{safe_ver}.app.zip"));
        std::fs::write(&zip_path, &bytes)
            .map_err(|e| format!("Güncelleme arşivi yazılamadı: {e}"))?;

        let stage_dir = updates_dir.join("stage");
        let _ = std::fs::remove_dir_all(&stage_dir);
        std::fs::create_dir_all(&stage_dir)
            .map_err(|e| format!("Güncelleme hazırlık klasörü oluşturulamadı: {e}"))?;

        let unzip_status = std::process::Command::new("/usr/bin/ditto")
            .args(["-xk"])
            .arg(&zip_path)
            .arg(&stage_dir)
            .status()
            .map_err(|e| format!("ditto başlatılamadı: {e}"))?;
        if !unzip_status.success() {
            return Err("İndirilen macOS güncelleme arşivi açılamadı.".into());
        }

        let preferred_app = stage_dir.join("MYL AI DESK.app");
        let extracted_app = if preferred_app.is_dir() {
            preferred_app
        } else {
            std::fs::read_dir(&stage_dir)
                .map_err(|e| format!("Açılan klasör okunamadı: {e}"))?
                .filter_map(|e| e.ok().map(|x| x.path()))
                .find(|p| p.is_dir() && p.extension().and_then(|s| s.to_str()) == Some("app"))
                .ok_or_else(|| "Arşiv içinde MYL AI DESK.app bulunamadı.".to_string())?
        };
        let _ = std::process::Command::new("/usr/bin/xattr")
            .args(["-cr"])
            .arg(&extracted_app)
            .status();

        // Replace the running .app bundle unless running from a read-only /Volumes/ DMG image.
        let running_app = std::env::current_exe().ok().and_then(|exe| {
            exe.ancestors()
                .find(|p| p.extension().and_then(|s| s.to_str()) == Some("app"))
                .map(|p| p.to_path_buf())
        });
        let target_app = match running_app {
            Some(p) if !p.starts_with("/Volumes/") => p,
            _ => {
                let sys = std::path::PathBuf::from("/Applications/MYL AI DESK.app");
                if std::fs::metadata("/Applications")
                    .map(|m| !m.permissions().readonly())
                    .unwrap_or(false)
                {
                    sys
                } else {
                    std::env::var_os("HOME")
                        .map(|h| {
                            std::path::PathBuf::from(h)
                                .join("Applications")
                                .join("MYL AI DESK.app")
                        })
                        .unwrap_or(sys)
                }
            }
        };

        let pid = std::process::id();
        let script_path = updates_dir.join("apply-update.sh");
        let admin_cmd = format!(
            "rm -rf {} && mv {} {}",
            sh_quote(&target_app.display().to_string()),
            sh_quote(&extracted_app.display().to_string()),
            sh_quote(&target_app.display().to_string()),
        );
        let osascript_expr = format!(
            "do shell script \"{}\" with administrator privileges",
            admin_cmd.replace('\\', "\\\\").replace('"', "\\\"")
        );
        let script = format!(
            r#"#!/bin/sh
PID={pid}
TARGET={target}
NEW_APP={new_app}
ZIP={zip}
SELF={self_path}
PARENT="$(dirname "$TARGET")"
i=0
while [ $i -lt 40 ]; do
  kill -0 "$PID" 2>/dev/null || break
  sleep 0.25
  i=$((i + 1))
done
sleep 0.3
mkdir -p "$PARENT" 2>/dev/null || true
if rm -rf "$TARGET" 2>/dev/null && mv "$NEW_APP" "$TARGET" 2>/dev/null; then
  :
else
  /usr/bin/osascript -e {osa}
fi
/usr/bin/xattr -cr "$TARGET" 2>/dev/null || true
/usr/bin/open -n "$TARGET"
rm -f "$ZIP" "$SELF"
"#,
            pid = pid,
            target = sh_quote(&target_app.display().to_string()),
            new_app = sh_quote(&extracted_app.display().to_string()),
            zip = sh_quote(&zip_path.display().to_string()),
            self_path = sh_quote(&script_path.display().to_string()),
            osa = sh_quote(&osascript_expr),
        );
        std::fs::write(&script_path, script)
            .map_err(|e| format!("macOS güncelleme betiği yazılamadı: {e}"))?;

        let _ = tokio::time::timeout(Duration::from_secs(2), state.disconnect_all_sessions()).await;
        quit_flag.store(true, Ordering::SeqCst);
        let _ = app.remove_tray_by_id("main-tray");

        std::process::Command::new("/bin/sh")
            .arg(&script_path)
            .spawn()
            .map_err(|e| format!("macOS güncelleyici başlatılamadı: {e}"))?;

        app.exit(0);
        return Ok(());
    }

    #[cfg(not(target_os = "macos"))]
    let base_dir = std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("MYL AI DESK")
        .join("updates");
    #[cfg(not(target_os = "macos"))]
    std::fs::create_dir_all(&base_dir)
        .map_err(|e| format!("Güncelleme klasörü oluşturulamadı: {e}"))?;
    #[cfg(not(target_os = "macos"))]
    let new_exe = base_dir.join(format!("MYL-AI-DESK-v{safe_ver}.exe"));
    #[cfg(not(target_os = "macos"))]
    std::fs::write(&new_exe, &bytes)
        .map_err(|e| format!("Güncelleme dosyası yazılamadı: {e}"))?;

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let current_exe = std::env::current_exe()
            .map_err(|e| format!("Mevcut EXE yolu alınamadı: {e}"))?;
        let pid = std::process::id();
        let script_path = base_dir.join("apply-update.ps1");
        let elevate_script_path = base_dir.join("apply-update-elevated.ps1");
        let log_path = base_dir.join("update.log");
        let (script, elevated_script) = build_windows_update_scripts(
            pid,
            &current_exe,
            &new_exe,
            &script_path,
            &elevate_script_path,
            &log_path,
        );
        std::fs::write(&elevate_script_path, elevated_script)
            .map_err(|e| format!("Yükseltilmiş güncelleme betiği yazılamadı: {e}"))?;
        std::fs::write(&script_path, script)
            .map_err(|e| format!("Güncelleme betiği yazılamadı: {e}"))?;

        let _ = tokio::time::timeout(Duration::from_secs(2), state.disconnect_all_sessions()).await;
        quit_flag.store(true, Ordering::SeqCst);
        let _ = app.remove_tray_by_id("main-tray");
        crate::release_single_instance_lock();

        std::process::Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-ExecutionPolicy",
                "Bypass",
                "-WindowStyle",
                "Hidden",
                "-File",
                &script_path.display().to_string(),
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("Güncelleyici başlatılamadı: {e}"))?;

        app.exit(0);
    }

    #[cfg(not(windows))]
    {
        let _ = (app, state, quit_flag);
    }
    Ok(())
}

#[cfg(windows)]
fn build_windows_update_scripts(
    pid: u32,
    current_exe: &std::path::Path,
    new_exe: &std::path::Path,
    script_path: &std::path::Path,
    elevate_script_path: &std::path::Path,
    log_path: &std::path::Path,
) -> (String, String) {
    let cur_esc = current_exe.display().to_string().replace('\'', "''");
    let new_esc = new_exe.display().to_string().replace('\'', "''");
    let ps_self = script_path.display().to_string().replace('\'', "''");
    let elev_esc = elevate_script_path.display().to_string().replace('\'', "''");
    let log_esc = log_path.display().to_string().replace('\'', "''");

    let elevated_script = format!(
        r#"$ErrorActionPreference = 'Continue'
$target = '{cur_esc}'
$newFile = '{new_esc}'
$logFile = '{log_esc}'
function Write-UpdLog($msg) {{
    $ts = (Get-Date).ToString('yyyy-MM-dd HH:mm:ss')
    Add-Content -Path $logFile -Value "[$ts] [ELEV] $msg" -ErrorAction SilentlyContinue
}}
Write-UpdLog "Starting elevated update -> $target"
Stop-Service -Name 'MYLAIDeskService' -Force -ErrorAction SilentlyContinue
Get-CimInstance Win32_Process -Filter "Name='MYL-AI-DESK.exe'" -ErrorAction SilentlyContinue | Where-Object {{ $_.CommandLine -like '*--desktop-helper*' }} | ForEach-Object {{ Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }}
Start-Sleep -Milliseconds 500
$copied = $false
for ($k = 0; $k -lt 10; $k++) {{
    try {{
        Copy-Item -Force -Path $newFile -Destination $target -ErrorAction Stop
        $copied = $true
        Write-UpdLog "Copied new executable (attempt $($k + 1))"
        break
    }} catch {{
        Write-UpdLog "Copy attempt $($k + 1) failed: $($_.Exception.Message)"
        Start-Sleep -Milliseconds 500
    }}
}}
if ($copied -and $target -like '*\Program Files\*') {{
    Write-UpdLog "Running --ensure-service"
    & $target --ensure-service
    Write-UpdLog "--ensure-service exit code: $LASTEXITCODE"
}}
if (-not $copied) {{
    Write-UpdLog "Elevated copy FAILED after 10 attempts"
    exit 1
}}
"#
    );

    let main_script = format!(
        r#"$ErrorActionPreference = 'Continue'
$pidToWait = {pid}
$target = '{cur_esc}'
$newFile = '{new_esc}'
$elevScript = '{elev_esc}'
$logFile = '{log_esc}'
function Write-UpdLog($msg) {{
    $ts = (Get-Date).ToString('yyyy-MM-dd HH:mm:ss')
    Add-Content -Path $logFile -Value "[$ts] $msg" -ErrorAction SilentlyContinue
}}
Write-UpdLog "Updater started for pid=$pidToWait target=$target"
for ($i = 0; $i -lt 60; $i++) {{
    if (-not (Get-Process -Id $pidToWait -ErrorAction SilentlyContinue)) {{ break }}
    Start-Sleep -Milliseconds 250
}}
Start-Sleep -Milliseconds 350
Stop-Service -Name 'MYLAIDeskService' -Force -ErrorAction SilentlyContinue
Get-CimInstance Win32_Process -Filter "Name='MYL-AI-DESK.exe'" -ErrorAction SilentlyContinue | Where-Object {{ $_.CommandLine -like '*--desktop-helper*' }} | ForEach-Object {{ Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }}
Start-Sleep -Milliseconds 300
$copied = $false
$serviceUpdated = $false
for ($j = 0; $j -lt 4; $j++) {{
    try {{
        Copy-Item -Force -Path $newFile -Destination $target -ErrorAction Stop
        $copied = $true
        Write-UpdLog "Direct copy succeeded (attempt $($j + 1))"
        break
    }} catch {{
        Write-UpdLog "Direct copy attempt $($j + 1) failed: $($_.Exception.Message)"
        Start-Sleep -Milliseconds 300
    }}
}}
if (-not $copied) {{
    Write-UpdLog "Launching elevated update script: $elevScript"
    try {{
        $elevArg = '"' + $elevScript + '"'
        $ep = Start-Process -FilePath 'powershell.exe' -Verb RunAs -Wait -PassThru -ArgumentList @('-NoProfile','-ExecutionPolicy','Bypass','-WindowStyle','Hidden','-File',$elevArg)
        if ($ep -and $ep.ExitCode -eq 0) {{
            $copied = $true
            $serviceUpdated = $true
            Write-UpdLog "Elevated update succeeded"
        }} else {{
            Write-UpdLog "Elevated update exited with code: $($ep.ExitCode)"
        }}
    }} catch {{
        Write-UpdLog "Elevation failed or cancelled: $($_.Exception.Message)"
    }}
}}
if ($copied -and -not $serviceUpdated -and $target -like '*\Program Files\*') {{
    try {{
        $svcProc = Start-Process -FilePath $target -ArgumentList '--ensure-service' -Wait -PassThru -WindowStyle Hidden
        if (-not $svcProc -or $svcProc.ExitCode -ne 0) {{
            Start-Process -FilePath $target -ArgumentList '--ensure-service' -Verb RunAs -Wait -WindowStyle Hidden
        }}
        Write-UpdLog "Service check finished"
    }} catch {{
        Write-UpdLog "Service restart warning: $($_.Exception.Message)"
    }}
}}
try {{
    Write-UpdLog "Relaunching $target"
    Start-Process -FilePath $target
}} catch {{
    Write-UpdLog "Relaunch failed: $($_.Exception.Message)"
}}
Start-Sleep -Seconds 2
Remove-Item -Force -Path '{ps_self}' -ErrorAction SilentlyContinue
Remove-Item -Force -Path $elevScript -ErrorAction SilentlyContinue
if ($copied) {{
    Remove-Item -Force -Path $newFile -ErrorAction SilentlyContinue
    $updDir = Split-Path -Parent $newFile
    Get-ChildItem -Path $updDir -Filter 'MYL-AI-DESK-v*.exe' -ErrorAction SilentlyContinue | Remove-Item -Force -ErrorAction SilentlyContinue
}}
"#
    );

    (main_script, elevated_script)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_works() {
        assert!(parse_semver("0.2.0") > parse_semver("0.1.0"));
        assert!(parse_semver("v1.0.0") > parse_semver("0.9.9"));
        assert!(parse_semver("v0.2.0") == parse_semver("0.2.0"));
        assert!(!(parse_semver("0.2.0") > parse_semver("0.2.0")));
    }

    #[test]
    fn compatible_download_url_filters_by_platform() {
        assert!(is_compatible_download_url(
            "https://example.com/MYL-AI-DESK-macOS-AppleSilicon.app.zip",
            true
        ));
        assert!(is_compatible_download_url(
            "https://example.com/MYL-AI-DESK-macOS-AppleSilicon.dmg?raw=1",
            true
        ));
        assert!(!is_compatible_download_url(
            "https://example.com/MYL-AI-DESK.exe",
            true
        ));
        assert!(is_compatible_download_url(
            "https://example.com/MYL-AI-DESK.exe",
            false
        ));
        assert!(!is_compatible_download_url(
            "https://example.com/MYL-AI-DESK-macOS-AppleSilicon.app.zip",
            false
        ));
    }

    #[test]
    fn sh_quote_escapes_spaces_and_single_quotes() {
        assert_eq!(sh_quote("/Applications/MYL AI DESK.app"), "'/Applications/MYL AI DESK.app'");
        assert_eq!(sh_quote("O'Brien"), "'O'\\''Brien'");
    }

    #[cfg(windows)]
    #[test]
    fn windows_update_scripts_pass_powershell_parser() {
        use std::os::windows::process::CommandExt;
        let tmp = std::env::temp_dir().join(format!("myl_upd_parse_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp);
        let main_p = tmp.join("apply-update.ps1");
        let elev_p = tmp.join("apply-update-elevated.ps1");
        let log_p = tmp.join("update.log");
        let (main_s, elev_s) = build_windows_update_scripts(
            12345,
            std::path::Path::new(r"C:\Program Files\MYL AI DESK\MYL-AI-DESK.exe"),
            std::path::Path::new(r"C:\Users\O'Brien\AppData\Local\MYL AI DESK\updates\MYL-AI-DESK-v0.2.23.exe"),
            &main_p,
            &elev_p,
            &log_p,
        );
        std::fs::write(&main_p, &main_s).unwrap();
        std::fs::write(&elev_p, &elev_s).unwrap();
        let check_cmd = format!(
            "$e=$null; [void][System.Management.Automation.Language.Parser]::ParseFile('{}',[ref]$null,[ref]$e); if($e){{$e|ForEach-Object{{Write-Output $_.Message}}; exit 2}}; $e2=$null; [void][System.Management.Automation.Language.Parser]::ParseFile('{}',[ref]$null,[ref]$e2); if($e2){{$e2|ForEach-Object{{Write-Output $_.Message}}; exit 3}}",
            main_p.display().to_string().replace('\'', "''"),
            elev_p.display().to_string().replace('\'', "''"),
        );
        let out = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-Command", &check_cmd])
            .creation_flags(0x0800_0000)
            .output()
            .expect("powershell parser check");
        let _ = std::fs::remove_dir_all(&tmp);
        assert!(
            out.status.success(),
            "PowerShell parser failed: stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_start_process_quoted_file_with_spaces_succeeds() {
        use std::os::windows::process::CommandExt;
        let tmp = std::env::temp_dir().join(format!("MYL AI DESK test {}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp);
        let script = tmp.join("apply update test.ps1");
        let marker = tmp.join("ok.txt");
        let body = format!(
            "Set-Content -Path '{}' -Value 'OK' -NoNewline\nexit 0\n",
            marker.display().to_string().replace('\'', "''")
        );
        std::fs::write(&script, body).unwrap();
        let runner = format!(
            "$elevScript = '{}'; $elevArg = '\"' + $elevScript + '\"'; $p = Start-Process -FilePath 'powershell.exe' -Wait -PassThru -WindowStyle Hidden -ArgumentList @('-NoProfile','-ExecutionPolicy','Bypass','-WindowStyle','Hidden','-File',$elevArg); exit $p.ExitCode",
            script.display().to_string().replace('\'', "''")
        );
        let out = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-Command", &runner])
            .creation_flags(0x0800_0000)
            .output()
            .expect("spawn powershell");
        let ok_txt = std::fs::read_to_string(&marker).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&tmp);
        assert!(
            out.status.success() && ok_txt == "OK",
            "Quoted Start-Process failed: code={:?} ok_txt={ok_txt:?} stderr={}",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_tray_toast_script_passes_powershell_parser() {
        use std::os::windows::process::CommandExt;
        let script = build_windows_toast_script(
            "MYL AI DESK — Otomatik Güncelleme (v0.2.31)",
            "Yeni sürüm 'hazır' <test> & uygulama 20 sn içinde güncellenecek.",
            r"C:\Users\O'Brien\AppData\Roaming\MYL AI DESK\app-icon.png",
        );
        let tmp = std::env::temp_dir().join(format!("myl_toast_parse_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp);
        let script_path = tmp.join("toast.ps1");
        std::fs::write(&script_path, &script).unwrap();
        let check_cmd = format!(
            "$e=$null; [void][System.Management.Automation.Language.Parser]::ParseFile('{}',[ref]$null,[ref]$e); if($e){{$e|ForEach-Object{{Write-Output $_.Message}}; exit 2}}",
            script_path.display().to_string().replace('\'', "''"),
        );
        let out = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-Command", &check_cmd])
            .creation_flags(0x0800_0000)
            .output()
            .expect("powershell AST check");
        let _ = std::fs::remove_dir_all(&tmp);
        assert!(
            out.status.success(),
            "Toast PowerShell parser failed: stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn background_auto_update_loop_guard_blocks_repeat_within_window() {
        let tmp = std::env::temp_dir().join(format!("myl_upd_guard_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let _ = std::fs::create_dir_all(&tmp);

        assert!(!should_skip_background_auto_update(&tmp, "0.2.30", "0.2.31"));
        record_background_auto_update_attempt(&tmp, "0.2.30", "0.2.31");
        assert!(should_skip_background_auto_update(&tmp, "0.2.30", "0.2.31"));
        assert!(!should_skip_background_auto_update(&tmp, "0.2.30", "0.2.32"));
        assert!(!should_skip_background_auto_update(&tmp, "0.2.31", "0.2.32"));

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
