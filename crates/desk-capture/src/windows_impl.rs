use std::time::{Duration, Instant};

use desk_core::{MonitorInfo, MonitorRect, QualityPreset};
use jpeg_encoder::{ColorType, Encoder, SamplingFactor};
use windows::Win32::Foundation::{HMODULE, LPARAM, RECT, TRUE};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, IDXGIAdapter,
    IDXGIFactory1, IDXGIOutput1, IDXGIOutputDuplication, IDXGIResource,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CDS_FULLSCREEN, CDS_TYPE,
    ChangeDisplaySettingsExW, CreateCompatibleBitmap, CreateCompatibleDC, DEVMODEW,
    DIB_RGB_COLORS, DISP_CHANGE_SUCCESSFUL, DM_PELSHEIGHT, DM_PELSWIDTH, DeleteDC, DeleteObject,
    ENUM_CURRENT_SETTINGS, EnumDisplayMonitors, EnumDisplaySettingsW, GetDC, GetDIBits,
    GetMonitorInfoW, HBITMAP, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW, ROP_CODE, ReleaseDC,
    SRCCOPY, SelectObject,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CURSOR_SHOWING, CURSORINFO, GetCursorInfo, IDC_APPSTARTING, IDC_ARROW, IDC_CROSS, IDC_HAND,
    IDC_IBEAM, IDC_NO, IDC_SIZEALL, IDC_SIZENESW, IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE, IDC_WAIT,
    LoadCursorW,
};
use windows::core::{BOOL, Interface};

use crate::{CaptureError, CaptureOptions, CapturedFrame, DirtyRect, MonitorDescriptor, ScreenCapturer};

const MONITORINFOF_PRIMARY: u32 = 1;
const MONITOR_CACHE_TTL: Duration = Duration::from_secs(3);
const DXGI_RETRY_BACKOFF: Duration = Duration::from_secs(2);

enum DxgiGrab {
    Updated,
    Timeout,
    NoPixelChange,
}

struct FrameReleaseGuard(IDXGIOutputDuplication);
impl Drop for FrameReleaseGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = self.0.ReleaseFrame();
        }
    }
}

struct DxgiDuplicator {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    dupl: IDXGIOutputDuplication,
    staging: Option<ID3D11Texture2D>,
    staging_w: u32,
    staging_h: u32,
}

struct SendDxgi(DxgiDuplicator);
// Safe because WindowsCapturer is only ever accessed via exclusive `&mut self`.
unsafe impl Send for SendDxgi {}

impl DxgiDuplicator {
    fn new_for_rect(target: MonitorRect) -> Option<Self> {
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
            let mut fallback: Option<(windows::Win32::Graphics::Dxgi::IDXGIAdapter1, windows::Win32::Graphics::Dxgi::IDXGIOutput)> = None;
            let mut chosen = None;

            for a_idx in 0..8u32 {
                let Ok(adapter) = factory.EnumAdapters1(a_idx) else {
                    break;
                };
                for o_idx in 0..8u32 {
                    let Ok(output) = adapter.EnumOutputs(o_idx) else {
                        break;
                    };
                    let Ok(desc) = output.GetDesc() else {
                        continue;
                    };
                    let rc = desc.DesktopCoordinates;
                    let w = rc.right - rc.left;
                    let h = rc.bottom - rc.top;
                    if rc.left == target.left
                        && rc.top == target.top
                        && w == target.width
                        && h == target.height
                    {
                        chosen = Some((adapter.clone(), output));
                        break;
                    }
                    if fallback.is_none() && rc.left == 0 && rc.top == 0 {
                        fallback = Some((adapter.clone(), output));
                    }
                }
                if chosen.is_some() {
                    break;
                }
            }

            let (adapter, output) = chosen.or(fallback)?;
            let adapter_base: IDXGIAdapter = adapter.cast().ok()?;
            let mut device: Option<ID3D11Device> = None;
            let mut context: Option<ID3D11DeviceContext> = None;
            let levels = [D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1];
            D3D11CreateDevice(
                Some(&adapter_base),
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .ok()?;
            let device = device?;
            let context = context?;
            let output1: IDXGIOutput1 = output.cast().ok()?;
            let dupl = output1.DuplicateOutput(&device).ok()?;

            Some(Self {
                device,
                context,
                dupl,
                staging: None,
                staging_w: 0,
                staging_h: 0,
            })
        }
    }

    fn ensure_staging(&mut self, desc: &D3D11_TEXTURE2D_DESC) -> Result<ID3D11Texture2D, ()> {
        if let Some(tex) = &self.staging
            && self.staging_w == desc.Width
            && self.staging_h == desc.Height
        {
            return Ok(tex.clone());
        }
        let mut sdesc = *desc;
        sdesc.MipLevels = 1;
        sdesc.ArraySize = 1;
        sdesc.Usage = D3D11_USAGE_STAGING;
        sdesc.BindFlags = 0;
        sdesc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        sdesc.MiscFlags = 0;

        let mut staging: Option<ID3D11Texture2D> = None;
        unsafe {
            self.device
                .CreateTexture2D(&sdesc, None, Some(&mut staging))
                .map_err(|_| ())?;
        }
        let tex = staging.ok_or(())?;
        self.staging = Some(tex.clone());
        self.staging_w = desc.Width;
        self.staging_h = desc.Height;
        Ok(tex)
    }

