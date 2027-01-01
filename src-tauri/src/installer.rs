use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallStatus {
    pub is_installed: bool,
    pub running_from_installed: bool,
    pub install_path: Option<String>,
    pub current_exe: String,
    pub autostart_enabled: bool,
    pub service_installed: bool,
    /// "system" | "user" | "portable"
    pub scope: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallOptions {
    pub autostart: bool,
    pub desktop_shortcut: bool,
    pub install_service: bool,
    pub relaunch: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallResult {
    pub installed_path: String,
    pub scope: String,
    pub autostart_enabled: bool,
    pub service_installed: bool,
    pub relaunching: bool,
    pub message: String,
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::fs;
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::time::Duration;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const APP_DIR_NAME: &str = "MYL AI DESK";
    const EXE_NAME: &str = "MYL-AI-DESK.exe";
    const REG_RUN_NAME: &str = "MYL AI DESK";
    const TASK_NAME: &str = "MYL AI DESK Service";
    const UNINSTALL_KEY_NAME: &str = "MYL AI DESK";
    const SHORTCUT_NAME: &str = "MYL AI DESK.lnk";

    fn hidden_cmd(program: &str) -> Command {
        let mut cmd = Command::new(program);
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd
    }

    fn normalize_path_cmp(p: &Path) -> String {
        p.to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase()
    }

    pub fn user_install_path() -> PathBuf {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Users\Default\AppData\Local"));
        base.join("Programs").join(APP_DIR_NAME).join(EXE_NAME)
    }

    pub fn system_install_path() -> PathBuf {
        let base = std::env::var_os("ProgramFiles")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
        base.join(APP_DIR_NAME).join(EXE_NAME)
    }

    fn ps_escape(s: &str) -> String {
        s.replace('\'', "''")
    }

    pub(super) fn base64_encode(input: &[u8]) -> String {
        const TBL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
        for chunk in input.chunks(3) {
            let b0 = chunk[0] as u32;
            let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
            let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
            let n = (b0 << 16) | (b1 << 8) | b2;
            out.push(TBL[((n >> 18) & 63) as usize] as char);
            out.push(TBL[((n >> 12) & 63) as usize] as char);
            out.push(if chunk.len() > 1 {
                TBL[((n >> 6) & 63) as usize] as char
            } else {
                '='
            });
            out.push(if chunk.len() > 2 {
                TBL[(n & 63) as usize] as char
            } else {
                '='
            });
        }
        out
    }

    pub(super) fn ps_encode_command(script: &str) -> String {
        let utf16: Vec<u8> = script
            .encode_utf16()
            .flat_map(|u| u.to_le_bytes())
            .collect();
        base64_encode(&utf16)
    }

    pub(super) fn ps_utf8_output(script: &str) -> Result<String, String> {
        let wrapped = format!(
            "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; {script}"
        );
        let encoded = ps_encode_command(&wrapped);
        let out = hidden_cmd("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-EncodedCommand",
                &encoded,
            ])
            .output()
            .map_err(|e| format!("PowerShell çalıştırılamadı: {e}"))?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
        }
        Ok(String::from_utf8_lossy(&out.stdout)
            .trim_start_matches('\u{feff}')
            .trim()
            .to_string())
    }

    fn is_elevated() -> bool {
        hidden_cmd("net")
            .arg("session")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    fn reg_query_value_exists(key: &str, value_name: &str) -> bool {
        hidden_cmd("reg")
            .args(["query", key, "/v", value_name])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    fn task_exists(name: &str) -> bool {
        hidden_cmd("schtasks")
            .args(["/Query", "/TN", name])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    pub fn get_install_status() -> InstallStatus {
        let current = std::env::current_exe().unwrap_or_else(|_| PathBuf::from(EXE_NAME));
        let current_norm = normalize_path_cmp(&current);
        let sys_path = system_install_path();
        let usr_path = user_install_path();
        let sys_norm = normalize_path_cmp(&sys_path);
        let usr_norm = normalize_path_cmp(&usr_path);

        let running_from_sys = current_norm == sys_norm;
        let running_from_usr = current_norm == usr_norm;
        let running_from_installed = running_from_sys || running_from_usr;

        let sys_exists = sys_path.exists();
        let usr_exists = usr_path.exists();

        let (is_installed, install_path, scope) = if running_from_sys || (!running_from_usr && sys_exists) {
            (
                true,
                Some(sys_path.display().to_string()),
                "system".to_string(),
            )
        } else if running_from_usr || usr_exists {
            (
                true,
                Some(usr_path.display().to_string()),
                "user".to_string(),
            )
        } else {
            (false, None, "portable".to_string())
        };

        let run_hklm = reg_query_value_exists(
            r"HKLM\Software\Microsoft\Windows\CurrentVersion\Run",
            REG_RUN_NAME,
        );
        let run_hkcu = reg_query_value_exists(
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
            REG_RUN_NAME,
        );
        let service_installed = crate::win_service::is_service_running();
        let autostart_enabled = run_hklm || run_hkcu || task_exists(TASK_NAME) || service_installed;

        InstallStatus {
            is_installed,
            running_from_installed,
            install_path,
            current_exe: current.display().to_string(),
            autostart_enabled,
            service_installed,
            scope,
        }
    }

    fn copy_exe_replacing(src: &Path, dst: &Path) -> Result<(), String> {
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Program klasörü oluşturulamadı ({}): {e}", parent.display()))?;
        }
        if normalize_path_cmp(src) == normalize_path_cmp(dst) {
            return Ok(());
        }
        if dst.exists() {
            let old = dst.with_extension("exe.old");
            let _ = fs::remove_file(&old);
            if let Err(e) = fs::rename(dst, &old) {
                // If rename fails (e.g., locked .old), attempt direct remove.
                let _ = fs::remove_file(dst);
                if dst.exists() {
                    return Err(format!("Mevcut kurulu dosya güncellenemedi: {e}"));
                }
            }
        }
        fs::copy(src, dst)
            .map_err(|e| format!("Dosya program dizinine kopyalanamadı: {e}"))?;
        Ok(())
    }

    fn create_shortcut(lnk_path: &Path, target_exe: &Path, work_dir: &Path) -> Result<(), String> {
        if let Some(parent) = lnk_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let script = format!(
            "$ws = New-Object -ComObject WScript.Shell; \
             $s = $ws.CreateShortcut('{}'); \
             $s.TargetPath = '{}'; \
             $s.WorkingDirectory = '{}'; \
             $s.IconLocation = '{},0'; \
             $s.Description = 'MYL AI DESK - Güvenli Uzak Masaüstü'; \
             $s.Save()",
            ps_escape(&lnk_path.to_string_lossy()),
            ps_escape(&target_exe.to_string_lossy()),
            ps_escape(&work_dir.to_string_lossy()),
            ps_escape(&target_exe.to_string_lossy()),
        );
        let encoded = ps_encode_command(&script);
        let out = hidden_cmd("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-EncodedCommand",
                &encoded,
            ])
            .output()
            .map_err(|e| format!("Kısayol oluşturulamadı: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "Kısayol oluşturma hatası: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        if !lnk_path.exists() {
            return Err(format!(
                "Kısayol dosyası doğrulanamadı: {}",
                lnk_path.display()
            ));
        }
        Ok(())
    }

    pub(super) fn resolve_desktop_dir() -> PathBuf {
        if let Ok(text) = ps_utf8_output("[Environment]::GetFolderPath('Desktop')")
            && !text.is_empty()
        {
            return PathBuf::from(text);
        }
        std::env::var_os("USERPROFILE")
            .map(|h| PathBuf::from(h).join("Desktop"))
            .unwrap_or_else(|| PathBuf::from("."))
    }

    fn resolve_common_desktop_dir() -> Option<PathBuf> {
        let text = ps_utf8_output("[Environment]::GetFolderPath('CommonDesktopDirectory')").ok()?;
        if text.is_empty() {
            None
        } else {
            Some(PathBuf::from(text))
        }
    }

    fn create_desktop_shortcut_with_fallback(
        target_exe: &Path,
        work_dir: &Path,
        allow_common_fallback: bool,
    ) {
        let user_lnk = resolve_desktop_dir().join(SHORTCUT_NAME);
        match create_shortcut(&user_lnk, target_exe, work_dir) {
            Ok(()) => {}
            Err(err) => {
                tracing::warn!("Kullanıcı masaüstü kısayolu oluşturulamadı ({}): {err}", user_lnk.display());
                if allow_common_fallback
                    && let Some(common_dir) = resolve_common_desktop_dir()
                {
                    let common_lnk = common_dir.join(SHORTCUT_NAME);
                    if let Err(err2) = create_shortcut(&common_lnk, target_exe, work_dir) {
                        tracing::warn!(
                            "Ortak masaüstü kısayolu da oluşturulamadı ({}): {err2}",
                            common_lnk.display()
                        );
                    }
                }
            }
        }
    }

    fn start_menu_shortcut_path(system_scope: bool) -> PathBuf {
        if system_scope {
            let pd = std::env::var_os("ProgramData")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
            pd.join(r"Microsoft\Windows\Start Menu\Programs")
                .join(SHORTCUT_NAME)
        } else {
            let ad = std::env::var_os("APPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."));
            ad.join(r"Microsoft\Windows\Start Menu\Programs")
                .join(SHORTCUT_NAME)
        }
    }

    fn reg_add_sz(key: &str, name: &str, value: &str) {
        let _ = hidden_cmd("reg")
            .args(["add", key, "/v", name, "/t", "REG_SZ", "/d", value, "/f"])
            .output();
    }

    fn reg_add_dword(key: &str, name: &str, value: u32) {
        let v = value.to_string();
        let _ = hidden_cmd("reg")
            .args(["add", key, "/v", name, "/t", "REG_DWORD", "/d", &v, "/f"])
            .output();
    }

    fn reg_delete_value(key: &str, name: &str) {
        let _ = hidden_cmd("reg")
            .args(["delete", key, "/v", name, "/f"])
            .output();
    }

    fn reg_delete_key(key: &str) {
        let _ = hidden_cmd("reg").args(["delete", key, "/f"]).output();
    }

    fn register_uninstall_entry(system_scope: bool, target_exe: &Path) {
        let key = if system_scope {
            format!(r"HKLM\Software\Microsoft\Windows\CurrentVersion\Uninstall\{UNINSTALL_KEY_NAME}")
        } else {
            format!(r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\{UNINSTALL_KEY_NAME}")
        };
        let install_loc = target_exe
            .parent()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        let exe_s = target_exe.to_string_lossy().to_string();
        let uninstall_cmd = format!("\"{exe_s}\" --uninstall");

        reg_add_sz(&key, "DisplayName", "MYL AI DESK");
        reg_add_sz(&key, "DisplayVersion", env!("CARGO_PKG_VERSION"));
        reg_add_sz(&key, "Publisher", "MYL AI DESK");
        reg_add_sz(&key, "InstallLocation", &install_loc);
        reg_add_sz(&key, "DisplayIcon", &format!("{exe_s},0"));
        reg_add_sz(&key, "UninstallString", &uninstall_cmd);
        reg_add_dword(&key, "NoModify", 1);
        reg_add_dword(&key, "NoRepair", 1);
    }

    fn register_scheduled_task(target_exe: &Path) -> bool {
        let tr = format!("\"{}\" --minimized", target_exe.to_string_lossy());
        let ok = hidden_cmd("schtasks")
            .args([
                "/Create", "/F", "/TN", TASK_NAME, "/SC", "ONLOGON", "/RL", "HIGHEST", "/TR", &tr,
            ])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if ok {
            let tune = format!(
                "$t = Get-ScheduledTask -TaskName '{}' -ErrorAction SilentlyContinue; \
                 if ($t) {{ \
                   $t.Settings.AllowStartIfOnBatteries = $true; \
                   $t.Settings.DontStopIfGoingOnBatteries = $true; \
                   $t.Settings.ExecutionTimeLimit = 'PT0S'; \
                   $t | Set-ScheduledTask | Out-Null \
                 }}",
                ps_escape(TASK_NAME)
            );
            let _ = hidden_cmd("powershell")
                .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &tune])
                .output();
        }
        ok
    }

    fn spawn_detached(exe: &Path) {
        let _ = Command::new(exe)
            .current_dir(exe.parent().unwrap_or_else(|| Path::new(".")))
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }

    fn spawn_user_desktop(exe: &Path) {
        // explorer.exe launches the installed binary under the normal interactive user desktop token.
        let _ = Command::new("explorer.exe").arg(exe).spawn();
    }

    fn schedule_exit_soon(ms: u64) {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(ms));
            std::process::exit(0);
        });
    }

    pub fn perform_install_direct(
        system_scope: bool,
        opts: &InstallOptions,
        do_relaunch: bool,
    ) -> Result<InstallResult, String> {
        let current = std::env::current_exe()
            .map_err(|e| format!("Çalışan dosya yolu alınamadı: {e}"))?;
        let target = if system_scope {
            system_install_path()
        } else {
            user_install_path()
        };
        let work_dir = target
            .parent()
            .ok_or_else(|| "Hedef dizin geçersiz.".to_string())?;

        if system_scope {
            // Stop LocalSystem service first so Program Files executable is never locked on replace.
            crate::win_service::stop_service();
        }
        copy_exe_replacing(&current, &target)?;

        let run_key = if system_scope {
            r"HKLM\Software\Microsoft\Windows\CurrentVersion\Run"
        } else {
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run"
        };

        let mut autostart_enabled = false;
        let mut service_installed = false;

        if opts.autostart {
            let run_val = format!("\"{}\" --minimized", target.to_string_lossy());
            autostart_enabled = true;
            if system_scope {
                // Remove stale per-user Run entry so Windows never launches two copies at logon.
                reg_delete_value(
                    r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                    REG_RUN_NAME,
                );
                service_installed = register_scheduled_task(&target);
                if service_installed {
                    reg_delete_value(
                        r"HKLM\Software\Microsoft\Windows\CurrentVersion\Run",
                        REG_RUN_NAME,
                    );
                } else {
                    reg_add_sz(run_key, REG_RUN_NAME, &run_val);
                }
            } else {
                reg_add_sz(run_key, REG_RUN_NAME, &run_val);
            }
        } else {
            reg_delete_value(run_key, REG_RUN_NAME);
            if system_scope {
                let _ = hidden_cmd("schtasks")
                    .args(["/Delete", "/TN", TASK_NAME, "/F"])
                    .output();
            }
        }

        if system_scope {
            if let Err(e) = crate::win_service::install_and_start_service(&target) {
                tracing::warn!("MYLAIDeskService kurulamadı: {e}");
                service_installed = false;
            } else {
                service_installed = crate::win_service::is_service_running();
            }
        }

        let start_lnk = start_menu_shortcut_path(system_scope);
        if let Err(e) = create_shortcut(&start_lnk, &target, work_dir) {
            tracing::warn!("Başlat menüsü kısayolu oluşturulamadı ({}): {e}", start_lnk.display());
        }

        if opts.desktop_shortcut {
            create_desktop_shortcut_with_fallback(&target, work_dir, system_scope);
        }

        register_uninstall_entry(system_scope, &target);

        let relaunching = do_relaunch && opts.relaunch && normalize_path_cmp(&current) != normalize_path_cmp(&target);
        if relaunching {
            crate::release_single_instance_lock();
            spawn_detached(&target);
            schedule_exit_soon(400);
        }

        let scope = if system_scope { "system" } else { "user" }.to_string();
        let message = if system_scope {
            if service_installed {
                "MYL AI DESK yönetici servisi ve otomatik başlatma ile Program Files dizinine kuruldu.".to_string()
            } else {
                "MYL AI DESK Program Files dizinine kuruldu ve otomatik başlatma etkinleştirildi.".to_string()
            }
        } else {
            "MYL AI DESK kullanıcı program dizinine kuruldu ve otomatik başlatma etkinleştirildi.".to_string()
        };

        Ok(InstallResult {
            installed_path: target.display().to_string(),
            scope,
            autostart_enabled,
            service_installed,
            relaunching,
            message,
        })
    }

    pub fn install_app(opts: InstallOptions) -> Result<InstallResult, String> {
        if opts.install_service {
            if is_elevated() {
                return perform_install_direct(true, &opts, true);
            }
            let current = std::env::current_exe()
                .map_err(|e| format!("Çalışan dosya yolu alınamadı: {e}"))?;
            let autostart_flag = if opts.autostart { "1" } else { "0" };
            // Always pass --shortcut=0 to the elevated child so we create the desktop shortcut
            // in the interactive non-elevated user's own Desktop context after elevation finishes.
            let script = format!(
                "$p = Start-Process -FilePath '{}' -ArgumentList @('--install-system','--autostart={}','--shortcut=0','--relaunch=0') -Verb RunAs -Wait -PassThru; exit $p.ExitCode",
                ps_escape(&current.to_string_lossy()),
                autostart_flag,
            );
            let out = hidden_cmd("powershell")
                .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &script])
                .output()
                .map_err(|e| format!("Yönetici izni başlatılamadı: {e}"))?;

            let target = system_install_path();
            if !out.status.success() || !target.exists() {
                return Err(
                    "Yönetici izni onaylanmadı veya kurulum iptal edildi. Yönetici olmadan kurmak için 'Yönetici servisi ile kur' seçeneğini kapatıp tekrar deneyin."
                        .to_string(),
                );
            }

            if opts.desktop_shortcut {
                let work_dir = target.parent().unwrap_or_else(|| Path::new("."));
                create_desktop_shortcut_with_fallback(&target, work_dir, true);
            }

            let service_installed = task_exists(TASK_NAME);
            let relaunching = opts.relaunch && normalize_path_cmp(&current) != normalize_path_cmp(&target);
            if relaunching {
                crate::release_single_instance_lock();
                spawn_user_desktop(&target);
                schedule_exit_soon(400);
            }

            Ok(InstallResult {
                installed_path: target.display().to_string(),
                scope: "system".to_string(),
                autostart_enabled: opts.autostart,
                service_installed,
                relaunching,
                message: if service_installed {
                    "MYL AI DESK yönetici servisi ve otomatik başlatma ile kuruldu.".to_string()
                } else {
                    "MYL AI DESK Program Files dizinine kuruldu.".to_string()
                },
            })
        } else {
            perform_install_direct(false, &opts, true)
        }
    }

    pub fn launch_installed_app() -> Result<(), String> {
        let status = get_install_status();
        let Some(path) = status.install_path else {
            return Err("Kurulu bir MYL AI DESK sürümü bulunamadı.".to_string());
        };
        let target = PathBuf::from(&path);
        if !target.exists() {
            return Err("Kurulu dosya bulunamadı.".to_string());
        }
        crate::release_single_instance_lock();
        spawn_detached(&target);
        schedule_exit_soon(350);
        Ok(())
    }

    pub fn uninstall_app_core(exit_after: bool) -> Result<String, String> {
        let current = std::env::current_exe().unwrap_or_default();
        let current_norm = normalize_path_cmp(&current);
        let sys_path = system_install_path();
        let usr_path = user_install_path();

        // Remove autostart & scheduled task
        reg_delete_value(
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
            REG_RUN_NAME,
        );
        reg_delete_value(
            r"HKLM\Software\Microsoft\Windows\CurrentVersion\Run",
            REG_RUN_NAME,
        );
        let _ = hidden_cmd("schtasks")
            .args(["/Delete", "/TN", TASK_NAME, "/F"])
            .output();
        crate::win_service::stop_and_delete_service();

        // Remove Uninstall registry entries
        reg_delete_key(&format!(
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\{UNINSTALL_KEY_NAME}"
        ));
        reg_delete_key(&format!(
            r"HKLM\Software\Microsoft\Windows\CurrentVersion\Uninstall\{UNINSTALL_KEY_NAME}"
        ));

        // Remove shortcuts
        let _ = fs::remove_file(start_menu_shortcut_path(false));
        let _ = fs::remove_file(start_menu_shortcut_path(true));
        let desktop_lnk = resolve_desktop_dir().join(SHORTCUT_NAME);
        let _ = fs::remove_file(desktop_lnk);
        if let Some(common_dir) = resolve_common_desktop_dir() {
            let _ = fs::remove_file(common_dir.join(SHORTCUT_NAME));
        }

        let running_from_sys = current_norm == normalize_path_cmp(&sys_path);
        let running_from_usr = current_norm == normalize_path_cmp(&usr_path);

        if running_from_sys || running_from_usr {
            let target = if running_from_sys { &sys_path } else { &usr_path };
            let dir = target.parent().unwrap_or_else(|| Path::new("."));
            let cmd_line = format!(
                "ping 127.0.0.1 -n 3 > nul & del /F /Q \"{}\" & rmdir /S /Q \"{}\"",
                target.to_string_lossy(),
                dir.to_string_lossy()
            );
            let _ = hidden_cmd("cmd").args(["/C", &cmd_line]).spawn();
            if exit_after {
                schedule_exit_soon(350);
            }
            return Ok("MYL AI DESK sistemden kaldırılıyor...".to_string());
        }

        // Not running from installed path: delete installed dirs immediately if present.
        if usr_path.exists()
            && let Some(dir) = usr_path.parent()
        {
            let _ = fs::remove_dir_all(dir);
        }
        if sys_path.exists()
            && let Some(dir) = sys_path.parent()
        {
            let _ = fs::remove_dir_all(dir);
        }

        Ok("MYL AI DESK kurulumu ve otomatik başlatma kayıtları kaldırıldı.".to_string())
    }

    pub fn handle_cli_flags_if_any() -> Option<i32> {
        let args: Vec<String> = std::env::args().skip(1).collect();
        if args.iter().any(|a| a == "--service") {
            return Some(crate::win_service::run_windows_service());
        }
        if args.iter().any(|a| a == "--desktop-helper") {
            return Some(crate::win_service::run_desktop_helper());
        }
        if args.iter().any(|a| a == "--ensure-service") {
            let exe = std::env::current_exe().unwrap_or_else(|_| system_install_path());
            return match crate::win_service::install_and_start_service(&exe) {
                Ok(()) => Some(0),
                Err(_) => Some(1),
            };
        }
        if args.iter().any(|a| a == "--install-system") {
            let autostart = !args.iter().any(|a| a == "--autostart=0");
            let desktop_shortcut = args.iter().any(|a| a == "--shortcut=1");
            let relaunch = args.iter().any(|a| a == "--relaunch=1");
            let opts = InstallOptions {
                autostart,
                desktop_shortcut,
                install_service: true,
                relaunch,
            };
            return match perform_install_direct(true, &opts, false) {
                Ok(_) => {
                    if relaunch {
                        spawn_user_desktop(&system_install_path());
                    }
                    Some(0)
                }
                Err(_) => Some(1),
            };
        }
        if args.iter().any(|a| a == "--uninstall") {
            return match uninstall_app_core(false) {
                Ok(_) => Some(0),
                Err(_) => Some(1),
            };
        }
        None
    }
}

