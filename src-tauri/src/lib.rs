pub mod captive_portal;
pub mod client;
pub mod clipboard_files;
pub mod commands;
pub mod host;
pub mod http_tunnel;
pub mod installer;
pub mod local_ws;
pub mod recovery_pdf;
pub mod registry;
pub mod state;
pub mod updater;
pub mod webview2_shim;
#[cfg(windows)]
pub mod win_service;
pub mod ws_relay;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Emitter, Manager};
use tracing::info;
use tracing_subscriber::EnvFilter;

use crate::state::AppState;

pub struct QuitFlag(pub Arc<AtomicBool>);

pub struct PendingUpdateState(pub Arc<tokio::sync::RwLock<Option<updater::UpdateInfo>>>);

pub struct AutoUpdateCancelState(pub Arc<tokio::sync::RwLock<Option<String>>>);

fn is_window_in_background(app: &tauri::AppHandle) -> bool {
    match app.get_webview_window("main") {
        None => true,
        Some(win) => {
            let visible = win.is_visible().unwrap_or(false);
            let minimized = win.is_minimized().unwrap_or(false);
            !visible || minimized
        }
    }
}

fn show_main_window(app: &tauri::AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_always_on_top(true);
        let _ = win.set_focus();
        let _ = win.set_always_on_top(false);
    }
}

fn parse_data_dir_arg() -> Option<PathBuf> {
    let args: Vec<String> = std::env::args().collect();
    let mut iter = args.iter().skip(1);
    while let Some(arg) = iter.next() {
        if arg == "--data-dir" {
            if let Some(p) = iter.next() {
                return Some(PathBuf::from(p));
            }
        } else if let Some(rest) = arg.strip_prefix("--data-dir=") {
            return Some(PathBuf::from(rest));
        }
    }
    None
}

fn default_data_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return PathBuf::from(appdata).join("MYL AI DESK");
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("MYL AI DESK");
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
            return PathBuf::from(xdg).join("myl-ai-desk");
        }
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(".config").join("myl-ai-desk");
        }
    }
    PathBuf::from(".myl-ai-desk-data")
}