    fn grab_frame(
        &mut self,
        dst_bgra: &mut Vec<u8>,
        expected_w: usize,
        expected_h: usize,
        wait_ms: u32,
    ) -> Result<DxgiGrab, ()> {
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource: Option<IDXGIResource> = None;
        let res = unsafe { self.dupl.AcquireNextFrame(wait_ms, &mut info, &mut resource) };
        if let Err(e) = res {
            if e.code() == DXGI_ERROR_WAIT_TIMEOUT {
                return Ok(DxgiGrab::Timeout);
            }
            return Err(());
        }
        let _guard = FrameReleaseGuard(self.dupl.clone());

        if info.LastPresentTime == 0 && info.TotalMetadataBufferSize == 0 {
            return Ok(DxgiGrab::NoPixelChange);
        }

        let Some(res) = resource else {
            return Ok(DxgiGrab::NoPixelChange);
        };
        let gpu_tex: ID3D11Texture2D = res.cast().map_err(|_| ())?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { gpu_tex.GetDesc(&mut desc) };
        if desc.Width as usize != expected_w || desc.Height as usize != expected_h {
            return Err(());
        }

        let staging = self.ensure_staging(&desc)?;
        unsafe {
            self.context.CopyResource(&staging, &gpu_tex);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(|_| ())?;

            let row_bytes = expected_w * 4;
            let pitch = mapped.RowPitch as usize;
            let total_bytes = row_bytes * expected_h;
            dst_bgra.resize(total_bytes, 0);

            if !mapped.pData.is_null() {
                if pitch == row_bytes {
                    let src = std::slice::from_raw_parts(mapped.pData as *const u8, total_bytes);
                    dst_bgra.copy_from_slice(src);
                } else {
                    let base = mapped.pData as *const u8;
                    for y in 0..expected_h {
                        let src = std::slice::from_raw_parts(base.add(y * pitch), row_bytes);
                        dst_bgra[y * row_bytes..(y + 1) * row_bytes].copy_from_slice(src);
                    }
                }
            }
            self.context.Unmap(&staging, 0);
        }
        Ok(DxgiGrab::Updated)
    }
}

pub struct WindowsCapturer {
    rgb_buf: Vec<u8>,
    rect_bgra_buf: Vec<u8>,
    bgra_buf: Vec<u8>,
    prev_bgra_buf: Vec<u8>,
    prev_w: usize,
    prev_h: usize,
    change_seq: u64,
    cached_mem_dc: isize,
    cached_bitmap: isize,
    cached_w: usize,
    cached_h: usize,
    cached_monitors: Vec<MonitorDescriptor>,
    monitors_fetched_at: Option<Instant>,
    dxgi: Option<SendDxgi>,
    dxgi_monitor_idx: Option<usize>,
    dxgi_retry_after: Option<Instant>,
    dxgi_has_frame: bool,
    local_only: bool,
    desktop_name: String,
    desktop_handle: isize,
    pipe_client: desk_core::secure_desktop::SecurePipeClient,
    using_secure_pipe: bool,
    last_pipe_w: usize,
    last_pipe_h: usize,
    saved_display_mode: Option<(Vec<u16>, DEVMODEW)>,
}

impl WindowsCapturer {
    pub fn new() -> Self {
        Self::new_with_mode(false)
    }

    /// Creates a capturer used strictly inside `--desktop-helper` (never recurses onto the Named Pipe).
    pub fn new_local_only() -> Self {
        Self::new_with_mode(true)
    }

    fn new_with_mode(local_only: bool) -> Self {
        Self {
            rgb_buf: Vec::new(),
            rect_bgra_buf: Vec::new(),
            bgra_buf: Vec::new(),
            prev_bgra_buf: Vec::new(),
            prev_w: 0,
            prev_h: 0,
            change_seq: 0,
            cached_mem_dc: 0,
            cached_bitmap: 0,
            cached_w: 0,
            cached_h: 0,
            cached_monitors: Vec::new(),
            monitors_fetched_at: None,
            dxgi: None,
            dxgi_monitor_idx: None,
            dxgi_retry_after: None,
            dxgi_has_frame: false,
            local_only,
            desktop_name: String::new(),
            desktop_handle: 0,
            pipe_client: desk_core::secure_desktop::SecurePipeClient::new(),
            using_secure_pipe: false,
            last_pipe_w: 0,
            last_pipe_h: 0,
            saved_display_mode: None,
        }
    }

    fn reset_capture_caches(&mut self) {
        self.dxgi = None;
        self.dxgi_has_frame = false;
        self.dxgi_retry_after = None;
        self.release_gdi_cache();
        self.monitors_fetched_at = None;
        self.prev_w = 0;
        self.prev_h = 0;
    }

    /// Captures raw BGRA pixels on the currently active desktop (`Default` or `Winlogon`)
    /// inside `--desktop-helper`. Returns `Ok(None)` when pixels have not changed.
    pub fn capture_raw_bgra_local(
        &mut self,
        monitor_index: usize,
        force_full: bool,
    ) -> Result<Option<(usize, usize, &[u8])>, CaptureError> {
        use desk_core::secure_desktop::{DesktopSyncResult, sync_thread_to_input_desktop};

        match sync_thread_to_input_desktop(&mut self.desktop_name, &mut self.desktop_handle) {
            DesktopSyncResult::Switched(_) => {
                self.reset_capture_caches();
            }
            DesktopSyncResult::AccessDenied => {
                return Err(CaptureError::Failed(
                    "Aktif masaüstüne erişilemedi (Winlogon).".into(),
                ));
            }
            DesktopSyncResult::Unchanged => {}
        }

        let target = {
            let list = self.monitors_cached()?;
            list.get(monitor_index)
                .or_else(|| list.first())
                .cloned()
                .ok_or(CaptureError::InvalidMonitor(monitor_index))?
        };
        let w = target.rect.width as usize;
        let h = target.rect.height as usize;

        let grabbed = self.acquire_local_bgra(&target, monitor_index, !force_full)?;
        let Some((gw, gh, reused_cached)) = grabbed else {
            return Ok(None);
        };
        if !force_full && reused_cached {
            return Ok(None);
        }

        if !force_full
            && self.prev_w == gw
            && self.prev_h == gh
            && find_dirty_rect(&self.bgra_buf, &self.prev_bgra_buf, gw, gh).is_none()
        {
            return Ok(None);
        }

        if self.prev_bgra_buf.len() != self.bgra_buf.len() {
            self.prev_bgra_buf.resize(self.bgra_buf.len(), 0);
        }
        self.prev_bgra_buf.copy_from_slice(&self.bgra_buf);
        self.prev_w = gw;
        self.prev_h = gh;
        let _ = (w, h);
        Ok(Some((gw, gh, &self.bgra_buf)))
    }

    fn release_gdi_cache(&mut self) {
        unsafe {
            if self.cached_bitmap != 0 {
                let bmp = HBITMAP(self.cached_bitmap as *mut _);
                let _ = DeleteObject(bmp.into());
                self.cached_bitmap = 0;
            }
            if self.cached_mem_dc != 0 {
                let dc = HDC(self.cached_mem_dc as *mut _);
                let _ = DeleteDC(dc);
                self.cached_mem_dc = 0;
            }
        }
        self.cached_w = 0;
        self.cached_h = 0;
    }