#[cfg(windows)]
pub use win::{
    get_install_status, handle_cli_flags_if_any, install_app, launch_installed_app,
};

#[cfg(windows)]
pub fn uninstall_app() -> Result<String, String> {
    win::uninstall_app_core(true)
}

#[cfg(target_os = "macos")]
mod mac {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;
    use std::process::Command;

    const APP_BUNDLE_NAME: &str = "MYL AI DESK.app";
    const LAUNCH_AGENT_LABEL: &str = "com.myl.aidesk";

    fn home_dir() -> PathBuf {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/tmp"))
    }

    fn system_app_path() -> PathBuf {
        PathBuf::from("/Applications").join(APP_BUNDLE_NAME)
    }

    fn user_app_path() -> PathBuf {
        home_dir().join("Applications").join(APP_BUNDLE_NAME)
    }

    fn launch_agent_plist() -> PathBuf {
        home_dir()
            .join("Library")
            .join("LaunchAgents")
            .join(format!("{LAUNCH_AGENT_LABEL}.plist"))
    }

    fn running_app_bundle() -> Option<PathBuf> {
        let exe = std::env::current_exe().ok()?;
        exe.ancestors()
            .find(|p| p.extension().and_then(|s| s.to_str()) == Some("app"))
            .map(|p| p.to_path_buf())
    }

