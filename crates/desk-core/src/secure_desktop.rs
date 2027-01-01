use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{FreeLibrary, HANDLE, HMODULE};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Pipes::WaitNamedPipeW;
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, DESKTOP_ACCESS_FLAGS, GetThreadDesktop, GetUserObjectInformationW, HDESK,
    OpenInputDesktop, SetThreadDesktop, UOI_NAME,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::core::{PCSTR, PCWSTR};

use crate::protocol::{InputEvent, MonitorRect};

pub const PIPE_NAME: &str = r"\\.\pipe\MYL-AI-DESK-SecureDesktop-v1";

pub const OP_CAPTURE: u8 = 1;
pub const OP_INPUT: u8 = 2;
pub const OP_SEND_SAS: u8 = 3;
pub const OP_PING: u8 = 4;
pub const OP_REBOOT: u8 = 5;

pub const RESP_OK: u8 = 0;
pub const RESP_NO_CHANGE: u8 = 1;
pub const RESP_ERR: u8 = 2;

const DESKTOP_READOBJECTS: u32 = 0x0001;
const DESKTOP_ALL_ACCESS: u32 = 0x01FF;
const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;
const CONNECT_RETRY_BACKOFF: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesktopAccess {
    Default,
    SecureAccessible(String),
    SecureAccessDenied,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesktopSyncResult {
    Unchanged,
    Switched(String),
    AccessDenied,
}

fn read_desktop_name(hdesk: HDESK) -> Option<String> {
    let mut buf = vec![0u16; 128];
    let mut needed = 0u32;
    let ok = unsafe {
        GetUserObjectInformationW(
            HANDLE(hdesk.0),
            UOI_NAME,
            Some(buf.as_mut_ptr() as *mut _),
            (buf.len() * 2) as u32,
            Some(&mut needed),
        )
    };
    if ok.is_err() {
        return None;
    }
    let nul = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..nul]))
}

/// Checks which input desktop is currently active without changing the calling thread's desktop.
/// Returns `SecureAccessDenied` immediately when `Winlogon` (Lock Screen / PIN / UAC) is active
/// inside a non-SYSTEM process.
pub fn query_input_desktop_access() -> DesktopAccess {
    let hdesk = unsafe {
        OpenInputDesktop(
            Default::default(),
            false,
            DESKTOP_ACCESS_FLAGS(DESKTOP_READOBJECTS),
        )
    };
    let Ok(hdesk) = hdesk else {
        return DesktopAccess::SecureAccessDenied;
    };
    let name = read_desktop_name(hdesk).unwrap_or_default();
    unsafe {
        let _ = CloseDesktop(hdesk);
    }
    if name.is_empty() || name.eq_ignore_ascii_case("Default") {
        DesktopAccess::Default
    } else {
        DesktopAccess::SecureAccessible(name)
    }
}

/// Attaches the calling thread to the currently active input desktop (`Default` or `Winlogon`).
pub fn sync_thread_to_input_desktop(
    current_name: &mut String,
    prev_handle: &mut isize,
) -> DesktopSyncResult {
    let hdesk = unsafe {
        OpenInputDesktop(
            Default::default(),
            false,
            DESKTOP_ACCESS_FLAGS(MAXIMUM_ALLOWED),
        )
        .or_else(|_| {
            OpenInputDesktop(
                Default::default(),
                false,
                DESKTOP_ACCESS_FLAGS(DESKTOP_ALL_ACCESS),
            )
        })
        .or_else(|_| {
            OpenInputDesktop(
                Default::default(),
                false,
                DESKTOP_ACCESS_FLAGS(DESKTOP_READOBJECTS),
            )
        })
    };
    let Ok(hdesk) = hdesk else {
        return DesktopSyncResult::AccessDenied;
    };

    let name = read_desktop_name(hdesk).unwrap_or_default();
    let thread_desk_name = unsafe {
        GetThreadDesktop(GetCurrentThreadId())
            .ok()
            .and_then(read_desktop_name)
            .unwrap_or_default()
    };
    if !thread_desk_name.is_empty()
        && !name.is_empty()
        && thread_desk_name.eq_ignore_ascii_case(&name)
    {
        *current_name = name;
        unsafe {
            let _ = CloseDesktop(hdesk);
        }
        return DesktopSyncResult::Unchanged;
    }

    let set_res = unsafe { SetThreadDesktop(hdesk) };
    if set_res.is_ok() {
        close_desktop_handle(prev_handle);
        *prev_handle = hdesk.0 as isize;
        *current_name = name.clone();
        DesktopSyncResult::Switched(name)
    } else {
        unsafe {
            let _ = CloseDesktop(hdesk);
        }
        DesktopSyncResult::AccessDenied
    }
}

pub fn close_desktop_handle(raw: &mut isize) {
    let v = *raw;
    if v != 0 {
        *raw = 0;
        unsafe {
            let _ = CloseDesktop(HDESK(v as *mut _));
        }
    }
}

