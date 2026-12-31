use std::time::{Duration, Instant};

use desk_core::{MonitorInfo, MonitorRect, QualityPreset};
use jpeg_encoder::{ColorType, Encoder, SamplingFactor};
use xcap::Monitor;

use crate::{
    CaptureError, CaptureOptions, CapturedFrame, DirtyRect, MonitorDescriptor, ScreenCapturer,
};

const MONITOR_CACHE_TTL: Duration = Duration::from_secs(3);

pub struct MacosCapturer {
    rgb_buf: Vec<u8>,
    prev_rgba: Vec<u8>,
    prev_w: usize,
    prev_h: usize,
    change_seq: u64,
    cached_monitors: Vec<(Monitor, MonitorDescriptor)>,
    monitors_fetched_at: Option<Instant>,
}

impl MacosCapturer {
    pub fn new() -> Self {
        Self {
            rgb_buf: Vec::new(),
            prev_rgba: Vec::new(),
            prev_w: 0,
            prev_h: 0,
            change_seq: 0,
            cached_monitors: Vec::new(),
            monitors_fetched_at: None,
        }
    }

    fn refresh_monitors_if_needed(&mut self) -> Result<(), CaptureError> {
        let stale = self
            .monitors_fetched_at
            .map(|t| t.elapsed() >= MONITOR_CACHE_TTL)
            .unwrap_or(true);
        if !self.cached_monitors.is_empty() && !stale {
            return Ok(());
        }
        let raw = Monitor::all().map_err(|e| CaptureError::Failed(e.to_string()))?;
        let mut list: Vec<(Monitor, MonitorDescriptor)> = Vec::with_capacity(raw.len());
        for (idx, m) in raw.into_iter().enumerate() {
            let x = m.x().unwrap_or(0);
            let y = m.y().unwrap_or(0);
            let w = m.width().unwrap_or(1440).max(1);
            let h = m.height().unwrap_or(900).max(1);
            let is_primary = m.is_primary().unwrap_or(idx == 0);
            let name = m
                .name()
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("Ekran {}", idx + 1));
            list.push((
                m,
                MonitorDescriptor {
                    info: MonitorInfo {
                        index: idx,
                        name,
                        width: w,
                        height: h,
                        is_primary,
                    },
                    rect: MonitorRect {
                        left: x,
                        top: y,
                        width: w as i32,
                        height: h as i32,
                    },
                },
            ));
        }
        list.sort_by_key(|(_, d)| !d.info.is_primary);
        for (i, (_, d)) in list.iter_mut().enumerate() {
            d.info.index = i;
        }
        self.cached_monitors = list;
        self.monitors_fetched_at = Some(Instant::now());
        Ok(())
    }
}

impl Default for MacosCapturer {
    fn default() -> Self {
        Self::new()
    }
}

