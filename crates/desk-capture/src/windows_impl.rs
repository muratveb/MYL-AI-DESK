use std::time::{Duration, Instant};

use desk_core::{MonitorInfo, MonitorRect, QualityPreset};
use jpeg_encoder::{ColorType, Encoder, SamplingFactor};
use windows::Win32::Foundation::{LPARAM, RECT, TRUE};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleBitmap,
    CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, EnumDisplayMonitors, GetDC,
    GetDIBits, GetMonitorInfoW, HBITMAP, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW, ReleaseDC,
    SRCCOPY, SelectObject,
};
use windows::core::BOOL;

use crate::{CaptureError, CapturedFrame, MonitorDescriptor, ScreenCapturer};

const MONITORINFOF_PRIMARY: u32 = 1;
const MONITOR_CACHE_TTL: Duration = Duration::from_secs(3);

pub struct WindowsCapturer {
    rgb_buf: Vec<u8>,
    bgra_buf: Vec<u8>,
    cached_mem_dc: isize,
    cached_bitmap: isize,
    cached_w: usize,
    cached_h: usize,
    cached_monitors: Vec<MonitorDescriptor>,
    monitors_fetched_at: Option<Instant>,
}

impl WindowsCapturer {
    pub fn new() -> Self {
        Self {
            rgb_buf: Vec::new(),
            bgra_buf: Vec::new(),
            cached_mem_dc: 0,
            cached_bitmap: 0,
            cached_w: 0,
            cached_h: 0,
            cached_monitors: Vec::new(),
            monitors_fetched_at: None,
        }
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
}

impl Drop for WindowsCapturer {
    fn drop(&mut self) {
        self.release_gdi_cache();
    }
}

impl Default for WindowsCapturer {
    fn default() -> Self {
        Self::new()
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
    // Sort so primary monitor is always index 0.
    list.sort_by_key(|m| !m.info.is_primary);
    for (i, m) in list.iter_mut().enumerate() {
        m.info.index = i;
    }
    Ok(list)
}

fn hash_bgra_sampled(bgra: &[u8]) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    let step = (bgra.len() / 2048).max(16);
    for i in (0..bgra.len()).step_by(step) {
        let end = (i + 16).min(bgra.len());
        hasher.update(&bgra[i..end]);
    }
    *hasher.finalize().as_bytes()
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
    if dst_w == src_w && dst_h == src_h {
        for (src, d) in bgra.chunks_exact(4).zip(dst.chunks_exact_mut(3)) {
            d[0] = src[2];
            d[1] = src[1];
            d[2] = src[0];
        }
        return;
    }
    for y in 0..dst_h {
        let sy = (y * src_h) / dst_h;
        let src_row = sy * src_w * 4;
        let dst_row = y * dst_w * 3;
        for x in 0..dst_w {
            let sx = (x * src_w) / dst_w;
            let si = src_row + sx * 4;
            let di = dst_row + x * 3;
            dst[di] = bgra[si + 2];
            dst[di + 1] = bgra[si + 1];
            dst[di + 2] = bgra[si];
        }
    }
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
        let target = {
            let list = self.monitors_cached()?;
            list.get(monitor_index)
                .or_else(|| list.first())
                .cloned()
                .ok_or(CaptureError::InvalidMonitor(monitor_index))?
        };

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
                SRCCOPY | CAPTUREBLT,
            );
            if blt_res.is_err() {
                // Retry without CAPTUREBLT (some environments/headless sessions disallow it).
                let retry = BitBlt(
                    mem_dc,
                    0,
                    0,
                    w as i32,
                    h as i32,
                    Some(screen_dc),
                    left,
                    top,
                    SRCCOPY,
                );
                if retry.is_err() {
                    SelectObject(mem_dc, old_obj);
                    let _ = ReleaseDC(None, screen_dc);
                    self.release_gdi_cache();
                    return Err(CaptureError::Failed("BitBlt başarısız".into()));
                }
            }

            self.bgra_buf.resize(w * h * 4, 0);
            let mut bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w as i32,
                    // Negative height requests top-down DIB.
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

        // Hash raw BGRA buffer BEFORE color conversion and JPEG encode to save CPU on idle screens.
        let hash = hash_bgra_sampled(&self.bgra_buf);
        if last_hash == Some(hash) {
            return Ok(None);
        }

        let mut effective_scale = quality.scale_factor();
        if let Some(max_w) = max_width_override {
            let scaled_w = w as f32 * effective_scale;
            if scaled_w > max_w as f32 {
                effective_scale = max_w as f32 / w as f32;
            }
        } else if w > 1920
            && matches!(quality, QualityPreset::Auto | QualityPreset::Balanced)
            && (w as f32 * effective_scale) > 1920.0
        {
            effective_scale = 1920.0 / w as f32;
        }

        let (enc_w, enc_h) = if effective_scale < 0.99 {
            let mut nw = ((w as f32 * effective_scale).round() as usize).max(16);
            let mut nh = ((h as f32 * effective_scale).round() as usize).max(16);
            // Keep dimensions even for 4:2:0 chroma subsampling efficiency.
            if nw % 2 == 1 {
                nw = nw.saturating_sub(1).max(16);
            }
            if nh % 2 == 1 {
                nh = nh.saturating_sub(1).max(16);
            }
            (nw, nh)
        } else {
            (w, h)
        };

        // Single-pass BGRA -> scaled RGB conversion directly into self.rgb_buf.
        bgra_to_rgb_scaled(&self.bgra_buf, w, h, enc_w, enc_h, &mut self.rgb_buf);

        let mut jpeg_bytes = Vec::with_capacity(48 * 1024);
        let mut encoder = Encoder::new(&mut jpeg_bytes, quality.jpeg_quality());
        encoder.set_sampling_factor(SamplingFactor::F_2_2);
        encoder
            .encode(&self.rgb_buf, enc_w as u16, enc_h as u16, ColorType::Rgb)
            .map_err(|e| CaptureError::Encode(e.to_string()))?;

        Ok(Some(CapturedFrame {
            width: enc_w as u16,
            height: enc_h as u16,
            jpeg_bytes,
            hash,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_enumerate_and_capture() {
        let mut cap = WindowsCapturer::new();
        let mons = cap.monitors().expect("monitor enumeration");
        assert!(!mons.is_empty(), "at least one monitor should exist");
        let frame = cap
            .capture_frame(0, QualityPreset::LowBandwidth)
            .expect("capture frame");
        assert!(frame.jpeg_bytes.len() > 100);
        // Valid JPEG SOI marker (0xFF, 0xD8).
        assert_eq!(&frame.jpeg_bytes[0..2], &[0xFF, 0xD8]);

        // Test max_width_override scaling.
        let scaled = cap
            .capture_frame_if_changed(0, QualityPreset::Balanced, None, Some(640))
            .expect("scaled capture")
            .expect("should return frame when last_hash is None");
        assert!(scaled.width <= 640, "expected width <= 640, got {}", scaled.width);
        assert_eq!(&scaled.jpeg_bytes[0..2], &[0xFF, 0xD8]);
    }
}
