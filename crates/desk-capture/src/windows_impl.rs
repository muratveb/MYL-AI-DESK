use desk_core::{MonitorInfo, MonitorRect, QualityPreset};
use jpeg_encoder::{ColorType, Encoder};
use windows::Win32::Foundation::{LPARAM, RECT, TRUE};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleBitmap,
    CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, EnumDisplayMonitors, GetDC,
    GetDIBits, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW, ReleaseDC, SRCCOPY,
    SelectObject,
};
use windows::core::BOOL;

use crate::{CaptureError, CapturedFrame, MonitorDescriptor, ScreenCapturer};

const MONITORINFOF_PRIMARY: u32 = 1;

pub struct WindowsCapturer {
    rgb_buf: Vec<u8>,
    bgra_buf: Vec<u8>,
    scaled_buf: Vec<u8>,
}

impl WindowsCapturer {
    pub fn new() -> Self {
        Self {
            rgb_buf: Vec::new(),
            bgra_buf: Vec::new(),
            scaled_buf: Vec::new(),
        }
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

fn downscale_rgb_nearest(
    src: &[u8],
    src_w: usize,
    src_h: usize,
    dst_w: usize,
    dst_h: usize,
    dst: &mut Vec<u8>,
) {
    dst.resize(dst_w * dst_h * 3, 0);
    for y in 0..dst_h {
        let sy = (y * src_h) / dst_h;
        let src_row = sy * src_w * 3;
        let dst_row = y * dst_w * 3;
        for x in 0..dst_w {
            let sx = (x * src_w) / dst_w;
            let si = src_row + sx * 3;
            let di = dst_row + x * 3;
            dst[di] = src[si];
            dst[di + 1] = src[si + 1];
            dst[di + 2] = src[si + 2];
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
        let list = enumerate_monitors()?;
        let target = list
            .get(monitor_index)
            .or_else(|| list.first())
            .ok_or(CaptureError::InvalidMonitor(monitor_index))?;

        let left = target.rect.left;
        let top = target.rect.top;
        let w = target.rect.width as usize;
        let h = target.rect.height as usize;

        unsafe {
            let screen_dc = GetDC(None);
            if screen_dc.is_invalid() {
                return Err(CaptureError::Failed("GetDC başarısız".into()));
            }
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            if mem_dc.is_invalid() {
                let _ = ReleaseDC(None, screen_dc);
                return Err(CaptureError::Failed("CreateCompatibleDC başarısız".into()));
            }
            let bitmap = CreateCompatibleBitmap(screen_dc, w as i32, h as i32);
            if bitmap.is_invalid() {
                let _ = DeleteDC(mem_dc);
                let _ = ReleaseDC(None, screen_dc);
                return Err(CaptureError::Failed("CreateCompatibleBitmap başarısız".into()));
            }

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
                    let _ = DeleteObject(bitmap.into());
                    let _ = DeleteDC(mem_dc);
                    let _ = ReleaseDC(None, screen_dc);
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
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(None, screen_dc);

            if copied == 0 {
                return Err(CaptureError::Failed("GetDIBits 0 satır döndürdü".into()));
            }
        }

        // Convert BGRA -> RGB.
        self.rgb_buf.resize(w * h * 3, 0);
        for (src, dst) in self
            .bgra_buf
            .chunks_exact(4)
            .zip(self.rgb_buf.chunks_exact_mut(3))
        {
            dst[0] = src[2];
            dst[1] = src[1];
            dst[2] = src[0];
        }

        let scale = quality.scale_factor();
        // Clamp width/height to <= u16::MAX and downscale if requested or very large (>1920px wide on Auto).
        let effective_scale = if scale < 1.0 {
            scale
        } else if w > 1920 && matches!(quality, QualityPreset::Auto | QualityPreset::Balanced) {
            1920.0 / w as f32
        } else {
            1.0
        };

        let (enc_w, enc_h, enc_slice) = if effective_scale < 0.99 {
            let nw = ((w as f32 * effective_scale).round() as usize).max(16);
            let nh = ((h as f32 * effective_scale).round() as usize).max(16);
            downscale_rgb_nearest(&self.rgb_buf, w, h, nw, nh, &mut self.scaled_buf);
            (nw, nh, self.scaled_buf.as_slice())
        } else {
            (w, h, self.rgb_buf.as_slice())
        };

        // Fast sample-based frame hash to skip encoding identical frames.
        let mut hasher = blake3::Hasher::new();
        let step = (enc_slice.len() / 2048).max(1);
        for i in (0..enc_slice.len()).step_by(step) {
            let end = (i + 16).min(enc_slice.len());
            hasher.update(&enc_slice[i..end]);
        }
        let hash = *hasher.finalize().as_bytes();

        let mut jpeg_bytes = Vec::with_capacity(64 * 1024);
        let encoder = Encoder::new(&mut jpeg_bytes, quality.jpeg_quality());
        encoder
            .encode(enc_slice, enc_w as u16, enc_h as u16, ColorType::Rgb)
            .map_err(|e| CaptureError::Encode(e.to_string()))?;

        Ok(CapturedFrame {
            width: enc_w as u16,
            height: enc_h as u16,
            jpeg_bytes,
            hash,
        })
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
    }
}
