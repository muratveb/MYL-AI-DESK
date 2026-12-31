pub mod client;
pub mod commands;
pub mod host;
pub mod http_tunnel;
pub mod installer;
pub mod recovery_pdf;
pub mod registry;
pub mod state;
pub mod webview2_shim;

use std::path::PathBuf;
use std::sync::Arc;

use tracing::info;
use tracing_subscriber::EnvFilter;

use crate::state::AppState;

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

    tauri::Builder::default()
        .manage(Arc::clone(&app_state))
        .setup(move |app| {
            if start_minimized {
                use tauri::Manager;
                if let Some(win) = app.get_webview_window("main") {
                    let _ = win.minimize();
                }
            }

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
            commands::toggle_favorite,
            commands::remove_trusted_peer,
            commands::list_network_peers,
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
