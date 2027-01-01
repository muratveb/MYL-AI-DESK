#![cfg(windows)]

use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::time::Duration;

use desk_capture::WindowsCapturer;
use desk_core::secure_desktop::{
    OP_CAPTURE, OP_INPUT, OP_PING, OP_REBOOT, OP_SEND_SAS, PIPE_NAME, RESP_ERR, RESP_NO_CHANGE,
    RESP_OK, decode_input_payload, send_sas_local,
};
use desk_input::{InputInjector, WindowsInjector};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_PIPE_CONNECTED, GetLastError, HANDLE, HLOCAL, LocalFree,
    WAIT_OBJECT_0,
};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    AdjustTokenPrivileges, DuplicateTokenEx, LUID_AND_ATTRIBUTES, PSECURITY_DESCRIPTOR,
    SECURITY_ATTRIBUTES, SE_PRIVILEGE_ENABLED, SecurityImpersonation, SetTokenInformation,
    TOKEN_ADJUST_PRIVILEGES, TOKEN_ALL_ACCESS, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE,
    TOKEN_PRIVILEGES, TOKEN_QUERY, TokenPrimary, TokenSessionId,
};
use windows::Win32::Storage::FileSystem::{PIPE_ACCESS_DUPLEX, ReadFile, WriteFile};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId,
    PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES,
    PIPE_WAIT,
};
use windows::Win32::System::RemoteDesktop::WTSGetActiveConsoleSessionId;
use windows::Win32::System::Services::{
    RegisterServiceCtrlHandlerExW, SERVICE_ACCEPT_SESSIONCHANGE, SERVICE_ACCEPT_SHUTDOWN,
    SERVICE_ACCEPT_STOP, SERVICE_CONTROL_SESSIONCHANGE, SERVICE_CONTROL_SHUTDOWN,
    SERVICE_CONTROL_STOP, SERVICE_RUNNING, SERVICE_START_PENDING, SERVICE_STATUS,
    SERVICE_STATUS_HANDLE, SERVICE_STOP_PENDING, SERVICE_STOPPED, SERVICE_TABLE_ENTRYW,
    SERVICE_WIN32_OWN_PROCESS, SetServiceStatus, StartServiceCtrlDispatcherW,
};
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, CreateEventW, CreateProcessAsUserW, EVENT_MODIFY_STATE, GetCurrentProcess,
    OpenEventW, OpenProcess, OpenProcessToken, PROCESS_INFORMATION,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW, STARTUPINFOW, SetEvent,
    TerminateProcess, WaitForSingleObject,
};
use windows::core::{PCWSTR, PWSTR};

pub const SERVICE_NAME: &str = "MYLAIDeskService";
pub const SERVICE_DISPLAY_NAME: &str = "MYL AI DESK Sistem Servisi";
const NO_WINDOW_FLAG: u32 = 0x0800_0000;
const MAX_CAPTURE_MONITOR: u32 = 16;
const MAX_INPUT_PAYLOAD: usize = 64 * 1024;
const PIPE_SDDL: &str = "D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;IU)S:(ML;;NW;;;ME)";
const SEND_SAS_EVENT: &str = "Global\\MYL-AI-DESK-SendSAS-v1";
const REBOOT_EVENT: &str = "Global\\MYL-AI-DESK-Reboot-v1";
const SAS_EVENT_SDDL: &str = "D:(A;;GA;;;SY)(A;;GA;;;BA)";
const MAX_SVC_LOG_BYTES: u64 = 256 * 1024;

fn ensure_software_sas_policy() {
    let _ = hidden_cmd("reg.exe")
        .args([
            "add",
            r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System",
            "/v",
            "SoftwareSASGeneration",
            "/t",
            "REG_DWORD",
            "/d",
            "3",
            "/f",
        ])
        .output();
}