/// Triggers Windows Secure Attention Sequence (`Ctrl+Alt+Del`) via `sas.dll!SendSAS`.
/// Succeeds when running inside `NT AUTHORITY\SYSTEM` with `SoftwareSASGeneration >= 1`.
pub fn send_sas_local() -> Result<(), String> {
    let dll: Vec<u16> = "sas.dll\0".encode_utf16().collect();
    let hmod: HMODULE = unsafe { LoadLibraryW(PCWSTR(dll.as_ptr())) }
        .map_err(|e| format!("sas.dll yüklenemedi: {e}"))?;
    let proc = unsafe { GetProcAddress(hmod, PCSTR(c"SendSAS".as_ptr() as *const u8)) };
    let res = match proc {
        Some(f) => {
            let send_sas: extern "system" fn(i32) = unsafe { std::mem::transmute(f) };
            send_sas(0); // FALSE = called from a service / SYSTEM process
            Ok(())
        }
        None => Err("SendSAS işlevi bulunamadı.".to_string()),
    };
    unsafe {
        let _ = FreeLibrary(hmod);
    }
    res
}

pub fn encode_input_payload(event: &InputEvent, bounds: MonitorRect) -> Result<Vec<u8>, String> {
    #[derive(serde::Serialize)]
    struct WireInput<'a> {
        event: &'a InputEvent,
        bounds: MonitorRect,
    }
    serde_json::to_vec(&WireInput { event, bounds }).map_err(|e| e.to_string())
}

pub fn decode_input_payload(bytes: &[u8]) -> Result<(InputEvent, MonitorRect), String> {
    #[derive(serde::Deserialize)]
    struct WireInputOwned {
        event: InputEvent,
        bounds: MonitorRect,
    }
    let w: WireInputOwned = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    Ok((w.event, w.bounds))
}

pub struct SecurePipeClient {
    pipe: Option<File>,
    retry_after: Option<Instant>,
}

impl Default for SecurePipeClient {
    fn default() -> Self {
        Self::new()
    }
}

impl SecurePipeClient {
    pub fn new() -> Self {
        Self {
            pipe: None,
            retry_after: None,
        }
    }

    pub fn disconnect(&mut self) {
        self.pipe = None;
    }

    pub fn is_connected(&self) -> bool {
        self.pipe.is_some()
    }

    fn ensure_connected(&mut self) -> Result<&mut File, String> {
        if self.pipe.is_some() {
            return Ok(self.pipe.as_mut().unwrap());
        }
        if let Some(after) = self.retry_after
            && Instant::now() < after
        {
            return Err("Sistem servisi henüz hazır değil.".to_string());
        }
        let open_pipe = || OpenOptions::new().read(true).write(true).open(PIPE_NAME);
        match open_pipe() {
            Ok(f) => {
                self.retry_after = None;
                self.pipe = Some(f);
                Ok(self.pipe.as_mut().unwrap())
            }
            Err(e) if e.raw_os_error() == Some(231) => {
                // ERROR_PIPE_BUSY: wait briefly for next pipe instance and retry immediately.
                let wide: Vec<u16> = PIPE_NAME.encode_utf16().chain(std::iter::once(0)).collect();
                unsafe {
                    let _ = WaitNamedPipeW(PCWSTR(wide.as_ptr()), 1000);
                }
                match open_pipe() {
                    Ok(f) => {
                        self.retry_after = None;
                        self.pipe = Some(f);
                        Ok(self.pipe.as_mut().unwrap())
                    }
                    Err(e2) => {
                        self.retry_after = Some(Instant::now() + CONNECT_RETRY_BACKOFF);
                        Err(format!("Güvenli masaüstü servisi meşgul: {e2}"))
                    }
                }
            }
            Err(e) => {
                self.retry_after = Some(Instant::now() + CONNECT_RETRY_BACKOFF);
                Err(format!("Güvenli masaüstü servisine bağlanılamadı: {e}"))
            }
        }
    }

    fn read_err_message(f: &mut File) -> String {
        let mut len_buf = [0u8; 4];
        if f.read_exact(&mut len_buf).is_err() {
            return "Bilinmeyen servis hatası".to_string();
        }
        let len = (u32::from_le_bytes(len_buf) as usize).min(4096);
        let mut msg = vec![0u8; len];
        if f.read_exact(&mut msg).is_err() {
            return "Servis hata mesajı okunamadı".to_string();
        }
        String::from_utf8_lossy(&msg).to_string()
    }

