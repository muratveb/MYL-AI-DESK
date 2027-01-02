use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use desk_core::ControlMessage;
use serde::Serialize;
use tauri::{AppHandle, Emitter};
use tokio::sync::mpsc;
use tracing::{info, warn};
use uuid::Uuid;

use crate::state::{AppState, FileClipFeedback};

pub const MAX_FILES_PER_BATCH: u32 = 200;
pub const RELAY_CHUNK_BYTES: usize = 192 * 1024; // Fast binary Cloudflare relay chunks (zero egress fee, 32 MiB cap)
pub const DIRECT_CHUNK_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkReceipt {
    pub next_offset: u64,
    pub out_of_order: bool,
    pub completed_file: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SyncFilesResult {
    pub has_files: bool,
    pub already_synced: bool,
    pub file_count: u32,
    pub total_bytes: u64,
    pub skipped_large: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileTransferProgressEvent {
    pub session_id: String,
    pub batch_id: String,
    pub filename: String,
    pub sent_bytes: u64,
    pub total_bytes: u64,
    pub file_idx: u32,
    pub file_count: u32,
    pub done: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileTransferAckEvent {
    pub session_id: String,
    pub batch_id: String,
    pub ok: bool,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct FileClipReady {
    pub batch_id: String,
    pub paths: Vec<PathBuf>,
    pub auto_paste: bool,
}

fn staging_root_dir() -> PathBuf {
    std::env::temp_dir().join("MYL-AI-DESK-Clip")
}

pub fn cleanup_stale_staging_dirs() {
    let root = staging_root_dir();
    let Ok(entries) = fs::read_dir(&root) else {
        return;
    };
    let cutoff = Duration::from_secs(2 * 3600);
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let p = entry.path();
        let is_stale = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|mt| now.duration_since(mt).ok())
            .map(|age| age > cutoff)
            .unwrap_or(false);
        if is_stale {
            let _ = fs::remove_dir_all(&p);
        }
    }
}

/// Strictly sanitizes a remote filename to prevent path traversal (`../`, drive letters, control chars).
pub fn sanitize_filename(raw: &str) -> Option<String> {
    let base = raw
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim();
    let cleaned: String = base
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
        .collect();
    let trimmed = cleaned.trim().trim_end_matches('.');
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return None;
    }
    Some(trimmed.chars().take(180).collect())
}

fn sanitize_batch_id(raw: &str) -> Option<String> {
    let s: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if s.is_empty() || s.len() > 64 {
        None
    } else {
        Some(s)
    }
}

fn sanitize_label(raw: &str) -> String {
    let s: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let s = s.trim_matches('_');
    if s.is_empty() {
        "uzak".to_string()
    } else {
        s.chars().take(40).collect()
    }
}

fn timestamp_tag() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        if let Ok(out) = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-Command", "Get-Date -Format yyyyMMdd_HHmmss"])
            .creation_flags(0x0800_0000)
            .output()
            && out.status.success()
        {
            let txt = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if txt.len() >= 14 {
                return txt;
            }
        }
    }
    secs.to_string()
}

// ============================================================================
// OS Clipboard File Accessors (Windows CF_HDROP, macOS osascript)
// ============================================================================