fn run_system_reboot_cmd(origin: &str) -> Result<(), String> {
    enable_privilege("SeShutdownPrivilege");
    match hidden_cmd("shutdown.exe")
        .args([
            "/r",
            "/f",
            "/t",
            "2",
            "/d",
            "p:0:0",
            "/c",
            "MYL AI DESK uzaktan yeniden baslatma",
        ])
        .output()
    {
        Ok(out) if out.status.success() => {
            log_svc(&format!("{origin} shutdown.exe succeeded"));
            Ok(())
        }
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
            let detail = if !stderr.is_empty() { stderr } else { stdout };
            let msg = format!("Yeniden başlatma başarısız (kod {:?}): {detail}", out.status.code());
            log_svc(&format!("{origin} {msg}"));
            Err(msg)
        }
        Err(e) => {
            let msg = format!("shutdown.exe hatası: {e}");
            log_svc(&format!("{origin} {msg}"));
            Err(msg)
        }
    }
}

fn create_system_event(name: &str) -> isize {
    unsafe {
        let ev_name = to_wide_null(name);
        let sddl = to_wide_null(SAS_EVENT_SDDL);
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
        let h_ev = CreateEventW(
            sa.as_ref().map(|s| s as *const SECURITY_ATTRIBUTES),
            false,
            false,
            PCWSTR(ev_name.as_ptr()),
        );
        if sd_ok && !sd.0.is_null() {
            let _ = LocalFree(Some(HLOCAL(sd.0)));
        }
        match h_ev {
            Ok(h) => h.0 as isize,
            Err(e) => {
                log_svc(&format!("failed to create event {name}: {e}"));
                0
            }
        }
    }
}

static SERVICE_STOP: AtomicBool = AtomicBool::new(false);
static SERVICE_STATUS_HANDLE_RAW: AtomicIsize = AtomicIsize::new(0);

fn build_sc_bin_path_value(exe_path: &Path) -> String {
    format!("\"{}\" --service", exe_path.display())
}