#[cfg(windows)]
fn trim_working_set_hint() {
    use windows::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
    unsafe {
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

#[cfg(windows)]
mod single_instance {
    use std::sync::atomic::{AtomicIsize, Ordering};
    use tauri::AppHandle;
    use windows::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HLOCAL, LocalFree,
    };
    use windows::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
    use windows::Win32::System::Threading::{
        CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, SetEvent,
        WaitForSingleObject,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, SW_RESTORE, SetForegroundWindow, ShowWindow,
    };
    use windows::core::PCWSTR;

    // Cross-integrity DACL so elevated (Program Files) and non-elevated launches always share the lock.
    const SINGLE_INSTANCE_MUTEX: &str = "Local\\MYL-AI-DESK-SingleInstance-v1";
    const SHOW_WINDOW_EVENT: &str = "Local\\MYL-AI-DESK-ShowWindow-v1";
    const CROSS_INTEGRITY_SDDL: &str =
        "D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;IU)S:(ML;;NW;;;ME)";

    static MUTEX_HANDLE: AtomicIsize = AtomicIsize::new(0);
    static EVENT_HANDLE: AtomicIsize = AtomicIsize::new(0);

    fn to_wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn bring_existing_window_to_front() {
        unsafe {
            let event_name = to_wide_null(SHOW_WINDOW_EVENT);
            if let Ok(h_ev) = OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(event_name.as_ptr())) {
                let _ = SetEvent(h_ev);
                let _ = CloseHandle(h_ev);
            }
            let title = to_wide_null("MYL AI DESK");
            if let Ok(hwnd) = FindWindowW(PCWSTR::null(), PCWSTR(title.as_ptr()))
                && !hwnd.is_invalid()
            {
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(hwnd);
            }
        }
    }

    pub fn acquire(start_minimized: bool) -> bool {
        // Allow isolated automated runs using an explicit --data-dir to coexist.
        if std::env::args()
            .skip(1)
            .any(|a| a == "--data-dir" || a.starts_with("--data-dir="))
        {
            return true;
        }
        unsafe {
            let mutex_name = to_wide_null(SINGLE_INSTANCE_MUTEX);
            let event_name = to_wide_null(SHOW_WINDOW_EVENT);
            let sddl = to_wide_null(CROSS_INTEGRITY_SDDL);
            let mut sd = PSECURITY_DESCRIPTOR::default();
            let sd_ok = ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(sddl.as_ptr()),
                SDDL_REVISION_1,
                &mut sd,
                None,
            )
            .is_ok();
            let sa = if sd_ok {
                Some(SECURITY_ATTRIBUTES {
                    nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                    lpSecurityDescriptor: sd.0,
                    bInheritHandle: false.into(),
                })
            } else {
                None
            };
            let sa_ptr = sa.as_ref().map(|s| s as *const SECURITY_ATTRIBUTES);

            let h_mutex = match CreateMutexW(sa_ptr, true, PCWSTR(mutex_name.as_ptr())) {
                Ok(h) => h,
                Err(_) => {
                    // ERROR_ACCESS_DENIED means an elevated instance already owns the mutex!
                    if sd_ok && !sd.0.is_null() {
                        let _ = LocalFree(Some(HLOCAL(sd.0)));
                    }
                    if !start_minimized {
                        bring_existing_window_to_front();
                    }
                    return false;
                }
            };
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = CloseHandle(h_mutex);
                if sd_ok && !sd.0.is_null() {
                    let _ = LocalFree(Some(HLOCAL(sd.0)));
                }
                if !start_minimized {
                    bring_existing_window_to_front();
                }
                return false;
            }
            MUTEX_HANDLE.store(h_mutex.0 as isize, Ordering::SeqCst);
            if let Ok(h_ev) = CreateEventW(sa_ptr, false, false, PCWSTR(event_name.as_ptr())) {
                EVENT_HANDLE.store(h_ev.0 as isize, Ordering::SeqCst);
            }
            if sd_ok && !sd.0.is_null() {
                let _ = LocalFree(Some(HLOCAL(sd.0)));
            }
            true
        }
    }

    pub fn release() {
        let ev = EVENT_HANDLE.swap(0, Ordering::SeqCst);
        if ev != 0 {
            unsafe {
                let h = HANDLE(ev as *mut _);
                let _ = SetEvent(h);
                let _ = CloseHandle(h);
            }
        }
        let mtx = MUTEX_HANDLE.swap(0, Ordering::SeqCst);
        if mtx != 0 {
            unsafe {
                let _ = CloseHandle(HANDLE(mtx as *mut _));
            }
        }
    }

    pub fn start_wake_listener(app: AppHandle) {
        if EVENT_HANDLE.load(Ordering::SeqCst) == 0 {
            return;
        }
        std::thread::spawn(move || {
            loop {
                let raw = EVENT_HANDLE.load(Ordering::SeqCst);
                if raw == 0 {
                    break;
                }
                unsafe {
                    let _ = WaitForSingleObject(HANDLE(raw as *mut _), INFINITE);
                }
                if EVENT_HANDLE.load(Ordering::SeqCst) == 0 {
                    break;
                }
                super::show_main_window(&app);
            }
        });
    }
}

#[cfg(windows)]
pub fn release_single_instance_lock() {
    single_instance::release();
}

#[cfg(not(windows))]
pub fn release_single_instance_lock() {}

#[cfg(windows)]
fn acquire_single_instance(start_minimized: bool) -> bool {
    single_instance::acquire(start_minimized)
}

#[cfg(target_os = "macos")]
mod mac_single_instance {
    use std::fs::{self, File, OpenOptions};
    use std::os::unix::io::AsRawFd;
    use std::sync::Mutex;

    const LOCK_EX: i32 = 2;
    const LOCK_NB: i32 = 4;

    unsafe extern "C" {
        fn flock(fd: i32, operation: i32) -> i32;
    }

    static LOCK_FILE: Mutex<Option<File>> = Mutex::new(None);

    pub fn acquire(start_minimized: bool) -> bool {
        if std::env::args()
            .skip(1)
            .any(|a| a == "--data-dir" || a.starts_with("--data-dir="))
        {
            return true;
        }
        let dir = super::default_data_dir();
        let _ = fs::create_dir_all(&dir);
        let path = dir.join(".instance.lock");
        let Ok(file) = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&path)
        else {
            return true;
        };
        let rc = unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) };
        if rc != 0 {
            if !start_minimized {
                let _ = std::process::Command::new("/usr/bin/open")
                    .args(["-a", "MYL AI DESK"])
                    .spawn();
            }
            return false;
        }
        if let Ok(mut guard) = LOCK_FILE.lock() {
            *guard = Some(file);
        }
        true
    }
}