#[cfg(windows)]
mod os_clip {
    use super::*;
    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, POINT};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
        OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{
        GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalUnlock,
    };
    use windows::Win32::UI::Shell::{DROPFILES, DragQueryFileW, HDROP};
    use windows::core::BOOL;

    const CF_HDROP_FMT: u32 = 15;

    pub fn seq_number() -> u64 {
        unsafe { GetClipboardSequenceNumber() as u64 }
    }

    pub fn read_files() -> Vec<PathBuf> {
        let mut paths = Vec::new();
        unsafe {
            if OpenClipboard(None).is_err() {
                return paths;
            }
            if let Ok(handle) = GetClipboardData(CF_HDROP_FMT) {
                let hdrop = HDROP(handle.0);
                let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, None);
                let limit = count.min(MAX_FILES_PER_BATCH);
                for idx in 0..limit {
                    let len = DragQueryFileW(hdrop, idx, None) as usize;
                    if len == 0 || len > 32_768 {
                        continue;
                    }
                    let mut buf = vec![0u16; len + 1];
                    let copied = DragQueryFileW(hdrop, idx, Some(&mut buf));
                    if copied > 0 {
                        let p = PathBuf::from(String::from_utf16_lossy(&buf[..copied as usize]));
                        if p.is_file() {
                            paths.push(p);
                        }
                    }
                }
            }
            let _ = CloseClipboard();
        }
        paths
    }

    pub fn write_files(paths: &[PathBuf]) -> Result<(), String> {
        if paths.is_empty() {
            return Ok(());
        }
        let mut utf16_payload: Vec<u16> = Vec::new();
        for p in paths {
            utf16_payload.extend(p.to_string_lossy().encode_utf16());
            utf16_payload.push(0);
        }
        utf16_payload.push(0); // double-null terminator

        let header_size = std::mem::size_of::<DROPFILES>();
        let data_bytes = utf16_payload.len() * 2;
        let total_bytes = header_size + data_bytes;

        unsafe {
            let hmem: HGLOBAL = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, total_bytes)
                .map_err(|e| format!("Pano belleği ayrılmadı: {e}"))?;
            let ptr = GlobalLock(hmem) as *mut u8;
            if ptr.is_null() {
                let _ = GlobalFree(Some(hmem));
                return Err("Pano belleği kilitlenemedi.".into());
            }
            let df = DROPFILES {
                pFiles: header_size as u32,
                pt: POINT::default(),
                fNC: BOOL(0),
                fWide: BOOL(1),
            };
            std::ptr::copy_nonoverlapping(
                &df as *const DROPFILES as *const u8,
                ptr,
                header_size,
            );
            std::ptr::copy_nonoverlapping(
                utf16_payload.as_ptr() as *const u8,
                ptr.add(header_size),
                data_bytes,
            );
            let _ = GlobalUnlock(hmem);

            let mut opened = false;
            for _ in 0..4 {
                if OpenClipboard(None).is_ok() {
                    opened = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(35));
            }
            if !opened {
                let _ = GlobalFree(Some(hmem));
                return Err("Windows panosu açılamadı (meşgul).".into());
            }

            let _ = EmptyClipboard();
            let set_res = SetClipboardData(CF_HDROP_FMT, Some(HANDLE(hmem.0)));
            let _ = CloseClipboard();
            if let Err(e) = set_res {
                let _ = GlobalFree(Some(hmem));
                return Err(format!("Dosyalar panoya yazılamadı: {e}"));
            }
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod os_clip {
    use super::*;

    pub fn seq_number() -> u64 {
        let Ok(out) = std::process::Command::new("/usr/bin/osascript")
            .args([
                "-l",
                "JavaScript",
                "-e",
                "ObjC.import('AppKit'); $.NSPasteboard.generalPasteboard.changeCount;",
            ])
            .output()
        else {
            return 0;
        };
        if !out.status.success() {
            return 0;
        }
        String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse::<u64>()
            .unwrap_or(0)
    }

    pub fn read_files() -> Vec<PathBuf> {
        let script = r#"
ObjC.import('AppKit');
ObjC.import('Foundation');
var pb = $.NSPasteboard.generalPasteboard;
var objs = pb.readObjectsForClassesOptions($([$.NSURL]), $.NSDictionary.dictionary);
var out = [];
if (objs) {
  var count = objs.count;
  for (var i = 0; i < count; i++) {
    var u = objs.objectAtIndex(i);
    if (u && u.isFileURL) {
      var p = ObjC.unwrap(u.path);
      if (p) out.push(p);
    }
  }
}
JSON.stringify(out);
"#;
        let Ok(out) = std::process::Command::new("/usr/bin/osascript")
            .args(["-l", "JavaScript", "-e", script])
            .output()
        else {
            return Vec::new();
        };
        if !out.status.success() {
            return Vec::new();
        }
        let txt = String::from_utf8_lossy(&out.stdout);
        let parsed: Vec<String> = serde_json::from_str(txt.trim()).unwrap_or_default();
        parsed
            .into_iter()
            .map(PathBuf::from)
            .filter(|p| p.is_file())
            .take(MAX_FILES_PER_BATCH as usize)
            .collect()
    }

    pub fn write_files(paths: &[PathBuf]) -> Result<(), String> {
        if paths.is_empty() {
            return Ok(());
        }
        let raw_list: Vec<String> = paths
            .iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect();
        let json = serde_json::to_string(&raw_list)
            .map_err(|e| format!("Dosya listesi hazırlanamadı: {e}"))?;
        let script = r#"
ObjC.import('AppKit');
ObjC.import('Foundation');
var env = $.NSProcessInfo.processInfo.environment;
var raw = ObjC.unwrap(env.objectForKey('MYL_CLIP_PATHS_JSON')) || '[]';
var paths = JSON.parse(raw);
var arr = $.NSMutableArray.array;
for (var i = 0; i < paths.length; i++) {
  arr.addObject($.NSURL.fileURLWithPath(paths[i]));
}
var pb = $.NSPasteboard.generalPasteboard;
pb.clearContents;
if (!pb.writeObjects(arr)) {
  throw new Error('NSPasteboard writeObjects failed');
}
"#;
        let status = std::process::Command::new("/usr/bin/osascript")
            .env("MYL_CLIP_PATHS_JSON", json)
            .args(["-l", "JavaScript", "-e", script])
            .status()
            .map_err(|e| format!("macOS panosu güncellenemedi: {e}"))?;
        if status.success() {
            Ok(())
        } else {
            Err("macOS panosuna dosya yazılamadı.".into())
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod os_clip {
    use super::*;
    pub fn seq_number() -> u64 {
        0
    }
    pub fn read_files() -> Vec<PathBuf> {
        Vec::new()
    }
    pub fn write_files(_paths: &[PathBuf]) -> Result<(), String> {
        Err("Bu platformda pano dosya transferi henüz desteklenmiyor.".into())
    }
}

pub fn clipboard_seq_number() -> u64 {
    os_clip::seq_number()
}

pub fn read_clipboard_files() -> Vec<PathBuf> {
    os_clip::read_files()
}

pub fn write_clipboard_files(paths: &[PathBuf]) -> Result<(), String> {
    os_clip::write_files(paths)
}

// ============================================================================
// Host-Side Chunked File Receiver
// ============================================================================

struct ActiveFile {
    file: File,
    path: PathBuf,
    expected_size: u64,
    written: u64,
    hasher: blake3::Hasher,
}

struct ActiveBatch {
    file_count: u32,
    active_files: HashMap<u32, ActiveFile>,
    completed_paths: Vec<(u32, PathBuf)>,
}

pub struct FileClipReceiver {
    batches: HashMap<String, ActiveBatch>,
}

impl Default for FileClipReceiver {
    fn default() -> Self {
        Self::new()
    }
}

impl FileClipReceiver {
    pub fn new() -> Self {
        Self {
            batches: HashMap::new(),
        }
    }

    pub fn handle_start(
        &mut self,
        batch_id: &str,
        file_idx: u32,
        file_count: u32,
        filename: &str,
        total_size: u64,
    ) -> Result<(), String> {
        if file_count == 0 || file_count > MAX_FILES_PER_BATCH || file_idx >= file_count {
            return Err("Geçersiz dosya sayısı veya sırası.".into());
        }
        let safe_batch = sanitize_batch_id(batch_id).ok_or("Geçersiz transfer kimliği.")?;
        let safe_name = sanitize_filename(filename).ok_or("Geçersiz dosya adı.")?;

        let dir = staging_root_dir().join(&safe_batch);
        fs::create_dir_all(&dir).map_err(|e| format!("Geçici klasör oluşturulamadı: {e}"))?;
        let file_path = dir.join(&safe_name);
        let file = File::create(&file_path).map_err(|e| format!("Dosya oluşturulamadı: {e}"))?;

        let batch = self
            .batches
            .entry(safe_batch)
            .or_insert_with(|| ActiveBatch {
                file_count,
                active_files: HashMap::new(),
                completed_paths: Vec::new(),
            });
        batch.active_files.insert(
            file_idx,
            ActiveFile {
                file,
                path: file_path,
                expected_size: total_size,
                written: 0,
                hasher: blake3::Hasher::new(),
            },
        );
        Ok(())
    }

    pub fn handle_chunk(
        &mut self,
        batch_id: &str,
        file_idx: u32,
        offset: u64,
        data_b64: &str,
    ) -> Result<ChunkReceipt, String> {
        let safe_batch = sanitize_batch_id(batch_id).ok_or("Geçersiz transfer kimliği.")?;
        let batch = self
            .batches
            .get_mut(&safe_batch)
            .ok_or("Aktif transfer bulunamadı.")?;
        let af = batch
            .active_files
            .get_mut(&file_idx)
            .ok_or("Aktif dosya bulunamadı.")?;
        if offset < af.written {
            // Duplicate / retransmitted chunk: acknowledge current progress cleanly.
            return Ok(ChunkReceipt {
                next_offset: af.written,
                out_of_order: false,
                completed_file: af.written >= af.expected_size,
            });
        }
        if offset > af.written {
            // Dropped chunk ahead of us: request retransmit from `af.written` instead of aborting.
            return Ok(ChunkReceipt {
                next_offset: af.written,
                out_of_order: true,
                completed_file: false,
            });
        }
        let bytes = B64
            .decode(data_b64)
            .map_err(|_| "Dosya parçası çözümlenemedi.".to_string())?;
        if af.written.saturating_add(bytes.len() as u64) > af.expected_size {
            return Err("Dosya boyutu beklenenden büyük.".into());
        }
        af.file
            .write_all(&bytes)
            .map_err(|e| format!("Dosya yazılamadı: {e}"))?;
        af.hasher.update(&bytes);
        af.written = af.written.saturating_add(bytes.len() as u64);
        Ok(ChunkReceipt {
            next_offset: af.written,
            out_of_order: false,
            completed_file: af.written >= af.expected_size,
        })
    }

    pub fn handle_commit(
        &mut self,
        batch_id: &str,
        file_idx: u32,
        blake3_hex: &str,
        auto_paste: bool,
        put_on_os_clipboard: bool,
    ) -> Result<Option<FileClipReady>, String> {
        let safe_batch = sanitize_batch_id(batch_id).ok_or("Geçersiz transfer kimliği.")?;
        let (done_paths, ready) = {
            let batch = self
                .batches
                .get_mut(&safe_batch)
                .ok_or("Aktif transfer bulunamadı.")?;
            let mut af = batch
                .active_files
                .remove(&file_idx)
                .ok_or("Aktif dosya bulunamadı.")?;
            af.file
                .flush()
                .map_err(|e| format!("Dosya diske yazılamadı: {e}"))?;
            if af.written != af.expected_size {
                let _ = fs::remove_file(&af.path);
                return Err(format!(
                    "Dosya eksik alındı ({}/{} bayt).",
                    af.written, af.expected_size
                ));
            }
            let actual = af.hasher.finalize().to_hex().to_string();
            if actual != blake3_hex.to_ascii_lowercase() {
                let _ = fs::remove_file(&af.path);
                return Err("Dosya bütünlük doğrulaması (BLAKE3) başarısız.".into());
            }
            batch.completed_paths.push((file_idx, af.path));
            if batch.completed_paths.len() as u32 >= batch.file_count {
                batch.completed_paths.sort_by_key(|(i, _)| *i);
                let paths: Vec<PathBuf> = batch
                    .completed_paths
                    .drain(..)
                    .map(|(_, p)| p)
                    .collect();
                (Some(paths), true)
            } else {
                (None, false)
            }
        };

        if ready && let Some(paths) = done_paths {
            self.batches.remove(&safe_batch);
            if put_on_os_clipboard {
                write_clipboard_files(&paths)?;
                info!("Placed {} transferred file(s) onto OS clipboard", paths.len());
            }
            return Ok(Some(FileClipReady {
                batch_id: safe_batch,
                paths,
                auto_paste,
            }));
        }
        Ok(None)
    }
}

// ============================================================================
// Client-Side Sender
// ============================================================================

fn compute_files_signature(paths: &[PathBuf]) -> (String, u64) {
    let mut hasher = blake3::Hasher::new();
    let mut total = 0u64;
    for p in paths {
        hasher.update(p.to_string_lossy().as_bytes());
        if let Ok(meta) = fs::metadata(p) {
            total = total.saturating_add(meta.len());
            hasher.update(&meta.len().to_le_bytes());
            if let Ok(mt) = meta.modified()
                && let Ok(dur) = mt.duration_since(UNIX_EPOCH)
            {
                hasher.update(&dur.as_millis().to_le_bytes());
            }
        }
        hasher.update(&[0u8]);
    }
    (hasher.finalize().to_hex().to_string(), total)
}

fn hash_file_blake3(path: &Path) -> Result<String, String> {
    let mut f = File::open(path).map_err(|e| format!("Dosya açılamadı: {e}"))?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(|e| format!("Dosya okunamadı: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().to_hex().to_string())
}

pub fn is_local_clip_suppressed(
    suppressed_seq: Option<u64>,
    current_local_seq: u64,
    force_local: bool,
) -> bool {
    !force_local && matches!(suppressed_seq, Some(s) if s == current_local_seq)
}

pub async fn mark_remote_clipboard_active(session_id: &str, state: &AppState) {
    let cur_seq = tokio::task::spawn_blocking(clipboard_seq_number)
        .await
        .unwrap_or(0);
    state
        .remote_clip_suppressed_seq
        .lock()
        .await
        .insert(session_id.to_string(), cur_seq);
    state.last_clip_sig.lock().await.remove(session_id);
}

pub async fn sync_clipboard_files_to_session(
    session_id: String,
    auto_paste: bool,
    force_local: bool,
    state: Arc<AppState>,
    app: AppHandle,
) -> Result<SyncFilesResult, String> {
    if !state.current_settings().clipboard_file_transfer {
        return Ok(SyncFilesResult {
            has_files: false,
            already_synced: false,
            file_count: 0,
            total_bytes: 0,
            skipped_large: false,
        });
    }

    // AnyDesk-style ownership separation: if the user copied inside the remote PC
    // and hasn't copied anything new locally since then, pass Ctrl+V straight through
    // to the remote clipboard instead of re-sending an older local file.
    let cur_seq = tokio::task::spawn_blocking(clipboard_seq_number)
        .await
        .unwrap_or(0);
    let suppressed = state
        .remote_clip_suppressed_seq
        .lock()
        .await
        .get(&session_id)
        .copied();
    if is_local_clip_suppressed(suppressed, cur_seq, force_local) {
        return Ok(SyncFilesResult {
            has_files: false,
            already_synced: false,
            file_count: 0,
            total_bytes: 0,
            skipped_large: false,
        });
    }
    if suppressed.is_some() {
        state.remote_clip_suppressed_seq.lock().await.remove(&session_id);
    }

    let paths = tokio::task::spawn_blocking(read_clipboard_files)
        .await
        .map_err(|e| e.to_string())?;
    if paths.is_empty() {
        return Ok(SyncFilesResult {
            has_files: false,
            already_synced: false,
            file_count: 0,
            total_bytes: 0,
            skipped_large: false,
        });
    }

    let (sig, total_bytes) = compute_files_signature(&paths);
    let file_count = paths.len() as u32;

    // Only skip if this exact file set previously COMPLETED transfer cleanly!
    let already_synced = state
        .last_clip_sig
        .lock()
        .await
        .get(&session_id)
        .map(|s| s == &sig)
        .unwrap_or(false);
    if already_synced {
        return Ok(SyncFilesResult {
            has_files: true,
            already_synced: true,
            file_count,
            total_bytes,
            skipped_large: false,
        });
    }

    let ctrl_tx: mpsc::Sender<ControlMessage> = {
        let guard = state.client_sessions.lock().await;
        match guard.get(&session_id) {
            Some(sess) => sess.control_tx.clone(),
            None => return Err("Oturum bulunamadı.".into()),
        }
    };

    let batch_id = Uuid::new_v4().simple().to_string();
    let batch_ret = batch_id.clone();
    let is_relay = session_id.starts_with("tun-");
    let chunk_bytes = if is_relay {
        RELAY_CHUNK_BYTES
    } else {
        DIRECT_CHUNK_BYTES
    };
    let window_bytes: u64 = if is_relay {
        (RELAY_CHUNK_BYTES * 6) as u64
    } else {
        (DIRECT_CHUNK_BYTES * 12) as u64
    };

    let (fb_tx, mut fb_rx) = mpsc::unbounded_channel::<FileClipFeedback>();
    state
        .file_clip_feedback
        .lock()
        .await
        .insert(batch_id.clone(), fb_tx);

    let state_task = Arc::clone(&state);
    tokio::spawn(async move {
        let mut buf = vec![0u8; chunk_bytes];
        let mut all_ok = true;
        let mut host_rejected = false;

        'batch: for (idx, path) in paths.iter().enumerate() {
            let file_idx = idx as u32;
            let filename = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| format!("dosya_{file_idx}"));
            let meta = match fs::metadata(path) {
                Ok(m) => m,
                Err(e) => {
                    all_ok = false;
                    let _ = app.emit(
                        "file-transfer-progress",
                        FileTransferProgressEvent {
                            session_id: session_id.clone(),
                            batch_id: batch_ret.clone(),
                            filename,
                            sent_bytes: 0,
                            total_bytes: 0,
                            file_idx,
                            file_count,
                            done: true,
                            error: Some(format!("Dosya okunamadı: {e}")),
                        },
                    );
                    break 'batch;
                }
            };
            let fsize = meta.len();
            let mut file = match File::open(path) {
                Ok(f) => f,
                Err(e) => {
                    all_ok = false;
                    let _ = app.emit(
                        "file-transfer-progress",
                        FileTransferProgressEvent {
                            session_id: session_id.clone(),
                            batch_id: batch_ret.clone(),
                            filename,
                            sent_bytes: 0,
                            total_bytes: fsize,
                            file_idx,
                            file_count,
                            done: true,
                            error: Some(format!("Dosya açılamadı: {e}")),
                        },
                    );
                    break 'batch;
                }
            };

            if ctrl_tx
                .send(ControlMessage::FileClipStart {
                    batch_id: batch_ret.clone(),
                    file_idx,
                    file_count,
                    filename: filename.clone(),
                    total_size: fsize,
                })
                .await
                .is_err()
            {
                all_ok = false;
                break 'batch;
            }

            let mut offset = 0u64;
            let mut acked_offset = 0u64;
            let mut ack_supported = false;
            let mut rewound = false;
            let mut stalls = 0u32;
            let mut hasher = blake3::Hasher::new();
            let mut last_emit = std::time::Instant::now() - Duration::from_secs(1);

            while offset < fsize {
                // Drain host feedback (gap reports, ACKs, rejections).
                while let Ok(fb) = fb_rx.try_recv() {
                    match fb {
                        FileClipFeedback::BatchAck { ok: false, message } => {
                            all_ok = false;
                            host_rejected = true;
                            let _ = app.emit(
                                "file-transfer-progress",
                                FileTransferProgressEvent {
                                    session_id: session_id.clone(),
                                    batch_id: batch_ret.clone(),
                                    filename,
                                    sent_bytes: acked_offset,
                                    total_bytes: fsize,
                                    file_idx,
                                    file_count,
                                    done: true,
                                    error: Some(message),
                                },
                            );
                            break 'batch;
                        }
                        FileClipFeedback::BatchAck { ok: true, .. } => {}
                        FileClipFeedback::ChunkAck {
                            file_idx: f,
                            next_offset,
                        } if f == file_idx => {
                            ack_supported = true;
                            if next_offset > acked_offset {
                                acked_offset = next_offset;
                                stalls = 0;
                            }
                            if next_offset < offset {
                                offset = next_offset;
                                rewound = true;
                                if file.seek(SeekFrom::Start(offset)).is_err() {
                                    all_ok = false;
                                    break 'batch;
                                }
                            }
                        }
                        _ => {}
                    }
                }

                // Sliding-window flow control when host sends ChunkAcks.
                if ack_supported && offset.saturating_sub(acked_offset) >= window_bytes {
                    match tokio::time::timeout(Duration::from_secs(4), fb_rx.recv()).await {
                        Ok(Some(FileClipFeedback::BatchAck { ok: false, message })) => {
                            all_ok = false;
                            host_rejected = true;
                            let _ = app.emit(
                                "file-transfer-progress",
                                FileTransferProgressEvent {
                                    session_id: session_id.clone(),
                                    batch_id: batch_ret.clone(),
                                    filename,
                                    sent_bytes: acked_offset,
                                    total_bytes: fsize,
                                    file_idx,
                                    file_count,
                                    done: true,
                                    error: Some(message),
                                },
                            );
                            break 'batch;
                        }
                        Ok(Some(FileClipFeedback::ChunkAck {
                            file_idx: f,
                            next_offset,
                        })) if f == file_idx => {
                            if next_offset > acked_offset {
                                acked_offset = next_offset;
                                stalls = 0;
                            }
                            if next_offset < offset {
                                offset = next_offset;
                                rewound = true;
                                if file.seek(SeekFrom::Start(offset)).is_err() {
                                    all_ok = false;
                                    break 'batch;
                                }
                            }
                            continue;
                        }
                        Ok(Some(_)) => continue,
                        Ok(None) | Err(_) => {
                            stalls += 1;
                            if stalls >= 6 {
                                all_ok = false;
                                let _ = app.emit(
                                    "file-transfer-progress",
                                    FileTransferProgressEvent {
                                        session_id: session_id.clone(),
                                        batch_id: batch_ret.clone(),
                                        filename,
                                        sent_bytes: acked_offset,
                                        total_bytes: fsize,
                                        file_idx,
                                        file_count,
                                        done: true,
                                        error: Some(
                                            "Dosya aktarımı zaman aşımına uğradı (bağlantı koptu)."
                                                .into(),
                                        ),
                                    },
                                );
                                break 'batch;
                            }
                            // Rewind to last acknowledged byte and retransmit.
                            offset = acked_offset;
                            rewound = true;
                            if file.seek(SeekFrom::Start(offset)).is_err() {
                                all_ok = false;
                                break 'batch;
                            }
                            continue;
                        }
                    }
                }

                let n = match file.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(e) => {
                        all_ok = false;
                        let _ = app.emit(
                            "file-transfer-progress",
                            FileTransferProgressEvent {
                                session_id: session_id.clone(),
                                batch_id: batch_ret.clone(),
                                filename,
                                sent_bytes: offset,
                                total_bytes: fsize,
                                file_idx,
                                file_count,
                                done: true,
                                error: Some(format!("Okuma hatası: {e}")),
                            },
                        );
                        break 'batch;
                    }
                };
                if !rewound {
                    hasher.update(&buf[..n]);
                }
                let data_b64 = B64.encode(&buf[..n]);
                if ctrl_tx
                    .send(ControlMessage::FileClipChunk {
                        batch_id: batch_ret.clone(),
                        file_idx,
                        offset,
                        data_b64,
                    })
                    .await
                    .is_err()
                {
                    all_ok = false;
                    break 'batch;
                }
                offset = offset.saturating_add(n as u64);
                if last_emit.elapsed() >= Duration::from_millis(120) || offset >= fsize {
                    last_emit = std::time::Instant::now();
                    let _ = app.emit(
                        "file-transfer-progress",
                        FileTransferProgressEvent {
                            session_id: session_id.clone(),
                            batch_id: batch_ret.clone(),
                            filename: filename.clone(),
                            sent_bytes: if ack_supported { acked_offset.max(offset.saturating_sub(window_bytes)) } else { offset },
                            total_bytes: fsize,
                            file_idx,
                            file_count,
                            done: false,
                            error: None,
                        },
                    );
                }
                if is_relay {
                    let pace_ms = if ack_supported { 28 } else { 42 };
                    tokio::time::sleep(Duration::from_millis(pace_ms)).await;
                }
            }

            // Ensure tail chunks arrived cleanly when host supports ChunkAck.
            if ack_supported && fsize > 0 {
                let mut tail_stalls = 0u32;
                while acked_offset < fsize {
                    match tokio::time::timeout(Duration::from_secs(4), fb_rx.recv()).await {
                        Ok(Some(FileClipFeedback::BatchAck { ok: false, message })) => {
                            all_ok = false;
                            host_rejected = true;
                            let _ = app.emit(
                                "file-transfer-progress",
                                FileTransferProgressEvent {
                                    session_id: session_id.clone(),
                                    batch_id: batch_ret.clone(),
                                    filename,
                                    sent_bytes: acked_offset,
                                    total_bytes: fsize,
                                    file_idx,
                                    file_count,
                                    done: true,
                                    error: Some(message),
                                },
                            );
                            break 'batch;
                        }
                        Ok(Some(FileClipFeedback::ChunkAck {
                            file_idx: f,
                            next_offset,
                        })) if f == file_idx => {
                            if next_offset > acked_offset {
                                acked_offset = next_offset;
                                tail_stalls = 0;
                            }
                            if next_offset < fsize {
                                // Retransmit missing tail chunk(s).
                                rewound = true;
                                if file.seek(SeekFrom::Start(next_offset)).is_err() {
                                    all_ok = false;
                                    break 'batch;
                                }
                                let mut roff = next_offset;
                                while roff < fsize {
                                    let rn = match file.read(&mut buf) {
                                        Ok(0) => break,
                                        Ok(n) => n,
                                        Err(_) => {
                                            all_ok = false;
                                            break 'batch;
                                        }
                                    };
                                    if ctrl_tx
                                        .send(ControlMessage::FileClipChunk {
                                            batch_id: batch_ret.clone(),
                                            file_idx,
                                            offset: roff,
                                            data_b64: B64.encode(&buf[..rn]),
                                        })
                                        .await
                                        .is_err()
                                    {
                                        all_ok = false;
                                        break 'batch;
                                    }
                                    roff = roff.saturating_add(rn as u64);
                                    if is_relay {
                                        tokio::time::sleep(Duration::from_millis(28)).await;
                                    }
                                }
                            }
                        }
                        Ok(Some(_)) => {}
                        Ok(None) | Err(_) => {
                            tail_stalls += 1;
                            if tail_stalls >= 3 {
                                all_ok = false;
                                let _ = app.emit(
                                    "file-transfer-progress",
                                    FileTransferProgressEvent {
                                        session_id: session_id.clone(),
                                        batch_id: batch_ret.clone(),
                                        filename,
                                        sent_bytes: acked_offset,
                                        total_bytes: fsize,
                                        file_idx,
                                        file_count,
                                        done: true,
                                        error: Some(
                                            "Son dosya parçası onaylanmadı (zaman aşımı).".into(),
                                        ),
                                    },
                                );
                                break 'batch;
                            }
                        }
                    }
                }
            }

            let blake3_hex = if rewound {
                let p_hash = path.clone();
                match tokio::task::spawn_blocking(move || hash_file_blake3(&p_hash)).await {
                    Ok(Ok(h)) => h,
                    Ok(Err(e)) => {
                        all_ok = false;
                        let _ = app.emit(
                            "file-transfer-progress",
                            FileTransferProgressEvent {
                                session_id: session_id.clone(),
                                batch_id: batch_ret.clone(),
                                filename,
                                sent_bytes: offset,
                                total_bytes: fsize,
                                file_idx,
                                file_count,
                                done: true,
                                error: Some(e),
                            },
                        );
                        break 'batch;
                    }
                    Err(e) => {
                        all_ok = false;
                        warn!("Hash task error: {e}");
                        break 'batch;
                    }
                }
            } else {
                hasher.finalize().to_hex().to_string()
            };

            if ctrl_tx
                .send(ControlMessage::FileClipCommit {
                    batch_id: batch_ret.clone(),
                    file_idx,
                    blake3_hex,
                    auto_paste,
                })
                .await
                .is_err()
            {
                all_ok = false;
                break 'batch;
            }

            let _ = app.emit(
                "file-transfer-progress",
                FileTransferProgressEvent {
                    session_id: session_id.clone(),
                    batch_id: batch_ret.clone(),
                    filename,
                    sent_bytes: fsize,
                    total_bytes: fsize,
                    file_idx,
                    file_count,
                    done: file_idx + 1 >= file_count,
                    error: None,
                },
            );
        }

        // Wait briefly for final BatchAck before recording `sig` as completed.
        if all_ok {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            while tokio::time::Instant::now() < deadline {
                let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
                match tokio::time::timeout(rem, fb_rx.recv()).await {
                    Ok(Some(FileClipFeedback::BatchAck { ok: true, .. })) => break,
                    Ok(Some(FileClipFeedback::BatchAck { ok: false, .. })) => {
                        all_ok = false;
                        host_rejected = true;
                        break;
                    }
                    Ok(Some(_)) => continue,
                    Ok(None) | Err(_) => break,
                }
            }
        }

        state_task.file_clip_feedback.lock().await.remove(&batch_ret);
        if all_ok && !host_rejected {
            state_task
                .last_clip_sig
                .lock()
                .await
                .insert(session_id.clone(), sig);
        }
    });

    Ok(SyncFilesResult {
        has_files: true,
        already_synced: false,
        file_count,
        total_bytes,
        skipped_large: false,
    })
}

// ============================================================================
// Screenshot, Screen Recording, Restart & File Explorer Helpers
// ============================================================================

pub fn myl_ai_desk_pictures_dir() -> PathBuf {
    #[cfg(windows)]
    {
        use windows::Win32::System::Com::CoTaskMemFree;
        use windows::Win32::UI::Shell::{
            FOLDERID_Pictures, KF_FLAG_DEFAULT, SHGetKnownFolderPath,
        };
        if let Ok(pwstr) =
            unsafe { SHGetKnownFolderPath(&FOLDERID_Pictures, KF_FLAG_DEFAULT, None) }
        {
            let resolved = unsafe { pwstr.to_string() }.unwrap_or_default();
            unsafe {
                CoTaskMemFree(Some(pwstr.0 as *const _));
            }
            if !resolved.trim().is_empty() {
                return PathBuf::from(resolved).join("MYL AI DESK");
            }
        }
        if let Some(up) = std::env::var_os("USERPROFILE") {
            return PathBuf::from(up).join("Pictures").join("MYL AI DESK");
        }
    }
    #[cfg(not(windows))]
    {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join("Pictures").join("MYL AI DESK");
        }
    }
    PathBuf::from("MYL AI DESK")
}

pub fn save_screenshot_png(peer_label: &str, png_bytes: &[u8]) -> Result<String, String> {
    if png_bytes.is_empty() || png_bytes.len() > 30 * 1024 * 1024 {
        return Err("Geçersiz ekran görüntüsü boyutu.".into());
    }
    let dir = myl_ai_desk_pictures_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("Klasör oluşturulamadı: {e}"))?;
    let name = format!(
        "MYL-AI-DESK_{}_{}.png",
        sanitize_label(peer_label),
        timestamp_tag()
    );
    let path = dir.join(name);
    fs::write(&path, png_bytes).map_err(|e| format!("Ekran görüntüsü kaydedilemedi: {e}"))?;
    Ok(path.display().to_string())
}

pub fn create_recording_file(peer_label: &str, ext: &str) -> Result<(File, PathBuf), String> {
    let safe_ext = match ext.to_ascii_lowercase().as_str() {
        "mp4" => "mp4",
        "webm" => "webm",
        _ => "webm",
    };
    let dir = myl_ai_desk_pictures_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("Kayıt klasörü oluşturulamadı: {e}"))?;
    let name = format!(
        "MYL-AI-DESK_{}_{}.{}",
        sanitize_label(peer_label),
        timestamp_tag(),
        safe_ext
    );
    let path = dir.join(name);
    let file = File::create(&path).map_err(|e| format!("Kayıt dosyası oluşturulamadı: {e}"))?;
    Ok((file, path))
}