    fn ensure_gdi_cache(&mut self, screen_dc: HDC, w: usize, h: usize) -> Result<(HDC, HBITMAP), CaptureError> {
        if self.cached_mem_dc != 0
            && self.cached_bitmap != 0
            && self.cached_w == w
            && self.cached_h == h
        {
            return Ok((
                HDC(self.cached_mem_dc as *mut _),
                HBITMAP(self.cached_bitmap as *mut _),
            ));
        }

        self.release_gdi_cache();

        unsafe {
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            if mem_dc.is_invalid() {
                return Err(CaptureError::Failed("CreateCompatibleDC başarısız".into()));
            }
            let bitmap = CreateCompatibleBitmap(screen_dc, w as i32, h as i32);
            if bitmap.is_invalid() {
                let _ = DeleteDC(mem_dc);
                return Err(CaptureError::Failed("CreateCompatibleBitmap başarısız".into()));
            }
            self.cached_mem_dc = mem_dc.0 as isize;
            self.cached_bitmap = bitmap.0 as isize;
            self.cached_w = w;
            self.cached_h = h;
            Ok((mem_dc, bitmap))
        }
    }

    fn monitors_cached(&mut self) -> Result<&[MonitorDescriptor], CaptureError> {
        let stale = self
            .monitors_fetched_at
            .map(|t| t.elapsed() >= MONITOR_CACHE_TTL)
            .unwrap_or(true);
        if self.cached_monitors.is_empty() || stale {
            self.cached_monitors = enumerate_monitors()?;
            self.monitors_fetched_at = Some(Instant::now());
        }
        Ok(&self.cached_monitors)
    }

    fn capture_gdi_into_bgra(&mut self, target: &MonitorDescriptor) -> Result<(), CaptureError> {
        let left = target.rect.left;
        let top = target.rect.top;
        let w = target.rect.width as usize;
        let h = target.rect.height as usize;

        unsafe {
            let screen_dc = GetDC(None);
            if screen_dc.is_invalid() {
                return Err(CaptureError::Failed("GetDC başarısız".into()));
            }
            let (mem_dc, bitmap) = match self.ensure_gdi_cache(screen_dc, w, h) {
                Ok(pair) => pair,
                Err(e) => {
                    let _ = ReleaseDC(None, screen_dc);
                    return Err(e);
                }
            };

            let old_obj = SelectObject(mem_dc, bitmap.into());
            let blt_res = BitBlt(
                mem_dc,
                0,
                0,
                w as i32,
                h as i32,
                Some(screen_dc),
                left,
                top,
                ROP_CODE(SRCCOPY.0 | CAPTUREBLT.0),
            );
            if blt_res.is_err() {
                SelectObject(mem_dc, old_obj);
                let _ = ReleaseDC(None, screen_dc);
                self.release_gdi_cache();
                return Err(CaptureError::Failed("BitBlt başarısız".into()));
            }

            self.bgra_buf.resize(w * h * 4, 0);
            let mut bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w as i32,
                    biHeight: -(h as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };

            let copied = GetDIBits(
                mem_dc,
                bitmap,
                0,
                h as u32,
                Some(self.bgra_buf.as_mut_ptr() as *mut _),
                &mut bi,
                DIB_RGB_COLORS,
            );

            SelectObject(mem_dc, old_obj);
            let _ = ReleaseDC(None, screen_dc);

            if copied == 0 {
                return Err(CaptureError::Failed("GetDIBits 0 satır döndürdü".into()));
            }
        }
        Ok(())
    }

    /// Captures via GPU-accelerated DXGI Desktop Duplication first, falling back seamlessly to GDI BitBlt.
    /// Automatically switches desktops and fails over to the `LocalSystem` Named Pipe helper on `Winlogon`
    /// (Lock Screen / PIN / Password / UAC) when running inside a user-session process.
    fn acquire_desktop(
        &mut self,
        monitor_index: usize,
        has_last_hash: bool,
    ) -> Result<Option<(usize, usize, bool)>, CaptureError> {
        use desk_core::secure_desktop::{DesktopSyncResult, sync_thread_to_input_desktop};

        match sync_thread_to_input_desktop(&mut self.desktop_name, &mut self.desktop_handle) {
            DesktopSyncResult::Switched(_) => {
                self.reset_capture_caches();
                self.using_secure_pipe = false;
                self.pipe_client.disconnect();
            }
            DesktopSyncResult::Unchanged => {
                if self.using_secure_pipe {
                    self.reset_capture_caches();
                    self.using_secure_pipe = false;
                    self.pipe_client.disconnect();
                }
            }
            DesktopSyncResult::AccessDenied if !self.local_only => {
                self.dxgi = None;
                self.dxgi_has_frame = false;
                self.release_gdi_cache();
                let force_full = !self.using_secure_pipe || !has_last_hash;
                match self
                    .pipe_client
                    .request_capture(monitor_index as u32, force_full, &mut self.bgra_buf)
                {
                    Ok(Some((w, h))) => {
                        self.using_secure_pipe = true;
                        self.last_pipe_w = w;
                        self.last_pipe_h = h;
                        return Ok(Some((w, h, false)));
                    }
                    Ok(None) => {
                        self.using_secure_pipe = true;
                        if has_last_hash {
                            return Ok(None);
                        }
                        if self.last_pipe_w > 0
                            && self.bgra_buf.len() == self.last_pipe_w * self.last_pipe_h * 4
                        {
                            return Ok(Some((self.last_pipe_w, self.last_pipe_h, true)));
                        }
                        return Ok(None);
                    }
                    Err(e) => {
                        return Err(CaptureError::Failed(format!(
                            "Kilit/PIN ekranı (Winlogon) algılandı — kilit ekranını görebilmek için MYL AI DESK yönetici servisini kurun ({e})"
                        )));
                    }
                }
            }
            DesktopSyncResult::AccessDenied => {
                return Err(CaptureError::Failed(
                    "Güvenli masaüstüne (Winlogon) erişilemedi.".into(),
                ));
            }
        }

        let target = {
            let list = self.monitors_cached()?;
            list.get(monitor_index)
                .or_else(|| list.first())
                .cloned()
                .ok_or(CaptureError::InvalidMonitor(monitor_index))?
        };
        self.acquire_local_bgra(&target, monitor_index, has_last_hash)
    }