    fn xml_escape(s: &str) -> String {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    }

    pub fn get_install_status() -> InstallStatus {
        let sys = system_app_path();
        let usr = user_app_path();
        let running = running_app_bundle();
        let current_exe = std::env::current_exe()
            .map(|p| p.display().to_string())
            .unwrap_or_default();

        let (installed_path, scope) = if sys.is_dir() {
            (Some(sys), "system")
        } else if usr.is_dir() {
            (Some(usr), "user")
        } else {
            (None, "portable")
        };

        let running_from_installed = match (&running, &installed_path) {
            (Some(r), Some(i)) => r == i,
            _ => false,
        };
        let agent_exists = launch_agent_plist().is_file();

        let is_installed = installed_path.is_some();
        InstallStatus {
            is_installed,
            running_from_installed,
            install_path: installed_path.map(|p| p.display().to_string()),
            current_exe,
            autostart_enabled: agent_exists,
            service_installed: agent_exists,
            scope: if is_installed {
                scope.to_string()
            } else {
                "portable".to_string()
            },
        }
    }

    pub fn install_app(opts: InstallOptions) -> Result<InstallResult, String> {
        let src_app = running_app_bundle()
            .ok_or_else(|| "Kurulum için uygulamayı .app paketinden çalıştırın.".to_string())?;
        let sys = system_app_path();
        let usr = user_app_path();

        let (target_app, scope) = if src_app == sys {
            (sys, "system".to_string())
        } else if src_app == usr {
            (usr, "user".to_string())
        } else {
            let sys_copy = Command::new("/usr/bin/ditto")
                .arg(&src_app)
                .arg(&sys)
                .status();
            if sys_copy.map(|s| s.success()).unwrap_or(false) {
                (sys, "system".to_string())
            } else {
                let usr_parent = usr
                    .parent()
                    .ok_or_else(|| "Hedef klasör belirlenemedi.".to_string())?;
                fs::create_dir_all(usr_parent)
                    .map_err(|e| format!("~/Applications oluşturulamadı: {e}"))?;
                let _ = fs::remove_dir_all(&usr);
                let usr_status = Command::new("/usr/bin/ditto")
                    .arg(&src_app)
                    .arg(&usr)
                    .status()
                    .map_err(|e| format!("Uygulama kopyalanamadı: {e}"))?;
                if !usr_status.success() {
                    return Err("MYL AI DESK.app kopyalanamadı.".to_string());
                }
                (usr, "user".to_string())
            }
        };

        let _ = Command::new("/usr/bin/xattr")
            .args(["-cr"])
            .arg(&target_app)
            .status();

        let plist_path = launch_agent_plist();
        let autostart_enabled = if opts.autostart || opts.install_service {
            let exe_path = target_app
                .join("Contents")
                .join("MacOS")
                .join("myl-ai-desk");
            if let Some(parent) = plist_path.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("LaunchAgents klasörü oluşturulamadı: {e}"))?;
            }
            let plist = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{LAUNCH_AGENT_LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{exe}</string>
    <string>--minimized</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <false/>
</dict>
</plist>
"#,
                exe = xml_escape(&exe_path.display().to_string()),
            );
            fs::write(&plist_path, plist)
                .map_err(|e| format!("LaunchAgent yazılamadı: {e}"))?;
            let _ = Command::new("/bin/launchctl")
                .args(["unload", "-w"])
                .arg(&plist_path)
                .status();
            let _ = Command::new("/bin/launchctl")
                .args(["load", "-w"])
                .arg(&plist_path)
                .status();
            true
        } else {
            if plist_path.is_file() {
                let _ = Command::new("/bin/launchctl")
                    .args(["unload", "-w"])
                    .arg(&plist_path)
                    .status();
                let _ = fs::remove_file(&plist_path);
            }
            false
        };

        if opts.desktop_shortcut {
            let desktop_link = home_dir().join("Desktop").join(APP_BUNDLE_NAME);
            if desktop_link.symlink_metadata().is_ok() {
                let _ = fs::remove_file(&desktop_link);
            }
            let _ = symlink(&target_app, &desktop_link);
        }

        let relaunching = opts.relaunch && src_app != target_app;
        if relaunching {
            let _ = Command::new("/usr/bin/open")
                .args(["-n"])
                .arg(&target_app)
                .spawn();
        }

        Ok(InstallResult {
            installed_path: target_app.display().to_string(),
            scope,
            autostart_enabled,
            service_installed: autostart_enabled,
            relaunching,
            message: format!(
                "MYL AI DESK macOS üzerine kuruldu: {}",
                target_app.display()
            ),
        })
    }

    pub fn launch_installed_app() -> Result<(), String> {
        let sys = system_app_path();
        let usr = user_app_path();
        let target = if sys.is_dir() {
            sys
        } else if usr.is_dir() {
            usr
        } else {
            return Err("Kurulu MYL AI DESK.app bulunamadı.".to_string());
        };
        Command::new("/usr/bin/open")
            .arg(&target)
            .spawn()
            .map_err(|e| format!("Uygulama başlatılamadı: {e}"))?;
        Ok(())
    }

    pub fn uninstall_app() -> Result<String, String> {
        let plist_path = launch_agent_plist();
        if plist_path.is_file() {
            let _ = Command::new("/bin/launchctl")
                .args(["unload", "-w"])
                .arg(&plist_path)
                .status();
            let _ = fs::remove_file(&plist_path);
        }
        let desktop_link = home_dir().join("Desktop").join(APP_BUNDLE_NAME);
        if desktop_link
            .symlink_metadata()
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false)
        {
            let _ = fs::remove_file(&desktop_link);
        }
        let running = running_app_bundle();
        for candidate in [system_app_path(), user_app_path()] {
            if candidate.is_dir() && running.as_ref() != Some(&candidate) {
                let _ = fs::remove_dir_all(&candidate);
            }
        }
        Ok("MYL AI DESK otomatik başlatma ve kurulum kayıtları kaldırıldı.".to_string())
    }

    pub fn handle_cli_flags_if_any() -> Option<i32> {
        None
    }
}