pub fn open_path_in_explorer(path: &str) -> Result<(), String> {
    let p = Path::new(path);
    if !p.exists() {
        return Err("Dosya bulunamadı.".into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        if p.is_file() {
            std::process::Command::new("explorer.exe")
                .raw_arg(format!("/select,\"{}\"", p.display()))
                .spawn()
                .map_err(|e| format!("Klasör açılamadı: {e}"))?;
        } else {
            std::process::Command::new("explorer.exe")
                .arg(p)
                .spawn()
                .map_err(|e| format!("Klasör açılamadı: {e}"))?;
        }
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("/usr/bin/open")
            .args(["-R", path])
            .spawn()
            .map_err(|e| format!("Finder açılamadı: {e}"))?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(parent) = p.parent() {
            std::process::Command::new("xdg-open")
                .arg(parent)
                .spawn()
                .map_err(|e| format!("Klasör açılamadı: {e}"))?;
        }
    }
    Ok(())
}

pub fn perform_local_restart() -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        // First try via MYLAIDeskService (LocalSystem with SeShutdownPrivilege + /f).
        let mut pipe = desk_core::secure_desktop::SecurePipeClient::new();
        let pipe_err = match pipe.request_reboot() {
            Ok(()) => return Ok(()),
            Err(e) => e,
        };
        // Fallback: run shutdown.exe directly with /f so open apps cannot block reboot.
        match std::process::Command::new("shutdown.exe")
            .args([
                "/r",
                "/f",
                "/t",
                "2",
                "/c",
                "MYL AI DESK uzaktan yeniden baslatma",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        {
            Ok(o) if o.status.success() => Ok(()),
            Ok(o) => {
                let stderr = String::from_utf8_lossy(&o.stderr).trim().to_string();
                let stdout = String::from_utf8_lossy(&o.stdout).trim().to_string();
                let detail = if !stderr.is_empty() { stderr } else { stdout };
                Err(format!(
                    "Bilgisayar yeniden başlatılamadı ({detail}; servis: {pipe_err})"
                ))
            }
            Err(e) => Err(format!(
                "shutdown.exe çalıştırılamadı ({e}; servis: {pipe_err})"
            )),
        }
    }
    #[cfg(target_os = "macos")]
    {
        let status = std::process::Command::new("/usr/bin/osascript")
            .args(["-e", "tell application \"System Events\" to restart"])
            .status()
            .map_err(|e| format!("Yeniden başlatma başarısız: {e}"))?;
        if status.success() {
            Ok(())
        } else {
            Err("macOS yeniden başlatma reddedildi.".into())
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("systemctl")
            .arg("reboot")
            .spawn()
            .map_err(|e| format!("Yeniden başlatma başarısız: {e}"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_malicious_filenames_and_verifies_blake3_roundtrip() {
        assert_eq!(
            sanitize_filename(r"..\..\Windows\System32\evil.exe").as_deref(),
            Some("evil.exe")
        );
        assert_eq!(sanitize_filename("../rapor:2027?.pdf").as_deref(), Some("rapor2027.pdf"));
        assert_eq!(sanitize_filename(".."), None);

        let mut rx = FileClipReceiver::new();
        let batch = "test_batch_123";
        let data = b"MYL AI DESK dosya transfer testi!";
        let expected_hash = blake3::hash(data).to_hex().to_string();

        rx.handle_start(batch, 0, 1, "../merhaba.txt", data.len() as u64)
            .unwrap();
        rx.handle_chunk(batch, 0, 0, &B64.encode(data)).unwrap();
        let ready = rx
            .handle_commit(batch, 0, &expected_hash, true, false)
            .unwrap()
            .expect("batch should complete");
        assert_eq!(ready.paths.len(), 1);
        assert!(ready.auto_paste);
        assert_eq!(fs::read(&ready.paths[0]).unwrap(), data);
        let _ = fs::remove_dir_all(staging_root_dir().join(batch));
    }

    #[test]
    fn handles_out_of_order_duplicate_and_empty_files() {
        let mut rx = FileClipReceiver::new();
        let batch = "test_ooo_456";
        let part1 = b"Merhaba ";
        let part2 = b"Dunya!";
        let mut full = Vec::new();
        full.extend_from_slice(part1);
        full.extend_from_slice(part2);
        let expected_hash = blake3::hash(&full).to_hex().to_string();

        rx.handle_start(batch, 0, 1, "ornek.bin", full.len() as u64)
            .unwrap();
        // Out-of-order chunk (gap at offset 0) must NOT error.
        let r_gap = rx
            .handle_chunk(batch, 0, part1.len() as u64, &B64.encode(part2))
            .unwrap();
        assert!(r_gap.out_of_order);
        assert_eq!(r_gap.next_offset, 0);

        // Retransmit part 1, then duplicate part 1, then part 2.
        let r1 = rx.handle_chunk(batch, 0, 0, &B64.encode(part1)).unwrap();
        assert!(!r1.out_of_order);
        assert_eq!(r1.next_offset, part1.len() as u64);

        let r_dup = rx.handle_chunk(batch, 0, 0, &B64.encode(part1)).unwrap();
        assert!(!r_dup.out_of_order);
        assert_eq!(r_dup.next_offset, part1.len() as u64);

        let r2 = rx
            .handle_chunk(batch, 0, part1.len() as u64, &B64.encode(part2))
            .unwrap();
        assert!(r2.completed_file);
        assert_eq!(r2.next_offset, full.len() as u64);

        let ready = rx
            .handle_commit(batch, 0, &expected_hash, true, false)
            .unwrap()
            .expect("batch should complete");
        assert_eq!(fs::read(&ready.paths[0]).unwrap(), full);
        let _ = fs::remove_dir_all(staging_root_dir().join(batch));

        // 0-byte empty file
        let empty_batch = "test_empty_789";
        let empty_hash = blake3::hash(b"").to_hex().to_string();
        rx.handle_start(empty_batch, 0, 1, "bos.txt", 0).unwrap();
        let ready_e = rx
            .handle_commit(empty_batch, 0, &empty_hash, false, false)
            .unwrap()
            .expect("empty file should complete");
        assert_eq!(fs::read(&ready_e.paths[0]).unwrap().len(), 0);
        let _ = fs::remove_dir_all(staging_root_dir().join(empty_batch));
    }

    #[test]
    fn clipboard_ownership_separation_logic() {
        assert!(is_local_clip_suppressed(Some(42), 42, false));
        assert!(!is_local_clip_suppressed(Some(42), 43, false));
        assert!(!is_local_clip_suppressed(Some(42), 42, true));
        assert!(!is_local_clip_suppressed(None, 42, false));
    }

    #[test]
    fn pictures_dir_ends_with_myl_ai_desk() {
        let dir = myl_ai_desk_pictures_dir();
        assert_eq!(
            dir.file_name().and_then(|s| s.to_str()),
            Some("MYL AI DESK")
        );
        #[cfg(windows)]
        assert!(dir.is_absolute());
    }
}