    fn acquire_local_bgra(
        &mut self,
        target: &MonitorDescriptor,
        monitor_index: usize,
        has_last_hash: bool,
    ) -> Result<Option<(usize, usize, bool)>, CaptureError> {
        let w = target.rect.width as usize;
        let h = target.rect.height as usize;

        if self.dxgi_monitor_idx != Some(monitor_index) {
            self.dxgi = None;
            self.dxgi_has_frame = false;
            self.dxgi_retry_after = None;
            self.dxgi_monitor_idx = Some(monitor_index);
        }

        let can_try_dxgi = self.dxgi.is_some()
            || self
                .dxgi_retry_after
                .map(|t| Instant::now() >= t)
                .unwrap_or(true);

        if can_try_dxgi {
            if self.dxgi.is_none() {
                if let Some(d) = DxgiDuplicator::new_for_rect(target.rect) {
                    self.dxgi = Some(SendDxgi(d));
                    self.dxgi_has_frame = false;
                    self.dxgi_retry_after = None;
                } else {
                    self.dxgi_retry_after = Some(Instant::now() + DXGI_RETRY_BACKOFF);
                }
            }
            if let Some(d) = self.dxgi.as_mut() {
                let wait_ms = if has_last_hash { 2 } else { 12 };
                match d.0.grab_frame(&mut self.bgra_buf, w, h, wait_ms) {
                    Ok(DxgiGrab::Updated) => {
                        self.dxgi_has_frame = true;
                        return Ok(Some((w, h, false)));
                    }
                    Ok(DxgiGrab::Timeout | DxgiGrab::NoPixelChange) => {
                        if self.dxgi_has_frame && self.bgra_buf.len() == w * h * 4 {
                            if has_last_hash {
                                return Ok(None);
                            }
                            return Ok(Some((w, h, true)));
                        }
                        // First frame not delivered yet by DXGI; grab immediately via GDI so session starts in 0ms!
                    }
                    Err(()) => {
                        self.dxgi = None;
                        self.dxgi_has_frame = false;
                        self.dxgi_retry_after = Some(Instant::now() + DXGI_RETRY_BACKOFF);
                    }
                }
            }
        }

        self.capture_gdi_into_bgra(target)?;
        Ok(Some((w, h, false)))
    }

    fn prepare_encode_source(
        &mut self,
        w: usize,
        h: usize,
        opts: CaptureOptions,
        has_last_hash: bool,
        reuse_cached: bool,
    ) -> Option<(usize, usize, usize, usize, Option<DirtyRect>, bool)> {
        let dirty = if reuse_cached {
            Some((0, 0, w, h))
        } else if self.prev_w == w && self.prev_h == h {
            find_dirty_rect(&self.bgra_buf, &self.prev_bgra_buf, w, h)
        } else {
            Some((0, 0, w, h))
        };
        if dirty.is_none() && has_last_hash {
            return None;
        }

        let (enc_w, enc_h) = compute_scaled_dims(w, h, opts.max_width);
        let use_dirty = if opts.allow_dirty_rect
            && has_last_hash
            && enc_w == w
            && enc_h == h
            && let Some((dx, dy, drw, drh)) = dirty
            && (drw as u64) * (drh as u64) * 100 < (w as u64) * (h as u64) * 65
        {
            Some((dx, dy, drw, drh))
        } else {
            None
        };

        if !reuse_cached {
            if self.prev_bgra_buf.len() != self.bgra_buf.len() {
                self.prev_bgra_buf.resize(self.bgra_buf.len(), 0);
            }
            self.prev_bgra_buf.copy_from_slice(&self.bgra_buf);
            self.prev_w = w;
            self.prev_h = h;
            if dirty.is_some() {
                self.change_seq = self.change_seq.wrapping_add(1);
            }
        }

        if let Some((dx, dy, drw, drh)) = use_dirty {
            copy_bgra_rect(&self.bgra_buf, w, dx, dy, drw, drh, &mut self.rect_bgra_buf);
            Some((
                enc_w,
                enc_h,
                drw,
                drh,
                Some(DirtyRect {
                    x: dx as u16,
                    y: dy as u16,
                    width: drw as u16,
                    height: drh as u16,
                }),
                true,
            ))
        } else if enc_w == w && enc_h == h {
            Some((enc_w, enc_h, w, h, None, true))
        } else {
            bgra_to_rgb_scaled(&self.bgra_buf, w, h, enc_w, enc_h, &mut self.rgb_buf);
            Some((enc_w, enc_h, enc_w, enc_h, None, false))
        }
    }
}

impl Drop for WindowsCapturer {
    fn drop(&mut self) {
        self.restore_resolution();
        self.release_gdi_cache();
        desk_core::secure_desktop::close_desktop_handle(&mut self.desktop_handle);
    }
}

impl Default for WindowsCapturer {
    fn default() -> Self {
        Self::new()
    }
}

fn compute_scaled_dims(w: usize, h: usize, max_width: Option<usize>) -> (usize, usize) {
    if let Some(max_w) = max_width
        && w > max_w
    {
        let scale = max_w as f32 / w as f32;
        let mut nw = ((w as f32 * scale).round() as usize).max(16);
        let mut nh = ((h as f32 * scale).round() as usize).max(16);
        if nw % 2 == 1 {
            nw = nw.saturating_sub(1).max(16);
        }
        if nh % 2 == 1 {
            nh = nh.saturating_sub(1).max(16);
        }
        (nw, nh)
    } else {
        (w, h)
    }
}