fn log_svc(msg: &str) {
    use std::io::Write;
    let dir = std::path::PathBuf::from(r"C:\ProgramData\MYL AI DESK");
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let path = dir.join("service.log");
    let truncate = std::fs::metadata(&path)
        .map(|m| m.len() > MAX_SVC_LOG_BYTES)
        .unwrap_or(false);
    let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(truncate)
        .append(!truncate)
        .open(&path)
    else {
        return;
    };
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let _ = writeln!(f, "[{ts}] {msg}");
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn hidden_cmd(program: &str) -> Command {
    let mut cmd = Command::new(program);
    cmd.creation_flags(NO_WINDOW_FLAG);
    cmd
}

pub fn is_service_installed() -> bool {
    hidden_cmd("sc.exe")
        .args(["query", SERVICE_NAME])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

pub fn is_service_running() -> bool {
    hidden_cmd("sc.exe")
        .args(["query", SERVICE_NAME])
        .output()
        .map(|o| {
            o.status.success() && String::from_utf8_lossy(&o.stdout).contains("RUNNING")
        })
        .unwrap_or(false)
}

pub fn stop_service() {
    if !is_service_installed() {
        return;
    }
    let _ = hidden_cmd("sc.exe").args(["stop", SERVICE_NAME]).output();
    for _ in 0..20 {
        if !is_service_running() {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    // Best-effort cleanup of any lingering desktop-helper so exe replacement never hits a lock.
    let _ = hidden_cmd("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            "Get-CimInstance Win32_Process -Filter \"Name='MYL-AI-DESK.exe'\" | Where-Object { $_.CommandLine -like '*--desktop-helper*' } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }",
        ])
        .output();
}

pub fn stop_and_delete_service() {
    stop_service();
    if is_service_installed() {
        let _ = hidden_cmd("sc.exe").args(["delete", SERVICE_NAME]).output();
    }
}

/// Installs (or reconfigures) and starts the `LocalSystem` Windows service so MYL AI DESK
/// can capture & control the `Winlogon` Lock Screen / PIN / UAC Secure Desktop.
pub fn install_and_start_service(exe_path: &Path) -> Result<(), String> {
    // Enable SoftwareSASGeneration=3 so SendSAS works for Ctrl+Alt+Del from LocalSystem service & apps.
    ensure_software_sas_policy();

    stop_service();

    let bin_path = build_sc_bin_path_value(exe_path);
    let already_exists = is_service_installed();

    let status = if already_exists {
        hidden_cmd("sc.exe")
            .args([
                "config",
                SERVICE_NAME,
                "binPath=",
                &bin_path,
                "start=",
                "auto",
                "obj=",
                "LocalSystem",
                "DisplayName=",
                SERVICE_DISPLAY_NAME,
            ])
            .output()
    } else {
        hidden_cmd("sc.exe")
            .args([
                "create",
                SERVICE_NAME,
                "binPath=",
                &bin_path,
                "start=",
                "auto",
                "obj=",
                "LocalSystem",
                "DisplayName=",
                SERVICE_DISPLAY_NAME,
            ])
            .output()
    }
    .map_err(|e| format!("sc.exe çalıştırılamadı: {e}"))?;

    if !status.status.success() {
        let msg = String::from_utf8_lossy(&status.stdout).trim().to_string();
        log_svc(&format!("sc create/config failed: {msg}"));
        return Err(format!("MYLAIDeskService kaydedilemedi: {msg}"));
    }

    let _ = hidden_cmd("sc.exe")
        .args([
            "description",
            SERVICE_NAME,
            "MYL AI DESK kilit ekrani (PIN/Parola) ve UAC erisim servisi",
        ])
        .output();
    let _ = hidden_cmd("sc.exe")
        .args([
            "failure",
            SERVICE_NAME,
            "reset=",
            "86400",
            "actions=",
            "restart/3000/restart/5000/restart/10000",
        ])
        .output();

    let start_out = hidden_cmd("sc.exe")
        .args(["start", SERVICE_NAME])
        .output()
        .map_err(|e| format!("Servis başlatılamadı: {e}"))?;
    if !start_out.status.success() {
        let txt = String::from_utf8_lossy(&start_out.stdout);
        if !txt.contains("RUNNING") && !txt.contains("1056") {
            log_svc(&format!("sc start failed: {}", txt.trim()));
            return Err(format!("MYLAIDeskService başlatılamadı: {}", txt.trim()));
        }
    }

    for _ in 0..20 {
        if is_service_running() {
            log_svc("MYLAIDeskService verified RUNNING");
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    log_svc("MYLAIDeskService did not reach RUNNING within 4s");
    Err("MYLAIDeskService başlatıldı ancak RUNNING durumuna geçemedi.".to_string())
}

// ============================================================================
// Windows Service Control Manager (`--service`)
// ============================================================================

fn report_service_status(state: u32, controls: u32, exit_code: u32, wait_hint: u32) {
    let raw = SERVICE_STATUS_HANDLE_RAW.load(Ordering::SeqCst);
    if raw == 0 {
        return;
    }
    let handle = SERVICE_STATUS_HANDLE(raw as *mut _);
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: windows::Win32::System::Services::SERVICE_STATUS_CURRENT_STATE(state),
        dwControlsAccepted: controls,
        dwWin32ExitCode: exit_code,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: wait_hint,
    };
    unsafe {
        let _ = SetServiceStatus(handle, &status);
    }
}

unsafe extern "system" fn service_ctrl_handler(
    control: u32,
    _event_type: u32,
    _event_data: *mut core::ffi::c_void,
    _context: *mut core::ffi::c_void,
) -> u32 {
    match control {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            SERVICE_STOP.store(true, Ordering::SeqCst);
            report_service_status(SERVICE_STOP_PENDING.0, 0, 0, 4000);
            0
        }
        SERVICE_CONTROL_SESSIONCHANGE => 0,
        _ => 0,
    }
}

fn enable_privilege(name: &str) {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut token,
        )
        .is_err()
        {
            return;
        }
        let mut luid = windows::Win32::Foundation::LUID::default();
        let wide = to_wide_null(name);
        if windows::Win32::Security::LookupPrivilegeValueW(
            PCWSTR::null(),
            PCWSTR(wide.as_ptr()),
            &mut luid,
        )
        .is_ok()
        {
            let tp = TOKEN_PRIVILEGES {
                PrivilegeCount: 1,
                Privileges: [LUID_AND_ATTRIBUTES {
                    Luid: luid,
                    Attributes: SE_PRIVILEGE_ENABLED,
                }],
            };
            let _ = AdjustTokenPrivileges(token, false, Some(&tp), 0, None, None);
        }
        let _ = CloseHandle(token);
    }
}

struct HelperChild {
    process: HANDLE,
    session_id: u32,
}

impl HelperChild {
    fn is_alive(&self) -> bool {
        unsafe { WaitForSingleObject(self.process, 0) != WAIT_OBJECT_0 }
    }

    fn terminate(self) {
        unsafe {
            let _ = TerminateProcess(self.process, 0);
            let _ = CloseHandle(self.process);
        }
    }
}

fn spawn_helper_in_session(session_id: u32) -> Option<HelperChild> {
    let exe = std::env::current_exe().ok()?;
    let mut cmd_line = to_wide_null(&format!("\"{}\" --desktop-helper", exe.display()));
    let desktop = to_wide_null(r"winsta0\default");

    unsafe {
        let mut cur_token = HANDLE::default();
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_PRIVILEGES,
            &mut cur_token,
        )
        .ok()?;

        let mut dup_token = HANDLE::default();
        let dup_ok = DuplicateTokenEx(
            cur_token,
            TOKEN_ALL_ACCESS,
            None,
            SecurityImpersonation,
            TokenPrimary,
            &mut dup_token,
        );
        let _ = CloseHandle(cur_token);
        dup_ok.ok()?;

        let sid_bytes = session_id.to_le_bytes();
        let set_sid = SetTokenInformation(
            dup_token,
            TokenSessionId,
            sid_bytes.as_ptr() as *const _,
            std::mem::size_of::<u32>() as u32,
        );
        if set_sid.is_err() {
            let _ = CloseHandle(dup_token);
            return None;
        }

        let mut si = STARTUPINFOW::default();
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        si.lpDesktop = PWSTR(desktop.as_ptr() as *mut _);
        let mut pi = PROCESS_INFORMATION::default();

        let created = CreateProcessAsUserW(
            Some(dup_token),
            PCWSTR::null(),
            Some(PWSTR(cmd_line.as_mut_ptr())),
            None,
            None,
            false,
            CREATE_NO_WINDOW,
            None,
            PCWSTR::null(),
            &si,
            &mut pi,
        );
        let _ = CloseHandle(dup_token);
        if created.is_err() {
            return None;
        }
        let _ = CloseHandle(pi.hThread);
        Some(HelperChild {
            process: pi.hProcess,
            session_id,
        })
    }
}