#[cfg(target_os = "macos")]
fn acquire_single_instance(start_minimized: bool) -> bool {
    mac_single_instance::acquire(start_minimized)
}

#[cfg(not(any(windows, target_os = "macos")))]
fn acquire_single_instance(_start_minimized: bool) -> bool {
    true
}

#[cfg(windows)]
fn start_single_instance_wake_listener(app: tauri::AppHandle) {
    single_instance::start_wake_listener(app);
}

#[cfg(not(windows))]
fn start_single_instance_wake_listener(_app: tauri::AppHandle) {}

pub fn run() {
    webview2_shim::ensure_linked();

    if let Some(code) = installer::handle_cli_flags_if_any() {
        std::process::exit(code);
    }

    let start_minimized = std::env::args().any(|a| a == "--minimized");
    if !acquire_single_instance(start_minimized) {
        std::process::exit(0);
    }

    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .try_init();

    let data_dir = parse_data_dir_arg().unwrap_or_else(default_data_dir);
    info!("MYL AI DESK data directory: {}", data_dir.display());

    let app_state = Arc::new(AppState::init(data_dir).expect("Failed to initialize AppState"));
    let quit_flag = Arc::new(AtomicBool::new(false));
    let pending_update = Arc::new(tokio::sync::RwLock::new(None::<updater::UpdateInfo>));
    let auto_update_cancel = Arc::new(tokio::sync::RwLock::new(None::<String>));
    let tray_quit_flag = Arc::clone(&quit_flag);
    let tray_state = Arc::clone(&app_state);
    let tray_pending = Arc::clone(&pending_update);
    let upd_quit_flag = Arc::clone(&quit_flag);
    let upd_cancel = Arc::clone(&auto_update_cancel);

    tauri::Builder::default()
        .manage(Arc::clone(&app_state))
        .manage(QuitFlag(Arc::clone(&quit_flag)))
        .manage(PendingUpdateState(Arc::clone(&pending_update)))
        .manage(AutoUpdateCancelState(Arc::clone(&auto_update_cancel)))
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                let allow_quit = window
                    .app_handle()
                    .state::<QuitFlag>()
                    .0
                    .load(Ordering::SeqCst);
                if !allow_quit {
                    api.prevent_close();
                    let _ = window.hide();
                    #[cfg(windows)]
                    trim_working_set_hint();
                }
            }
        })
        .setup(move |app| {
            start_single_instance_wake_listener(app.handle().clone());
            if start_minimized && let Some(win) = app.get_webview_window("main") {
                let _ = win.hide();
            }

            // Build AnyDesk-style system tray icon & context menu.
            let m_open = MenuItem::with_id(app, "tray_open", "MYL AI DESK'i Aç", true, None::<&str>)?;
            let m_new =
                MenuItem::with_id(app, "tray_new_connect", "Yeni Bağlantı...", true, None::<&str>)?;
            let m_update = MenuItem::with_id(
                app,
                "tray_update",
                "Güncellemeleri Kontrol Et",
                true,
                None::<&str>,
            )?;
            let sep1 = PredefinedMenuItem::separator(app)?;
            let m_disc = MenuItem::with_id(
                app,
                "tray_disconnect_all",
                "Aktif Bağlantıları Sonlandır",
                true,
                None::<&str>,
            )?;
            let sep2 = PredefinedMenuItem::separator(app)?;
            let m_quit =
                MenuItem::with_id(app, "tray_quit", "Programı Sonlandır", true, None::<&str>)?;
            let tray_menu = Menu::with_items(
                app,
                &[&m_open, &m_new, &m_update, &sep1, &m_disc, &sep2, &m_quit],
            )?;

            let mut tray_builder = TrayIconBuilder::with_id("main-tray")
                .tooltip("MYL AI DESK — Arka planda çalışıyor")
                .menu(&tray_menu)
                .show_menu_on_left_click(false)
                .on_tray_icon_event(|tray, event| match event {
                    TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    }
                    | TrayIconEvent::DoubleClick {
                        button: MouseButton::Left,
                        ..
                    } => {
                        show_main_window(tray.app_handle());
                    }
                    _ => {}
                })
                .on_menu_event({
                    let flag = Arc::clone(&tray_quit_flag);
                    let st = Arc::clone(&tray_state);
                    let pend = Arc::clone(&tray_pending);
                    move |app, event| match event.id().as_ref() {
                        "tray_open" => {
                            show_main_window(app);
                        }
                        "tray_new_connect" => {
                            show_main_window(app);
                            let _ = app.emit("tray-new-connection", ());
                        }
                        "tray_update" => {
                            let app_c = app.clone();
                            let st_c = Arc::clone(&st);
                            let flag_c = Arc::clone(&flag);
                            let pend_c = Arc::clone(&pend);
                            tauri::async_runtime::spawn(async move {
                                let cached = pend_c.read().await.clone();
                                if let Some(info) = cached
                                    && info.update_available
                                    && let Some(url) = info.download_url
                                {
                                    let _ = updater::download_and_apply_update(
                                        url,
                                        info.latest_version,
                                        app_c,
                                        st_c,
                                        flag_c,
                                    )
                                    .await;
                                } else {
                                    let reg_url = st_c.current_settings().registry_url;
                                    if let Ok(info) = updater::check_for_update(&reg_url).await {
                                        if info.update_available {
                                            *pend_c.write().await = Some(info.clone());
                                            let _ = app_c.emit("update-available", &info);
                                        }
                                        show_main_window(&app_c);
                                    }
                                }
                            });
                        }
                        "tray_disconnect_all" => {
                            let st_c = Arc::clone(&st);
                            let app_c = app.clone();
                            tauri::async_runtime::spawn(async move {
                                st_c.disconnect_all_sessions().await;
                                let _ = app_c.emit("tray-disconnect-all", ());
                            });
                        }
                        "tray_quit" => {
                            flag.store(true, Ordering::SeqCst);
                            let st_c = Arc::clone(&st);
                            tauri::async_runtime::block_on(async move {
                                let _ = tokio::time::timeout(
                                    std::time::Duration::from_secs(2),
                                    st_c.disconnect_all_sessions(),
                                )
                                .await;
                            });
                            let _ = app.remove_tray_by_id("main-tray");
                            release_single_instance_lock();
                            app.exit(0);
                        }
                        _ => {}
                    }
                });

            if let Some(icon) = app.default_window_icon().cloned() {
                tray_builder = tray_builder.icon(icon);
            }
            let tray_handle = tray_builder.build(app)?;

            // Periodic background update checker (startup + every 3 minutes)
            let upd_app = app.handle().clone();
            let upd_state = Arc::clone(&app_state);
            let upd_pending = Arc::clone(&pending_update);
            let upd_item = m_update.clone();
            let upd_tray = tray_handle.clone();
            let upd_quit = Arc::clone(&upd_quit_flag);
            let upd_cancel_ref = Arc::clone(&upd_cancel);
            tauri::async_runtime::spawn(async move {
                let mut last_notified: Option<String> = None;
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                loop {
                    let reg_url = upd_state.current_settings().registry_url;
                    if let Ok(info) = updater::check_for_update(&reg_url).await
                        && info.update_available
                        && last_notified.as_deref() != Some(info.latest_version.as_str())
                    {
                        last_notified = Some(info.latest_version.clone());
                        *upd_pending.write().await = Some(info.clone());
                        let _ = upd_item.set_text(format!(
                            "Güncelleme Var (v{}) — Şimdi Kur",
                            info.latest_version
                        ));
                        let _ = upd_tray.set_tooltip(Some(format!(
                            "MYL AI DESK — Yeni güncelleme hazır: v{}",
                            info.latest_version
                        )));
                        let _ = upd_app.emit("update-available", &info);
                        if let Some(w) = upd_app.get_webview_window("main") {
                            let _ = w.request_user_attention(Some(
                                tauri::UserAttentionType::Informational,
                            ));
                        }

                        // Show native OS / tray toast ONLY when the window is minimized or hidden in tray.
                        if is_window_in_background(&upd_app) {
                            let auto_enabled = upd_state.current_settings().auto_update;
                            let cancelled = upd_cancel_ref.read().await.as_deref()
                                == Some(info.latest_version.as_str());
                            let can_auto = auto_enabled
                                && !cancelled
                                && info.download_url.is_some()
                                && !updater::should_skip_background_auto_update(
                                    &upd_state.data_dir,
                                    &info.current_version,
                                    &info.latest_version,
                                );

                            if can_auto {
                                updater::show_tray_update_notification(
                                    &upd_state.data_dir,
                                    &format!(
                                        "MYL AI DESK — Otomatik Güncelleme (v{})",
                                        info.latest_version
                                    ),
                                    &format!(
                                        "Yeni sürüm (v{}) algılandı. Uygulama 20 saniye içinde otomatik güncellenip yeniden başlatılacak.",
                                        info.latest_version
                                    ),
                                );
                                let app_bg = upd_app.clone();
                                let st_bg = Arc::clone(&upd_state);
                                let quit_bg = Arc::clone(&upd_quit);
                                let cancel_bg = Arc::clone(&upd_cancel_ref);
                                let info_bg = info.clone();
                                tokio::spawn(async move {
                                    for _ in 0..20 {
                                        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                                        if !st_bg.current_settings().auto_update
                                            || cancel_bg.read().await.as_deref()
                                                == Some(info_bg.latest_version.as_str())
                                            || updater::is_update_in_progress()
                                        {
                                            return;
                                        }
                                    }
                                    if let Some(url) = info_bg.download_url {
                                        updater::record_background_auto_update_attempt(
                                            &st_bg.data_dir,
                                            &info_bg.current_version,
                                            &info_bg.latest_version,
                                        );
                                        let _ = updater::download_and_apply_update(
                                            url,
                                            info_bg.latest_version,
                                            app_bg,
                                            st_bg,
                                            quit_bg,
                                        )
                                        .await;
                                    }
                                });
                            } else {
                                updater::show_tray_update_notification(
                                    &upd_state.data_dir,
                                    &format!(
                                        "MYL AI DESK — Yeni Güncelleme (v{})",
                                        info.latest_version
                                    ),
                                    &format!(
                                        "Yeni sürüm hazır (v{}). Saat yanındaki simgeden veya uygulamayı açarak güncelleyebilirsiniz.",
                                        info.latest_version
                                    ),
                                );
                            }
                        }
                    }
                    tokio::time::sleep(std::time::Duration::from_secs(180)).await;
                }
            });

            let handle = app.handle().clone();
            let state = Arc::clone(&app_state);
            tauri::async_runtime::spawn(async move {
                state.start_networking(handle).await;
            });

            #[cfg(windows)]
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(6)).await;
                trim_working_set_hint();
            });

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_bootstrap_state,
            commands::get_install_status,
            commands::install_app,
            commands::launch_installed_app,
            commands::uninstall_app,
            commands::republish_directory,
            commands::diagnose_network,
            commands::set_alias,
            commands::check_alias_availability,
            commands::claim_alias,
            commands::request_alias_recovery,
            commands::confirm_alias_recovery,
            commands::dismiss_alias_prompt,
            commands::update_settings,
            commands::set_unattended_password,
            commands::save_folder,
            commands::delete_folder,
            commands::save_device,
            commands::delete_device,
            commands::save_device_password,
            commands::toggle_favorite,
            commands::remove_trusted_peer,
            commands::list_network_peers,
            commands::check_peers_online_status,
            commands::check_app_update,
            commands::install_app_update,
            commands::cancel_auto_update,
            commands::connect_remote,
            commands::disconnect_remote,
            commands::send_input,
            commands::select_monitor,
            commands::set_session_quality,
            commands::adapt_remote_resolution,
            commands::set_auto_detect_link,
            commands::sync_clipboard,
            commands::respond_incoming,
            commands::disconnect_host_session,
            commands::save_recovery_key_file,
            commands::reply_admin_message,
            commands::get_captive_portal_state,
            commands::save_captive_portal_config,
            commands::test_captive_portal_now,
            commands::open_external_url,
            commands::request_switch_sides,
            commands::restart_remote_host,
            commands::mark_remote_clipboard_active,
            commands::sync_clipboard_files,
            commands::save_remote_screenshot,
            commands::start_recording_file,
            commands::append_recording_chunk,
            commands::finish_recording_file,
            commands::open_file_location,
        ])
        .run(tauri::generate_context!())
        .expect("error while running MYL AI DESK");
}

#[cfg(test)]
mod tests {
    #[test]
    fn embedded_index_html_decompresses_cleanly() {
        let ctx: tauri::Context<tauri::Wry> = tauri::generate_context!();
        let asset = ctx
            .assets()
            .get(&"index.html".into())
            .expect("index.html must exist and decompress cleanly from embedded Tauri assets");
        let html = String::from_utf8(asset.into_owned()).expect("index.html must be valid UTF-8");
        assert!(html.contains("<div id=\"root\">"), "index.html missing root div");
        assert!(html.contains("MYL AI DESK"), "index.html missing title");
    }
}