unsafe extern "system" fn monitor_enum_proc(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let list = unsafe { &mut *(lparam.0 as *mut Vec<MonitorDescriptor>) };
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    let ok = unsafe { GetMonitorInfoW(hmonitor, &mut info as *mut _ as *mut MONITORINFO) };
    if ok.as_bool() {
        let rc = info.monitorInfo.rcMonitor;
        let width = (rc.right - rc.left).max(1);
        let height = (rc.bottom - rc.top).max(1);
        let is_primary = (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0;
        let idx = list.len();
        let raw_name = &info.szDevice;
        let nul_pos = raw_name.iter().position(|&c| c == 0).unwrap_or(raw_name.len());
        let dev_name = String::from_utf16_lossy(&raw_name[..nul_pos]);
        let label = if dev_name.is_empty() {
            format!("Ekran {}", idx + 1)
        } else {
            format!("Ekran {} ({})", idx + 1, dev_name.trim_start_matches("\\\\.\\"))
        };
        list.push(MonitorDescriptor {
            info: MonitorInfo {
                index: idx,
                name: label,
                width: width as u32,
                height: height as u32,
                is_primary,
            },
            rect: MonitorRect {
                left: rc.left,
                top: rc.top,
                width,
                height,
            },
        });
    }
    TRUE
}

fn enumerate_monitors() -> Result<Vec<MonitorDescriptor>, CaptureError> {
    let mut list: Vec<MonitorDescriptor> = Vec::new();
    let ok = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(monitor_enum_proc),
            LPARAM(&mut list as *mut _ as isize),
        )
    };
    if !ok.as_bool() && list.is_empty() {
        return Err(CaptureError::Failed("EnumDisplayMonitors başarısız".into()));
    }
    list.sort_by_key(|m| !m.info.is_primary);
    for (i, m) in list.iter_mut().enumerate() {
        m.info.index = i;
    }
    Ok(list)
}

fn find_dirty_rect(cur: &[u8], prev: &[u8], w: usize, h: usize) -> Option<(usize, usize, usize, usize)> {
    let row_bytes = w * 4;
    if prev.len() != cur.len() || cur.len() < row_bytes * h || w == 0 || h == 0 {
        return Some((0, 0, w, h));
    }

    let mut min_y: Option<usize> = None;
    let mut max_y: usize = 0;
    let mut min_x: usize = w;
    let mut max_x: usize = 0;

    for y in 0..h {
        let row_off = y * row_bytes;
        let rc = &cur[row_off..row_off + row_bytes];
        let rp = &prev[row_off..row_off + row_bytes];
        if rc == rp {
            continue;
        }
        if min_y.is_none() {
            min_y = Some(y);
        }
        max_y = y;

        let mut lx = 0;
        while lx < min_x && rc[lx * 4..lx * 4 + 4] == rp[lx * 4..lx * 4 + 4] {
            lx += 1;
        }
        if lx < min_x {
            min_x = lx;
        }
        let mut rx = w - 1;
        while rx > max_x && rc[rx * 4..rx * 4 + 4] == rp[rx * 4..rx * 4 + 4] {
            rx -= 1;
        }
        if rx > max_x {
            max_x = rx;
        }
    }

    let y0 = min_y?;
    let x = min_x & !7;
    let y = y0 & !7;
    let x2 = ((max_x + 1 + 7) & !7).min(w);
    let y2 = ((max_y + 1 + 7) & !7).min(h);
    Some((x, y, x2.saturating_sub(x).max(1), y2.saturating_sub(y).max(1)))
}

fn copy_bgra_rect(
    bgra: &[u8],
    src_w: usize,
    rx: usize,
    ry: usize,
    rw: usize,
    rh: usize,
    dst: &mut Vec<u8>,
) {
    let row_bytes = rw * 4;
    dst.resize(row_bytes * rh, 0);
    for row in 0..rh {
        let src_off = ((ry + row) * src_w + rx) * 4;
        let dst_off = row * row_bytes;
        dst[dst_off..dst_off + row_bytes].copy_from_slice(&bgra[src_off..src_off + row_bytes]);
    }
}

fn bgra_to_rgb_scaled(
    bgra: &[u8],
    src_w: usize,
    src_h: usize,
    dst_w: usize,
    dst_h: usize,
    dst: &mut Vec<u8>,
) {
    dst.resize(dst_w * dst_h * 3, 0);
    let max_sx = src_w.saturating_sub(1);
    let max_sy = src_h.saturating_sub(1);
    let x_scale = (src_w as f32) / (dst_w as f32);
    let y_scale = (src_h as f32) / (dst_h as f32);
    for y in 0..dst_h {
        let fy = ((y as f32 + 0.5) * y_scale - 0.5).max(0.0);
        let y0 = (fy.floor() as usize).min(max_sy);
        let y1 = (y0 + 1).min(max_sy);
        let wy = ((fy - y0 as f32) * 256.0).round() as u32;
        let wy_inv = 256 - wy;
        let row0 = y0 * src_w * 4;
        let row1 = y1 * src_w * 4;
        let dst_row = y * dst_w * 3;
        for x in 0..dst_w {
            let fx = ((x as f32 + 0.5) * x_scale - 0.5).max(0.0);
            let x0 = (fx.floor() as usize).min(max_sx);
            let x1 = (x0 + 1).min(max_sx);
            let wx = ((fx - x0 as f32) * 256.0).round() as u32;
            let wx_inv = 256 - wx;

            let i00 = row0 + x0 * 4;
            let i10 = row0 + x1 * 4;
            let i01 = row1 + x0 * 4;
            let i11 = row1 + x1 * 4;

            let w00 = wx_inv * wy_inv;
            let w10 = wx * wy_inv;
            let w01 = wx_inv * wy;
            let w11 = wx * wy;

            let r = (bgra[i00 + 2] as u32 * w00
                + bgra[i10 + 2] as u32 * w10
                + bgra[i01 + 2] as u32 * w01
                + bgra[i11 + 2] as u32 * w11
                + 32768)
                >> 16;
            let g = (bgra[i00 + 1] as u32 * w00
                + bgra[i10 + 1] as u32 * w10
                + bgra[i01 + 1] as u32 * w01
                + bgra[i11 + 1] as u32 * w11
                + 32768)
                >> 16;
            let b = (bgra[i00] as u32 * w00
                + bgra[i10] as u32 * w10
                + bgra[i01] as u32 * w01
                + bgra[i11] as u32 * w11
                + 32768)
                >> 16;

            let di = dst_row + x * 3;
            dst[di] = r.min(255) as u8;
            dst[di + 1] = g.min(255) as u8;
            dst[di + 2] = b.min(255) as u8;
        }
    }
}