    pub fn request_capture(
        &mut self,
        monitor_idx: u32,
        force_full: bool,
        dst_bgra: &mut Vec<u8>,
    ) -> Result<Option<(usize, usize)>, String> {
        let f = self.ensure_connected()?;
        let mut req = [0u8; 6];
        req[0] = OP_CAPTURE;
        req[1..5].copy_from_slice(&monitor_idx.to_le_bytes());
        req[5] = u8::from(force_full);
        if let Err(e) = f.write_all(&req).and_then(|_| f.flush()) {
            self.pipe = None;
            return Err(format!("Yakalama isteği gönderilemedi: {e}"));
        }

        let mut status = [0u8; 1];
        if let Err(e) = f.read_exact(&mut status) {
            self.pipe = None;
            return Err(format!("Yakalama yanıtı okunamadı: {e}"));
        }
        match status[0] {
            RESP_NO_CHANGE => Ok(None),
            RESP_OK => {
                let mut hdr = [0u8; 12];
                if let Err(e) = f.read_exact(&mut hdr) {
                    self.pipe = None;
                    return Err(format!("Kare başlığı okunamadı: {e}"));
                }
                let w = u32::from_le_bytes(hdr[0..4].try_into().unwrap()) as usize;
                let h = u32::from_le_bytes(hdr[4..8].try_into().unwrap()) as usize;
                let len = u32::from_le_bytes(hdr[8..12].try_into().unwrap()) as usize;
                if w == 0 || h == 0 || len == 0 || len > MAX_FRAME_BYTES || len != w * h * 4 {
                    self.pipe = None;
                    return Err("Geçersiz kare boyutu alındı.".to_string());
                }
                dst_bgra.resize(len, 0);
                if let Err(e) = f.read_exact(dst_bgra) {
                    self.pipe = None;
                    return Err(format!("Kare verisi okunamadı: {e}"));
                }
                Ok(Some((w, h)))
            }
            RESP_ERR => Err(Self::read_err_message(f)),
            other => {
                self.pipe = None;
                Err(format!("Beklenmeyen servis yanıt kodu: {other}"))
            }
        }
    }

    pub fn request_input(&mut self, event: &InputEvent, bounds: MonitorRect) -> Result<(), String> {
        let payload = encode_input_payload(event, bounds)?;
        let f = self.ensure_connected()?;
        let mut hdr = [0u8; 5];
        hdr[0] = OP_INPUT;
        hdr[1..5].copy_from_slice(&(payload.len() as u32).to_le_bytes());
        if let Err(e) = f
            .write_all(&hdr)
            .and_then(|_| f.write_all(&payload))
            .and_then(|_| f.flush())
        {
            self.pipe = None;
            return Err(format!("Girdi isteği gönderilemedi: {e}"));
        }
        let mut status = [0u8; 1];
        if let Err(e) = f.read_exact(&mut status) {
            self.pipe = None;
            return Err(format!("Girdi yanıtı okunamadı: {e}"));
        }
        match status[0] {
            RESP_OK => Ok(()),
            RESP_ERR => Err(Self::read_err_message(f)),
            other => {
                self.pipe = None;
                Err(format!("Beklenmeyen girdi yanıt kodu: {other}"))
            }
        }
    }

    pub fn request_send_sas(&mut self) -> Result<(), String> {
        let f = self.ensure_connected()?;
        if let Err(e) = f.write_all(&[OP_SEND_SAS]).and_then(|_| f.flush()) {
            self.pipe = None;
            return Err(format!("Ctrl+Alt+Del isteği gönderilemedi: {e}"));
        }
        let mut status = [0u8; 1];
        if let Err(e) = f.read_exact(&mut status) {
            self.pipe = None;
            return Err(format!("Ctrl+Alt+Del yanıtı okunamadı: {e}"));
        }
        match status[0] {
            RESP_OK => Ok(()),
            RESP_ERR => Err(Self::read_err_message(f)),
            other => {
                self.pipe = None;
                Err(format!("Beklenmeyen SAS yanıt kodu: {other}"))
            }
        }
    }

    pub fn request_reboot(&mut self) -> Result<(), String> {
        let f = self.ensure_connected()?;
        if let Err(e) = f.write_all(&[OP_REBOOT]).and_then(|_| f.flush()) {
            self.pipe = None;
            return Err(format!("Yeniden başlatma isteği gönderilemedi: {e}"));
        }
        let mut status = [0u8; 1];
        if let Err(e) = f.read_exact(&mut status) {
            self.pipe = None;
            return Err(format!("Yeniden başlatma yanıtı okunamadı: {e}"));
        }
        match status[0] {
            RESP_OK => Ok(()),
            RESP_ERR => Err(Self::read_err_message(f)),
            other => {
                self.pipe = None;
                Err(format!("Beklenmeyen yeniden başlatma yanıt kodu: {other}"))
            }
        }
    }

    pub fn ping(&mut self) -> bool {
        let Ok(f) = self.ensure_connected() else {
            return false;
        };
        if f.write_all(&[OP_PING]).and_then(|_| f.flush()).is_err() {
            self.pipe = None;
            return false;
        }
        let mut status = [0u8; 1];
        if f.read_exact(&mut status).is_err() {
            self.pipe = None;
            return false;
        }
        status[0] == RESP_OK
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_input_roundtrip_and_send_sas() {
        let bounds = MonitorRect {
            left: 0,
            top: 0,
            width: 1920,
            height: 1080,
        };
        let encoded = encode_input_payload(&InputEvent::SendSas, bounds).unwrap();
        let (ev, b) = decode_input_payload(&encoded).unwrap();
        assert!(matches!(ev, InputEvent::SendSas));
        assert_eq!(b, bounds);
    }

    #[test]
    fn query_input_desktop_runs_cleanly() {
        let _access = query_input_desktop_access();
    }
}
