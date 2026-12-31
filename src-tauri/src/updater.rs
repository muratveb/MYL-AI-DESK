use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};

use crate::state::AppState;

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
            .find(|a| a.name.to_ascii_lowercase().ends_with(".dmg"))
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
    let update_available =
        rel.download_url.is_some() && parse_semver(&latest) > parse_semver(&current);
    Some(UpdateInfo {
        current_version: current,
        latest_version: latest,
        update_available,
        notes: rel.notes,
        download_url: rel.download_url,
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
    if cfg!(target_os = "macos") && bytes.len() < 1_000_000 {
        return Err("İndirilen macOS DMG dosyası eksik veya bozuk.".into());
    }
    let _ = app.emit(
        "update-progress",
        UpdateProgress {
            stage: "installing".into(),
            percent: 98,
            message: if cfg!(target_os = "macos") {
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
        let cur_esc = current_exe.display().to_string().replace('\'', "''");
        let new_esc = new_exe.display().to_string().replace('\'', "''");
        let ps_self = script_path.display().to_string().replace('\'', "''");
        let script = format!(
            r#"$pidToWait = {pid}
$target = '{cur_esc}'
$newFile = '{new_esc}'
for ($i = 0; $i -lt 40; $i++) {{
    if (-not (Get-Process -Id $pidToWait -ErrorAction SilentlyContinue)) {{ break }}
    Start-Sleep -Milliseconds 250
}}
Start-Sleep -Milliseconds 300
try {{
    Copy-Item -Force -Path $newFile -Destination $target
}} catch {{
    $cmd = "Copy-Item -Force -Path '$newFile' -Destination '$target'"
    Start-Process -FilePath 'powershell.exe' -Verb RunAs -Wait -ArgumentList '-NoProfile','-ExecutionPolicy','Bypass','-Command',$cmd
}}
Start-Process -FilePath $target
Start-Sleep -Seconds 2
Remove-Item -Force -Path '{ps_self}' -ErrorAction SilentlyContinue
"#
        );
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
}