fn encode_strips_parallel(
    src: &[u8],
    bpp: usize,
    color_type: ColorType,
    frame_w: u16,
    frame_h: u16,
    base_x: usize,
    base_y: usize,
    reg_w: usize,
    reg_h: usize,
    strips: usize,
    quality: u8,
    sampling: SamplingFactor,
    max_chunk_bytes: usize,
    hash: [u8; 32],
) -> Result<Vec<CapturedFrame>, CaptureError> {
    let strips = strips.clamp(1, 8);
    let raw_strip_h = (reg_h + strips - 1) / strips;
    let strip_h = ((raw_strip_h + 7) & !7).max(8);
    let row_bytes = reg_w * bpp;

    let mut ranges: Vec<(usize, usize)> = Vec::with_capacity(strips);
    let mut sy = 0usize;
    while sy < reg_h {
        let sh = strip_h.min(reg_h - sy);
        ranges.push((sy, sh));
        sy += sh;
    }

    let results: Vec<Result<Vec<u8>, CaptureError>> = if ranges.len() <= 1 {
        let (ry, rh) = ranges[0];
        let slice = &src[ry * row_bytes..(ry + rh) * row_bytes];
        vec![encode_one_jpeg(
            slice,
            reg_w as u16,
            rh as u16,
            color_type,
            quality,
            sampling,
            max_chunk_bytes,
        )]
    } else {
        std::thread::scope(|s| {
            let handles: Vec<_> = ranges
                .iter()
                .map(|&(ry, rh)| {
                    let slice = &src[ry * row_bytes..(ry + rh) * row_bytes];
                    s.spawn(move || {
                        encode_one_jpeg(
                            slice,
                            reg_w as u16,
                            rh as u16,
                            color_type,
                            quality,
                            sampling,
                            max_chunk_bytes,
                        )
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| {
                    h.join()
                        .unwrap_or_else(|_| Err(CaptureError::Encode("thread panic".into())))
                })
                .collect()
        })
    };

    let mut out = Vec::with_capacity(ranges.len());
    for ((ry, rh), res) in ranges.into_iter().zip(results.into_iter()) {
        out.push(CapturedFrame {
            width: frame_w,
            height: frame_h,
            jpeg_bytes: res?,
            hash,
            dirty_rect: Some(DirtyRect {
                x: base_x as u16,
                y: (base_y + ry) as u16,
                width: reg_w as u16,
                height: rh as u16,
            }),
        });
    }
    Ok(out)
}

fn encode_one_jpeg(
    slice: &[u8],
    w: u16,
    h: u16,
    color_type: ColorType,
    quality: u8,
    sampling: SamplingFactor,
    max_chunk_bytes: usize,
) -> Result<Vec<u8>, CaptureError> {
    let mut jpeg_bytes = Vec::with_capacity(if max_chunk_bytes > 0 {
        max_chunk_bytes.min(96 * 1024)
    } else {
        64 * 1024
    });
    let mut encoder = Encoder::new(&mut jpeg_bytes, quality);
    encoder.set_sampling_factor(sampling);
    encoder
        .encode(slice, w, h, color_type)
        .map_err(|e| CaptureError::Encode(e.to_string()))?;

    if max_chunk_bytes > 0 && jpeg_bytes.len() > max_chunk_bytes {
        jpeg_bytes.clear();
        let fallback_q = quality.saturating_sub(12).max(50);
        let mut encoder = Encoder::new(&mut jpeg_bytes, fallback_q);
        encoder.set_sampling_factor(sampling);
        encoder
            .encode(slice, w, h, color_type)
            .map_err(|e| CaptureError::Encode(e.to_string()))?;
    }
    Ok(jpeg_bytes)
}

fn system_cursor_handles() -> &'static [(isize, &'static str)] {
    use std::sync::OnceLock;
    static HANDLES: OnceLock<Vec<(isize, &'static str)>> = OnceLock::new();
    HANDLES.get_or_init(|| {
        let defs = [
            (IDC_ARROW, "default"),
            (IDC_IBEAM, "text"),
            (IDC_HAND, "pointer"),
            (IDC_WAIT, "wait"),
            (IDC_APPSTARTING, "progress"),
            (IDC_CROSS, "crosshair"),
            (IDC_SIZENS, "ns-resize"),
            (IDC_SIZEWE, "ew-resize"),
            (IDC_SIZENWSE, "nwse-resize"),
            (IDC_SIZENESW, "nesw-resize"),
            (IDC_SIZEALL, "move"),
            (IDC_NO, "not-allowed"),
        ];
        let mut out = Vec::with_capacity(defs.len());
        for (id, css) in defs {
            if let Ok(h) = unsafe { LoadCursorW(None, id) }
                && !h.is_invalid()
            {
                out.push((h.0 as isize, css));
            }
        }
        out
    })
}

impl ScreenCapturer for WindowsCapturer {
    fn monitors(&self) -> Result<Vec<MonitorDescriptor>, CaptureError> {
        enumerate_monitors()
    }

    fn capture_frame(
        &mut self,
        monitor_index: usize,
        quality: QualityPreset,
    ) -> Result<CapturedFrame, CaptureError> {
        match self.capture_frame_if_changed(monitor_index, quality, None, None)? {
            Some(frame) => Ok(frame),
            None => Err(CaptureError::Failed("Kare yakalanamadı".into())),
        }
    }

    fn capture_frame_if_changed(
        &mut self,
        monitor_index: usize,
        quality: QualityPreset,
        last_hash: Option<[u8; 32]>,
        max_width_override: Option<usize>,
    ) -> Result<Option<CapturedFrame>, CaptureError> {
        let opts = CaptureOptions {
            jpeg_quality: quality.jpeg_quality(),
            max_width: max_width_override,
            sharp_chroma_444: matches!(quality, QualityPreset::Ultra | QualityPreset::High),
            allow_dirty_rect: false,
        };
        self.capture_frame_with_options(monitor_index, opts, last_hash)
    }

    fn capture_frame_with_options(
        &mut self,
        monitor_index: usize,
        opts: CaptureOptions,
        last_hash: Option<[u8; 32]>,
    ) -> Result<Option<CapturedFrame>, CaptureError> {
        let Some((w, h, reuse_cached)) = self.acquire_desktop(monitor_index, last_hash.is_some())? else {
            return Ok(None);
        };
        let Some((enc_w, enc_h, reg_w, reg_h, dirty_rect, use_bgra)) =
            self.prepare_encode_source(w, h, opts, last_hash.is_some(), reuse_cached)
        else {
            return Ok(None);
        };

        let sampling = if opts.sharp_chroma_444 {
            SamplingFactor::F_1_1
        } else {
            SamplingFactor::F_2_2
        };
        let (src, color_type): (&[u8], ColorType) = if use_bgra {
            if dirty_rect.is_some() {
                (&self.rect_bgra_buf, ColorType::Bgra)
            } else {
                (&self.bgra_buf, ColorType::Bgra)
            }
        } else {
            (&self.rgb_buf, ColorType::Rgb)
        };

        let jpeg_bytes = encode_one_jpeg(
            src,
            reg_w as u16,
            reg_h as u16,
            color_type,
            opts.jpeg_quality,
            sampling,
            0,
        )?;
        let mut hash = [0u8; 32];
        hash[..8].copy_from_slice(&self.change_seq.to_le_bytes());

        Ok(Some(CapturedFrame {
            width: enc_w as u16,
            height: enc_h as u16,
            jpeg_bytes,
            hash,
            dirty_rect,
        }))
    }

    fn capture_tiles_with_options(
        &mut self,
        monitor_index: usize,
        opts: CaptureOptions,
        last_hash: Option<[u8; 32]>,
        max_chunk_bytes: usize,
    ) -> Result<Vec<CapturedFrame>, CaptureError> {
        let Some((w, h, reuse_cached)) = self.acquire_desktop(monitor_index, last_hash.is_some())? else {
            return Ok(Vec::new());
        };
        let Some((enc_w, enc_h, reg_w, reg_h, dirty_rect, use_bgra)) =
            self.prepare_encode_source(w, h, opts, last_hash.is_some(), reuse_cached)
        else {
            return Ok(Vec::new());
        };

        let sampling = if opts.sharp_chroma_444 {
            SamplingFactor::F_1_1
        } else {
            SamplingFactor::F_2_2
        };
        let (src, bpp, color_type): (&[u8], usize, ColorType) = if use_bgra {
            if dirty_rect.is_some() {
                (&self.rect_bgra_buf, 4, ColorType::Bgra)
            } else {
                (&self.bgra_buf, 4, ColorType::Bgra)
            }
        } else {
            (&self.rgb_buf, 3, ColorType::Rgb)
        };

        let (base_x, base_y) = match dirty_rect {
            Some(r) => (r.x as usize, r.y as usize),
            None => (0, 0),
        };
        let mut hash = [0u8; 32];
        hash[..8].copy_from_slice(&self.change_seq.to_le_bytes());

        // Direct LAN / P2P mode (`max_chunk_bytes == 0`): encode ONE atomic frame with
        // AVX2 SIMD + ColorType::Bgra (zero strip-thread overhead, zero tearing, 1 FrameAck!).
        if max_chunk_bytes == 0 {
            let jpeg_bytes = encode_one_jpeg(
                src,
                reg_w as u16,
                reg_h as u16,
                color_type,
                opts.jpeg_quality,
                sampling,
                0,
            )?;
            return Ok(vec![CapturedFrame {
                width: enc_w as u16,
                height: enc_h as u16,
                jpeg_bytes,
                hash,
                dirty_rect,
            }]);
        }

        // Chunk-limited mode (WSS-443): encode once for small/medium frames, split in parallel if oversized.
        let single = encode_one_jpeg(
            src,
            reg_w as u16,
            reg_h as u16,
            color_type,
            opts.jpeg_quality,
            sampling,
            0,
        )?;
        if single.len() <= max_chunk_bytes {
            return Ok(vec![CapturedFrame {
                width: enc_w as u16,
                height: enc_h as u16,
                jpeg_bytes: single,
                hash,
                dirty_rect,
            }]);
        }

        let strips = ((single.len().saturating_mul(13) / 10 + max_chunk_bytes - 1)
            / max_chunk_bytes)
            .clamp(2, 8);
        encode_strips_parallel(
            src,
            bpp,
            color_type,
            enc_w as u16,
            enc_h as u16,
            base_x,
            base_y,
            reg_w,
            reg_h,
            strips,
            opts.jpeg_quality,
            sampling,
            max_chunk_bytes,
            hash,
        )
    }

    fn cursor_css_shape(&self) -> Option<&'static str> {
        let mut ci = CURSORINFO {
            cbSize: std::mem::size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        if unsafe { GetCursorInfo(&mut ci) }.is_err()
            || ci.flags != CURSOR_SHOWING
            || ci.hCursor.is_invalid()
        {
            return Some("default");
        }
        let cur = ci.hCursor.0 as isize;
        for &(handle, css) in system_cursor_handles() {
            if handle == cur {
                return Some(css);
            }
        }
        Some("default")
    }

    fn adapt_resolution(
        &mut self,
        monitor_index: usize,
        width: u32,
        height: u32,
    ) -> Result<(), CaptureError> {
        let req_w = width.max(800);
        let req_h = height.max(600);
        let target_ratio = req_w as f64 / req_h as f64;

        let device_name_w: Vec<u16> = unsafe {
            let mut hmons: Vec<(bool, Vec<u16>)> = Vec::new();
            unsafe extern "system" fn cb(
                hm: HMONITOR,
                _hdc: HDC,
                _rc: *mut RECT,
                lp: LPARAM,
            ) -> BOOL {
                let out = unsafe { &mut *(lp.0 as *mut Vec<(bool, Vec<u16>)>) };
                let mut info = MONITORINFOEXW::default();
                info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
                if unsafe { GetMonitorInfoW(hm, &mut info as *mut _ as *mut MONITORINFO) }.as_bool()
                {
                    let is_primary = (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0;
                    let nul = info
                        .szDevice
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(info.szDevice.len());
                    let mut name = info.szDevice[..nul].to_vec();
                    name.push(0);
                    out.push((is_primary, name));
                }
                TRUE
            }
            let _ = EnumDisplayMonitors(
                None,
                None,
                Some(cb),
                LPARAM(&mut hmons as *mut _ as isize),
            );
            hmons.sort_by_key(|(p, _)| !*p);
            hmons
                .get(monitor_index)
                .or_else(|| hmons.first())
                .map(|(_, n)| n.clone())
                .ok_or(CaptureError::InvalidMonitor(monitor_index))?
        };

        let dev_pcw = windows::core::PCWSTR(device_name_w.as_ptr());
        let mut cur_mode = DEVMODEW::default();
        cur_mode.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
        if !unsafe { EnumDisplaySettingsW(dev_pcw, ENUM_CURRENT_SETTINGS, &mut cur_mode) }.as_bool()
        {
            return Err(CaptureError::Failed("Mevcut ekran modu okunamadı.".into()));
        }

        if self.saved_display_mode.is_none() {
            self.saved_display_mode = Some((device_name_w.clone(), cur_mode));
        }

        let cur_bpp = cur_mode.dmBitsPerPel;
        let cur_hz = cur_mode.dmDisplayFrequency;
        let mut best_mode: Option<DEVMODEW> = None;
        let mut best_score = u64::MAX;

        for idx in 0..256u32 {
            let mut mode = DEVMODEW::default();
            mode.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
            if !unsafe {
                EnumDisplaySettingsW(
                    dev_pcw,
                    windows::Win32::Graphics::Gdi::ENUM_DISPLAY_SETTINGS_MODE(idx),
                    &mut mode,
                )
            }
            .as_bool()
            {
                break;
            }
            if mode.dmBitsPerPel != cur_bpp || mode.dmPelsWidth < 800 || mode.dmPelsHeight < 600 {
                continue;
            }
            let mw = mode.dmPelsWidth;
            let mh = mode.dmPelsHeight;
            let ratio = mw as f64 / mh as f64;
            let ratio_pen = ((ratio - target_ratio).abs() * 1000.0) as u64;
            let dim_pen = mw.abs_diff(req_w) as u64 + mh.abs_diff(req_h) as u64;
            let hz_pen = if cur_hz > 0 && mode.dmDisplayFrequency != cur_hz {
                200
            } else {
                0
            };
            let score = ratio_pen * 4 + dim_pen + hz_pen;
            if score < best_score {
                best_score = score;
                best_mode = Some(mode);
            }
        }

        let Some(mut chosen) = best_mode else {
            return Err(CaptureError::Failed("Uygun çözünürlük bulunamadı.".into()));
        };
        chosen.dmFields |= DM_PELSWIDTH | DM_PELSHEIGHT;

        let res = unsafe {
            ChangeDisplaySettingsExW(dev_pcw, Some(&chosen), None, CDS_FULLSCREEN, None)
        };
        if res == DISP_CHANGE_SUCCESSFUL {
            self.reset_capture_caches();
            Ok(())
        } else {
            Err(CaptureError::Failed(format!(
                "Çözünürlük değiştirilemedi (kod {}).",
                res.0
            )))
        }
    }

    fn restore_resolution(&mut self) {
        if let Some((dev_name, orig_mode)) = self.saved_display_mode.take() {
            let dev_pcw = windows::core::PCWSTR(dev_name.as_ptr());
            let mut mode = orig_mode;
            mode.dmFields |= DM_PELSWIDTH | DM_PELSHEIGHT;
            unsafe {
                let _ = ChangeDisplaySettingsExW(dev_pcw, Some(&mode), None, CDS_TYPE(0), None);
            }
            self.reset_capture_caches();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dirty_rect_detects_single_pixel_change() {
        let w = 64usize;
        let h = 64usize;
        let prev = vec![10u8; w * h * 4];
        let cur_same = prev.clone();
        assert_eq!(find_dirty_rect(&cur_same, &prev, w, h), None);

        let mut cur_diff = prev.clone();
        let idx = (18 * w + 20) * 4;
        cur_diff[idx] = 250;
        let rect = find_dirty_rect(&cur_diff, &prev, w, h).expect("should detect change");
        assert_eq!(rect, (16, 16, 8, 8));
    }

    #[test]
    fn capture_tiles_splits_oversized_frame_into_dirty_rects() {
        let mut cap = WindowsCapturer::new();
        let opts = CaptureOptions {
            jpeg_quality: 94,
            max_width: None,
            sharp_chroma_444: true,
            allow_dirty_rect: false,
        };
        let t0 = Instant::now();
        let tiles = cap
            .capture_tiles_with_options(0, opts, None, 8_000)
            .expect("tiled capture");
        let elapsed_ms = t0.elapsed().as_millis();
        println!("PARALLEL_TILED_CAPTURE strips={} ms={elapsed_ms} bytes={}", tiles.len(), tiles.iter().map(|t| t.jpeg_bytes.len()).sum::<usize>());
        assert!(tiles.len() >= 2, "expected multiple strips, got {}", tiles.len());
        let expected_h = tiles[0].height as usize;
        let mut covered_h = 0usize;
        for t in &tiles {
            let r = t.dirty_rect.expect("tile must carry dirty_rect");
            assert_eq!(r.x, 0);
            assert_eq!(r.width, t.width);
            assert_eq!(&t.jpeg_bytes[0..2], &[0xFF, 0xD8]);
            covered_h += r.height as usize;
        }
        assert_eq!(covered_h, expected_h, "strips must cover full frame height");
    }

    #[test]
    fn windows_enumerate_and_capture() {
        let mut cap = WindowsCapturer::new();
        let mons = cap.monitors().expect("monitor enumeration");
        assert!(!mons.is_empty(), "at least one monitor should exist");
        let t0 = Instant::now();
        let frame = cap
            .capture_frame(0, QualityPreset::LowBandwidth)
            .expect("capture frame");
        println!("SINGLE_FRAME_BGRA_SIMD ms={} bytes={} dxgi={}", t0.elapsed().as_millis(), frame.jpeg_bytes.len(), cap.dxgi.is_some());
        assert!(frame.jpeg_bytes.len() > 100);
        assert_eq!(&frame.jpeg_bytes[0..2], &[0xFF, 0xD8]);

        let scaled = cap
            .capture_frame_if_changed(0, QualityPreset::Balanced, None, Some(640))
            .expect("scaled capture")
            .expect("should return frame when last_hash is None");
        assert!(scaled.width <= 640, "expected width <= 640, got {}", scaled.width);
        assert_eq!(&scaled.jpeg_bytes[0..2], &[0xFF, 0xD8]);
    }
}