/// Exact row-by-row RGBA diff returning the tightest 8-pixel-aligned dirty rectangle.
fn find_dirty_rect_rgba(cur: &[u8], prev: &[u8], w: usize, h: usize) -> Option<(usize, usize, usize, usize)> {
    let row_bytes = w * 4;
    if prev.len() != cur.len() || cur.len() < row_bytes * h || w == 0 || h == 0 {
        return Some((0, 0, w, h));
    }

    let mut min_y: Option<usize> = None;
    let mut max_y: usize = 0;
    let mut min_x: usize = w;
    let mut max_x: usize = 0;

    for y in 0..h {
        let off = y * row_bytes;
        let rc = &cur[off..off + row_bytes];
        let rp = &prev[off..off + row_bytes];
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

fn rgba_scale_if_needed(src: &[u8], src_w: usize, src_h: usize, dst_w: usize, dst_h: usize) -> Vec<u8> {
    if dst_w == src_w && dst_h == src_h {
        return src.to_vec();
    }
    let mut dst = vec![0u8; dst_w * dst_h * 4];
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
        let r0 = y0 * src_w * 4;
        let r1 = y1 * src_w * 4;
        let dr = y * dst_w * 4;
        for x in 0..dst_w {
            let fx = ((x as f32 + 0.5) * x_scale - 0.5).max(0.0);
            let x0 = (fx.floor() as usize).min(max_sx);
            let x1 = (x0 + 1).min(max_sx);
            let wx = ((fx - x0 as f32) * 256.0).round() as u32;
            let wx_inv = 256 - wx;

            let i00 = r0 + x0 * 4;
            let i10 = r0 + x1 * 4;
            let i01 = r1 + x0 * 4;
            let i11 = r1 + x1 * 4;
            let w00 = wx_inv * wy_inv;
            let w10 = wx * wy_inv;
            let w01 = wx_inv * wy;
            let w11 = wx * wy;
            let di = dr + x * 4;
            for c in 0..3 {
                let v = (src[i00 + c] as u32 * w00
                    + src[i10 + c] as u32 * w10
                    + src[i01 + c] as u32 * w01
                    + src[i11 + c] as u32 * w11
                    + 32768)
                    >> 16;
                dst[di + c] = v.min(255) as u8;
            }
            dst[di + 3] = 255;
        }
    }
    dst
}

fn rgba_rect_to_rgb(
    rgba: &[u8],
    src_w: usize,
    rx: usize,
    ry: usize,
    rw: usize,
    rh: usize,
    dst: &mut Vec<u8>,
) {
    dst.resize(rw * rh * 3, 0);
    for row in 0..rh {
        let src_off = ((ry + row) * src_w + rx) * 4;
        let dst_off = row * rw * 3;
        let s = &rgba[src_off..src_off + rw * 4];
        let d = &mut dst[dst_off..dst_off + rw * 3];
        for (px, out) in s.chunks_exact(4).zip(d.chunks_exact_mut(3)) {
            out[0] = px[0];
            out[1] = px[1];
            out[2] = px[2];
        }
    }
}

impl ScreenCapturer for MacosCapturer {
    fn monitors(&self) -> Result<Vec<MonitorDescriptor>, CaptureError> {
        let raw = Monitor::all().map_err(|e| CaptureError::Failed(e.to_string()))?;
        let mut list: Vec<MonitorDescriptor> = Vec::with_capacity(raw.len());
        for (idx, m) in raw.into_iter().enumerate() {
            let x = m.x().unwrap_or(0);
            let y = m.y().unwrap_or(0);
            let w = m.width().unwrap_or(1440).max(1);
            let h = m.height().unwrap_or(900).max(1);
            let is_primary = m.is_primary().unwrap_or(idx == 0);
            let name = m
                .name()
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("Ekran {}", idx + 1));
            list.push(MonitorDescriptor {
                info: MonitorInfo {
                    index: idx,
                    name,
                    width: w,
                    height: h,
                    is_primary,
                },
                rect: MonitorRect {
                    left: x,
                    top: y,
                    width: w as i32,
                    height: h as i32,
                },
            });
        }
        list.sort_by_key(|d| !d.info.is_primary);
        for (i, d) in list.iter_mut().enumerate() {
            d.info.index = i;
        }
        Ok(list)
    }

    fn capture_frame(
        &mut self,
        monitor_index: usize,
        quality: QualityPreset,
    ) -> Result<CapturedFrame, CaptureError> {
        match self.capture_frame_if_changed(monitor_index, quality, None, None)? {
            Some(f) => Ok(f),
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
        self.refresh_monitors_if_needed()?;
        let monitor = self
            .cached_monitors
            .get(monitor_index)
            .or_else(|| self.cached_monitors.first())
            .map(|(m, _)| m.clone())
            .ok_or(CaptureError::InvalidMonitor(monitor_index))?;

        let img = monitor
            .capture_image()
            .map_err(|e| CaptureError::Failed(format!("ScreenCaptureKit hatası (Ekran Kaydı iznini kontrol edin): {e}")))?;

        let src_w = img.width() as usize;
        let src_h = img.height() as usize;
        let raw_rgba = img.into_raw();

        // Cap Retina 2x physical dimensions (e.g. 3024x1964) cleanly at 2560px for crisp Ultra/High or 1920px default.
        let cap_w = opts.max_width.unwrap_or(if opts.sharp_chroma_444 { 2560 } else { 1920 });
        let (enc_w, enc_h) = if src_w > cap_w {
            let scale = cap_w as f32 / src_w as f32;
            let mut nw = ((src_w as f32 * scale).round() as usize).max(16);
            let mut nh = ((src_h as f32 * scale).round() as usize).max(16);
            if nw % 2 == 1 {
                nw = nw.saturating_sub(1).max(16);
            }
            if nh % 2 == 1 {
                nh = nh.saturating_sub(1).max(16);
            }
            (nw, nh)
        } else {
            (src_w, src_h)
        };

        let scaled = rgba_scale_if_needed(&raw_rgba, src_w, src_h, enc_w, enc_h);

        let dirty = if self.prev_w == enc_w && self.prev_h == enc_h {
            find_dirty_rect_rgba(&scaled, &self.prev_rgba, enc_w, enc_h)
        } else {
            Some((0, 0, enc_w, enc_h))
        };

        if dirty.is_none() && last_hash.is_some() {
            return Ok(None);
        }

        let use_dirty = if opts.allow_dirty_rect
            && last_hash.is_some()
            && let Some((dx, dy, drw, drh)) = dirty
            && (drw as u64) * (drh as u64) * 100 < (enc_w as u64) * (enc_h as u64) * 65
        {
            Some((dx, dy, drw, drh))
        } else {
            None
        };

        let (jpeg_w, jpeg_h, dirty_rect) = if let Some((dx, dy, drw, drh)) = use_dirty {
            rgba_rect_to_rgb(&scaled, enc_w, dx, dy, drw, drh, &mut self.rgb_buf);
            (
                drw,
                drh,
                Some(DirtyRect {
                    x: dx as u16,
                    y: dy as u16,
                    width: drw as u16,
                    height: drh as u16,
                }),
            )
        } else {
            rgba_rect_to_rgb(&scaled, enc_w, 0, 0, enc_w, enc_h, &mut self.rgb_buf);
            (enc_w, enc_h, None)
        };

        self.prev_rgba = scaled;
        self.prev_w = enc_w;
        self.prev_h = enc_h;

        let mut jpeg_bytes = Vec::with_capacity(if dirty_rect.is_some() { 24 * 1024 } else { 96 * 1024 });
        let mut encoder = Encoder::new(&mut jpeg_bytes, opts.jpeg_quality);
        encoder.set_sampling_factor(if opts.sharp_chroma_444 {
            SamplingFactor::F_1_1
        } else {
            SamplingFactor::F_2_2
        });
        encoder
            .encode(&self.rgb_buf, jpeg_w as u16, jpeg_h as u16, ColorType::Rgb)
            .map_err(|e| CaptureError::Encode(e.to_string()))?;

        let mut hash = [0u8; 32];
        if dirty.is_some() {
            self.change_seq = self.change_seq.wrapping_add(1);
        }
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
        let Some(frame) = self.capture_frame_with_options(monitor_index, opts, last_hash)? else {
            return Ok(Vec::new());
        };
        if max_chunk_bytes == 0 || frame.jpeg_bytes.len() <= max_chunk_bytes {
            return Ok(vec![frame]);
        }

        let (base_x, base_y, reg_w, reg_h) = match frame.dirty_rect {
            Some(r) => (r.x as usize, r.y as usize, r.width as usize, r.height as usize),
            None => (0usize, 0usize, frame.width as usize, frame.height as usize),
        };
        if reg_w == 0 || reg_h == 0 || self.rgb_buf.len() < reg_w * reg_h * 3 {
            return Ok(vec![frame]);
        }

        let strips = ((frame.jpeg_bytes.len().saturating_mul(13) / 10 + max_chunk_bytes - 1)
            / max_chunk_bytes)
            .clamp(2, 8);
        let raw_strip_h = (reg_h + strips - 1) / strips;
        let strip_h = ((raw_strip_h + 7) & !7).max(8);
        let row_bytes = reg_w * 3;
        let sampling = if opts.sharp_chroma_444 {
            SamplingFactor::F_1_1
        } else {
            SamplingFactor::F_2_2
        };

        let mut tiles = Vec::with_capacity(strips);
        let mut sy = 0usize;
        while sy < reg_h {
            let sh = strip_h.min(reg_h - sy);
            let start = sy * row_bytes;
            let end = (sy + sh) * row_bytes;
            let slice = &self.rgb_buf[start..end];

            let mut jpeg_bytes = Vec::with_capacity(max_chunk_bytes.min(96 * 1024));
            let mut encoder = Encoder::new(&mut jpeg_bytes, opts.jpeg_quality);
            encoder.set_sampling_factor(sampling);
            encoder
                .encode(slice, reg_w as u16, sh as u16, ColorType::Rgb)
                .map_err(|e| CaptureError::Encode(e.to_string()))?;

            if jpeg_bytes.len() > max_chunk_bytes {
                jpeg_bytes.clear();
                let fallback_q = opts.jpeg_quality.saturating_sub(12).max(50);
                let mut encoder = Encoder::new(&mut jpeg_bytes, fallback_q);
                encoder.set_sampling_factor(sampling);
                encoder
                    .encode(slice, reg_w as u16, sh as u16, ColorType::Rgb)
                    .map_err(|e| CaptureError::Encode(e.to_string()))?;
            }

            tiles.push(CapturedFrame {
                width: frame.width,
                height: frame.height,
                jpeg_bytes,
                hash: frame.hash,
                dirty_rect: Some(DirtyRect {
                    x: base_x as u16,
                    y: (base_y + sy) as u16,
                    width: reg_w as u16,
                    height: sh as u16,
                }),
            });
            sy += sh;
        }
        Ok(tiles)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dirty_rect_rgba_detects_single_pixel_change() {
        let w = 64usize;
        let h = 64usize;
        let prev = vec![10u8; w * h * 4];
        assert_eq!(find_dirty_rect_rgba(&prev, &prev, w, h), None);

        let mut cur = prev.clone();
        let idx = (18 * w + 20) * 4;
        cur[idx] = 250;
        let rect = find_dirty_rect_rgba(&cur, &prev, w, h).expect("dirty rect");
        assert_eq!(rect, (16, 16, 8, 8));
    }
}
