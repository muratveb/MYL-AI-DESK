pub mod client;
pub mod commands;
pub mod host;
pub mod http_tunnel;
pub mod installer;
pub mod recovery_pdf;
pub mod registry;
pub mod state;
pub mod updater;
pub mod webview2_shim;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Emitter, Manager};
use tracing::info;
use tracing_subscriber::EnvFilter;

use crate::state::AppState;

pub(crate) struct QuitFlag(pub(crate) Arc<AtomicBool>);

fn show_main_window(app: &tauri::AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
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

pub fn run() {
    webview2_shim::ensure_linked();

    if let Some(code) = installer::handle_cli_flags_if_any() {
        std::process::exit(code);
    }

    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .try_init();

    let start_minimized = std::env::args().any(|a| a == "--minimized");
    let data_dir = parse_data_dir_arg().unwrap_or_else(default_data_dir);
    info!("MYL AI DESK data directory: {}", data_dir.display());

    let app_state = Arc::new(AppState::init(data_dir).expect("Failed to initialize AppState"));
    let quit_flag = Arc::new(AtomicBool::new(false));
    let tray_quit_flag = Arc::clone(&quit_flag);
    let tray_state = Arc::clone(&app_state);

    tauri::Builder::default()
        .manage(Arc::clone(&app_state))
        .manage(QuitFlag(Arc::clone(&quit_flag)))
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
            if start_minimized && let Some(win) = app.get_webview_window("main") {
                let _ = win.hide();
            }

            // Build AnyDesk-style system tray icon & context menu.
            let m_open = MenuItem::with_id(app, "tray_open", "MYL AI DESK'i Aç", true, None::<&str>)?;
            let m_new =
                MenuItem::with_id(app, "tray_new_connect", "Yeni Bağlantı...", true, None::<&str>)?;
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
            let tray_menu =
                Menu::with_items(app, &[&m_open, &m_new, &sep1, &m_disc, &sep2, &m_quit])?;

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
                    move |app, event| match event.id().as_ref() {
                        "tray_open" => {
                            show_main_window(app);
                        }
                        "tray_new_connect" => {
                            show_main_window(app);
                            let _ = app.emit("tray-new-connection", ());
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
                            app.exit(0);
                        }
                        _ => {}
                    }
                });

            if let Some(icon) = app.default_window_icon().cloned() {
                tray_builder = tray_builder.icon(icon);
            }
            let _tray = tray_builder.build(app)?;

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
            commands::unlock_vault,
            commands::lock_vault,
            commands::set_master_password,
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
            commands::connect_remote,
            commands::disconnect_remote,
            commands::send_input,
            commands::select_monitor,
            commands::set_session_quality,
            commands::sync_clipboard,
            commands::respond_incoming,
            commands::disconnect_host_session,
            commands::save_recovery_key_file,
            commands::reply_admin_message,
        ])
        .run(tauri::generate_context!())
        .expect("error while running MYL AI DESK");
}