unsafe extern "system" fn service_main(_argc: u32, _argv: *mut PWSTR) {
    SERVICE_STOP.store(false, Ordering::SeqCst);
    let svc_name = to_wide_null(SERVICE_NAME);
    let Ok(handle) =
        (unsafe { RegisterServiceCtrlHandlerExW(PCWSTR(svc_name.as_ptr()), Some(service_ctrl_handler), None) })
    else {
        return;
    };
    SERVICE_STATUS_HANDLE_RAW.store(handle.0 as isize, Ordering::SeqCst);
    report_service_status(SERVICE_START_PENDING.0, 0, 0, 5000);

    enable_privilege("SeTcbPrivilege");
    enable_privilege("SeAssignPrimaryTokenPrivilege");
    enable_privilege("SeIncreaseQuotaPrivilege");
    enable_privilege("SeShutdownPrivilege");

    report_service_status(
        SERVICE_RUNNING.0,
        SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN | SERVICE_ACCEPT_SESSIONCHANGE,
        0,
        0,
    );
    log_svc("service_main RUNNING");
    ensure_software_sas_policy();

    // Create Session 0 SYSTEM-only events so `--desktop-helper` (Session 1) can trigger
    // `sas.dll!SendSAS(FALSE)` and forced reboot directly inside the Session 0 SCM service process.
    let sas_event_raw = create_system_event(SEND_SAS_EVENT);
    let reboot_event_raw = create_system_event(REBOOT_EVENT);

    let sas_thread = if sas_event_raw != 0 {
        Some(std::thread::spawn(move || {
            let h_ev = HANDLE(sas_event_raw as *mut _);
            while !SERVICE_STOP.load(Ordering::SeqCst) {
                let wait = unsafe { WaitForSingleObject(h_ev, 1000) };
                if SERVICE_STOP.load(Ordering::SeqCst) {
                    break;
                }
                if wait == WAIT_OBJECT_0 {
                    ensure_software_sas_policy();
                    match send_sas_local() {
                        Ok(()) => log_svc("Session 0 SendSAS(FALSE) fired"),
                        Err(e) => log_svc(&format!("Session 0 SendSAS failed: {e}")),
                    }
                }
            }
            unsafe {
                let _ = CloseHandle(h_ev);
            }
        }))
    } else {
        None
    };

    let reboot_thread = if reboot_event_raw != 0 {
        Some(std::thread::spawn(move || {
            let h_ev = HANDLE(reboot_event_raw as *mut _);
            while !SERVICE_STOP.load(Ordering::SeqCst) {
                let wait = unsafe { WaitForSingleObject(h_ev, 1000) };
                if SERVICE_STOP.load(Ordering::SeqCst) {
                    break;
                }
                if wait == WAIT_OBJECT_0 {
                    let _ = run_system_reboot_cmd("Session 0");
                }
            }
            unsafe {
                let _ = CloseHandle(h_ev);
            }
        }))
    } else {
        None
    };

    let mut child: Option<HelperChild> = None;
    while !SERVICE_STOP.load(Ordering::SeqCst) {
        let active_session = unsafe { WTSGetActiveConsoleSessionId() };
        if active_session != 0xFFFF_FFFF {
            let need_respawn = match &child {
                None => true,
                Some(c) => c.session_id != active_session || !c.is_alive(),
            };
            if need_respawn {
                if let Some(old) = child.take() {
                    old.terminate();
                }
                child = spawn_helper_in_session(active_session);
                if child.is_some() {
                    log_svc(&format!("spawned --desktop-helper in session {active_session}"));
                } else {
                    log_svc(&format!("failed to spawn --desktop-helper in session {active_session}"));
                }
            }
        }
        std::thread::sleep(Duration::from_secs(1));
    }

    if let Some(old) = child.take() {
        old.terminate();
    }
    if let Some(th) = sas_thread {
        let _ = th.join();
    }
    if let Some(th) = reboot_thread {
        let _ = th.join();
    }
    log_svc("service_main STOPPED");
    report_service_status(SERVICE_STOPPED.0, 0, 0, 0);
}