#[cfg(target_os = "macos")]
pub use mac::{
    get_install_status, handle_cli_flags_if_any, install_app, launch_installed_app, uninstall_app,
};

#[cfg(not(any(windows, target_os = "macos")))]
pub fn get_install_status() -> InstallStatus {
    let current = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    InstallStatus {
        is_installed: false,
        running_from_installed: false,
        install_path: None,
        current_exe: current,
        autostart_enabled: false,
        service_installed: false,
        scope: "portable".to_string(),
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn install_app(_opts: InstallOptions) -> Result<InstallResult, String> {
    Err("Otomatik kurulum bu platformda henüz desteklenmiyor.".to_string())
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn launch_installed_app() -> Result<(), String> {
    Err("Bu platformda desteklenmiyor.".to_string())
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn uninstall_app() -> Result<String, String> {
    Err("Bu platformda desteklenmiyor.".to_string())
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn handle_cli_flags_if_any() -> Option<i32> {
    None
}

#[cfg(all(test, windows))]
mod tests {
    use super::win::*;

    #[test]
    fn utf16_encoded_command_preserves_turkish_chars() {
        let encoded = ps_encode_command("Write-Output 'Masaüstü'");
        assert!(!encoded.is_empty());
        assert_eq!(base64_encode(b"MYL"), "TVlM");
        assert_eq!(base64_encode(b"a"), "YQ==");
        assert_eq!(base64_encode(b"ab"), "YWI=");
        let echoed = ps_utf8_output("Write-Output 'Masaüstü'").expect("ps_utf8_output");
        assert_eq!(echoed, "Masaüstü");
    }

    #[test]
    fn resolve_desktop_dir_returns_existing_dir() {
        let dir = resolve_desktop_dir();
        assert!(dir.is_dir(), "expected desktop dir to exist: {}", dir.display());
    }
}