pub fn run_windows_service() -> i32 {
    let mut name = to_wide_null(SERVICE_NAME);
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: PWSTR(name.as_mut_ptr()),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW::default(),
    ];
    let res = unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) };
    if res.is_ok() { 0 } else { 1 }
}

// ============================================================================
// Session-Attached SYSTEM Named Pipe Helper (`--desktop-helper`)
// ============================================================================

fn normalize_path_cmp(s: &str) -> String {
    s.trim_start_matches(r"\\?\")
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

fn verify_pipe_client_exe(pipe: HANDLE, expected_exe_norm: &str) -> bool {
    unsafe {
        let mut pid = 0u32;
        if GetNamedPipeClientProcessId(pipe, &mut pid).is_err() || pid == 0 {
            return false;
        }
        let Ok(proc_h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            proc_h,
            Default::default(),
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(proc_h);
        if !ok {
            return false;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        normalize_path_cmp(&path) == expected_exe_norm
    }
}

fn pipe_read_exact(pipe: HANDLE, mut dst: &mut [u8]) -> Result<(), ()> {
    while !dst.is_empty() {
        let mut read = 0u32;
        let ok = unsafe { ReadFile(pipe, Some(dst), Some(&mut read), None) };
        if ok.is_err() || read == 0 {
            return Err(());
        }
        dst = &mut dst[read as usize..];
    }
    Ok(())
}

fn pipe_write_all(pipe: HANDLE, mut src: &[u8]) -> Result<(), ()> {
    while !src.is_empty() {
        let mut written = 0u32;
        let ok = unsafe { WriteFile(pipe, Some(src), Some(&mut written), None) };
        if ok.is_err() || written == 0 {
            return Err(());
        }
        src = &src[written as usize..];
    }
    Ok(())
}

fn pipe_write_err(pipe: HANDLE, msg: &str) -> Result<(), ()> {
    let bytes = msg.as_bytes();
    let len = bytes.len().min(4096);
    let mut hdr = [0u8; 5];
    hdr[0] = RESP_ERR;
    hdr[1..5].copy_from_slice(&(len as u32).to_le_bytes());
    pipe_write_all(pipe, &hdr)?;
    pipe_write_all(pipe, &bytes[..len])
}

fn serve_pipe_client(pipe_raw: isize) {
    let pipe = HANDLE(pipe_raw as *mut _);
    let mut capturer: Option<WindowsCapturer> = None;
    let mut injector: Option<WindowsInjector> = None;

    let mut op = [0u8; 1];
    loop {
        if pipe_read_exact(pipe, &mut op).is_err() {
            break;
        }
        match op[0] {
            OP_PING => {
                if pipe_write_all(pipe, &[RESP_OK]).is_err() {
                    break;
                }
            }
            OP_CAPTURE => {
                let mut req = [0u8; 5];
                if pipe_read_exact(pipe, &mut req).is_err() {
                    break;
                }
                let mon_idx = u32::from_le_bytes(req[0..4].try_into().unwrap());
                let force_full = req[4] != 0;
                if mon_idx > MAX_CAPTURE_MONITOR {
                    if pipe_write_err(pipe, "Geçersiz monitör indeksi").is_err() {
                        break;
                    }
                    continue;
                }
                let cap = capturer.get_or_insert_with(WindowsCapturer::new_local_only);
                match cap.capture_raw_bgra_local(mon_idx as usize, force_full) {
                    Ok(None) => {
                        if pipe_write_all(pipe, &[RESP_NO_CHANGE]).is_err() {
                            break;
                        }
                    }
                    Ok(Some((w, h, bgra))) => {
                        let mut hdr = [0u8; 13];
                        hdr[0] = RESP_OK;
                        hdr[1..5].copy_from_slice(&(w as u32).to_le_bytes());
                        hdr[5..9].copy_from_slice(&(h as u32).to_le_bytes());
                        hdr[9..13].copy_from_slice(&(bgra.len() as u32).to_le_bytes());
                        if pipe_write_all(pipe, &hdr).is_err() || pipe_write_all(pipe, bgra).is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        if pipe_write_err(pipe, &e.to_string()).is_err() {
                            break;
                        }
                    }
                }
            }
            OP_INPUT => {
                let mut len_buf = [0u8; 4];
                if pipe_read_exact(pipe, &mut len_buf).is_err() {
                    break;
                }
                let len = u32::from_le_bytes(len_buf) as usize;
                if len == 0 || len > MAX_INPUT_PAYLOAD {
                    let _ = pipe_write_err(pipe, "Geçersiz girdi yükü");
                    break;
                }
                let mut payload = vec![0u8; len];
                if pipe_read_exact(pipe, &mut payload).is_err() {
                    break;
                }
                match decode_input_payload(&payload) {
                    Ok((event, bounds)) => {
                        let inj = injector.get_or_insert_with(WindowsInjector::new_local_only);
                        match inj.inject(&event, bounds) {
                            Ok(()) => {
                                if pipe_write_all(pipe, &[RESP_OK]).is_err() {
                                    break;
                                }
                            }
                            Err(e) => {
                                if pipe_write_err(pipe, &e.to_string()).is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    Err(e) => {
                        if pipe_write_err(pipe, &e).is_err() {
                            break;
                        }
                    }
                }
            }
            OP_SEND_SAS => {
                // Signal the Session 0 SCM service to invoke SendSAS(FALSE) reliably.
                let signaled = unsafe {
                    let ev_name = to_wide_null(SEND_SAS_EVENT);
                    match OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(ev_name.as_ptr())) {
                        Ok(h_ev) => {
                            let ok = SetEvent(h_ev).is_ok();
                            if !ok {
                                log_svc(&format!("helper SetEvent SEND_SAS_EVENT failed: {:?}", GetLastError()));
                            }
                            let _ = CloseHandle(h_ev);
                            ok
                        }
                        Err(e) => {
                            log_svc(&format!("helper failed to open SEND_SAS_EVENT: {e} (gle={:?})", GetLastError()));
                            false
                        }
                    }
                };
                if signaled {
                    log_svc("helper signaled Session 0 SendSAS");
                    if pipe_write_all(pipe, &[RESP_OK]).is_err() {
                        break;
                    }
                } else if pipe_write_err(
                    pipe,
                    "Session 0 SAS olayı tetiklenemedi (MYLAIDeskService servisini yeniden başlatın).",
                )
                .is_err()
                {
                    break;
                }
            }
            OP_REBOOT => {
                log_svc("helper received OP_REBOOT");
                let signaled = unsafe {
                    let ev_name = to_wide_null(REBOOT_EVENT);
                    match OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(ev_name.as_ptr())) {
                        Ok(h_ev) => {
                            let ok = SetEvent(h_ev).is_ok();
                            let _ = CloseHandle(h_ev);
                            ok
                        }
                        Err(_) => false,
                    }
                };
                if signaled {
                    log_svc("helper signaled Session 0 Reboot");
                    if pipe_write_all(pipe, &[RESP_OK]).is_err() {
                        break;
                    }
                } else {
                    match run_system_reboot_cmd("helper") {
                        Ok(()) => {
                            if pipe_write_all(pipe, &[RESP_OK]).is_err() {
                                break;
                            }
                        }
                        Err(msg) => {
                            if pipe_write_err(pipe, &msg).is_err() {
                                break;
                            }
                        }
                    }
                }
            }
            _ => {
                let _ = pipe_write_err(pipe, "Bilinmeyen işlem kodu");
                break;
            }
        }
    }

    unsafe {
        let _ = DisconnectNamedPipe(pipe);
        let _ = CloseHandle(pipe);
    }
}

pub fn run_desktop_helper() -> i32 {
    enable_privilege("SeShutdownPrivilege");
    let expected_exe = match std::env::current_exe() {
        Ok(p) => normalize_path_cmp(&p.to_string_lossy()),
        Err(_) => return 1,
    };

    let pipe_name = to_wide_null(PIPE_NAME);
    // Allow SYSTEM (full), Built-in Administrators (full), and Interactive Users (RW),
    // with Medium Mandatory Integrity Label so user-session MYL-AI-DESK.exe can connect!
    // Every connection is additionally verified by full executable path.
    let sddl = to_wide_null(PIPE_SDDL);
    let mut sd = PSECURITY_DESCRIPTOR::default();
    let sd_ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl.as_ptr()),
            SDDL_REVISION_1,
            &mut sd,
            None,
        )
        .is_ok()
    };
    log_svc(&format!("helper pipe listening (sd_ok={sd_ok})"));

    loop {
        let sa = if sd_ok {
            Some(SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd.0,
                bInheritHandle: false.into(),
            })
        } else {
            None
        };

        let pipe = unsafe {
            CreateNamedPipeW(
                PCWSTR(pipe_name.as_ptr()),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                16 * 1024 * 1024,
                64 * 1024,
                0,
                sa.as_ref().map(|s| s as *const SECURITY_ATTRIBUTES),
            )
        };
        if pipe.is_invalid() {
            std::thread::sleep(Duration::from_millis(500));
            continue;
        }

        let connected = unsafe { ConnectNamedPipe(pipe, None) };
        let ok = connected.is_ok() || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED;
        if !ok {
            unsafe {
                let _ = CloseHandle(pipe);
            }
            continue;
        }

        if !verify_pipe_client_exe(pipe, &expected_exe) {
            log_svc("helper rejected unauthorized pipe client");
            unsafe {
                let _ = DisconnectNamedPipe(pipe);
                let _ = CloseHandle(pipe);
            }
            continue;
        }
        log_svc("helper accepted pipe client");

        let raw = pipe.0 as isize;
        let _ = std::thread::Builder::new()
            .name("desk-sec-pipe".to_string())
            .spawn(move || serve_pipe_client(raw));
    }

    #[allow(unreachable_code)]
    {
        if sd_ok && !sd.0.is_null() {
            unsafe {
                let _ = LocalFree(Some(HLOCAL(sd.0)));
            }
        }
        let _ = ptr::null::<u8>();
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sc_bin_path_has_no_leading_space() {
        let val = build_sc_bin_path_value(Path::new(r"C:\Program Files\MYL AI DESK\MYL-AI-DESK.exe"));
        assert!(!val.starts_with(' '));
        assert_eq!(val, r#""C:\Program Files\MYL AI DESK\MYL-AI-DESK.exe" --service"#);
        assert!(PIPE_SDDL.contains("S:(ML;;NW;;;ME)"));
    }
}
