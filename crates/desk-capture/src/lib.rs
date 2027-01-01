use desk_core::{MonitorInfo, MonitorRect, QualityPreset};
use thiserror::Error;

#[cfg(windows)]
mod windows_impl;
#[cfg(windows)]
pub use windows_impl::WindowsCapturer;
#[cfg(target_os = "macos")]
mod macos_impl;
#[cfg(not(any(windows, target_os = "macos")))]
mod stub;

#[derive(Debug, Error)]
pub enum CaptureError {
    #[error("Ekran yakalanamadı: {0}")]
    Failed(String),
    #[error("Belirtilen monitör bulunamadı: {0}")]
    InvalidMonitor(usize),
    #[error("JPEG sıkıştırma hatası: {0}")]
    Encode(String),
    #[error("Bu platformda ekran yakalama henüz etkin değil (Faz 2).")]
    UnsupportedPlatform,
}

#[derive(Debug, Clone)]
pub struct MonitorDescriptor {
    pub info: MonitorInfo,
    pub rect: MonitorRect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirtyRect {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}

#[derive(Debug, Clone)]
pub struct CapturedFrame {
    pub width: u16,
    pub height: u16,
    pub jpeg_bytes: Vec<u8>,
    pub hash: [u8; 32],
    /// `None` = full frame of `width × height`. `Some(r)` = `jpeg_bytes` encodes only sub-rect `r`.
    pub dirty_rect: Option<DirtyRect>,
}

#[derive(Debug, Clone, Copy)]
pub struct CaptureOptions {
    pub jpeg_quality: u8,
    pub max_width: Option<usize>,
    pub sharp_chroma_444: bool,
    pub allow_dirty_rect: bool,
}

/// Platform-agnostic screen capturer trait.
/// Windows uses GDI BitBlt (Phase 1); macOS ScreenCaptureKit & Linux PipeWire/X11 plug in cleanly.
pub trait ScreenCapturer: Send {
    fn monitors(&self) -> Result<Vec<MonitorDescriptor>, CaptureError>;
    fn capture_frame(
        &mut self,
        monitor_index: usize,
        quality: QualityPreset,
    ) -> Result<CapturedFrame, CaptureError>;

    /// Captures and encodes a frame only if its sampled pixel hash differs from `last_hash`.
    /// When `max_width_override` is provided, scales output proportionally down to that width.
    fn capture_frame_if_changed(
        &mut self,
        monitor_index: usize,
        quality: QualityPreset,
        last_hash: Option<[u8; 32]>,
        max_width_override: Option<usize>,
    ) -> Result<Option<CapturedFrame>, CaptureError> {
        let _ = max_width_override;
        let frame = self.capture_frame(monitor_index, quality)?;
        if last_hash == Some(frame.hash) {
            return Ok(None);
        }
        Ok(Some(frame))
    }

    /// Captures and encodes a frame using explicit quality, max width, and 4:4:4 chroma options.
    fn capture_frame_with_options(
        &mut self,
        monitor_index: usize,
        opts: CaptureOptions,
        last_hash: Option<[u8; 32]>,
    ) -> Result<Option<CapturedFrame>, CaptureError> {
        let _ = opts;
        self.capture_frame_if_changed(monitor_index, QualityPreset::Balanced, last_hash, opts.max_width)
    }

    /// Captures and encodes a frame, automatically splitting oversized frames horizontally
    /// into dirty-rect tiles so each chunk fits cleanly under `max_chunk_bytes`.
    fn capture_tiles_with_options(
        &mut self,
        monitor_index: usize,
        opts: CaptureOptions,
        last_hash: Option<[u8; 32]>,
        max_chunk_bytes: usize,
    ) -> Result<Vec<CapturedFrame>, CaptureError> {
        let _ = max_chunk_bytes;
        Ok(self
            .capture_frame_with_options(monitor_index, opts, last_hash)?
            .into_iter()
            .collect())
    }

    /// Returns the current host cursor shape as a CSS `cursor` keyword, if supported.
    fn cursor_css_shape(&self) -> Option<&'static str> {
        None
    }

    /// Temporarily adapts the selected monitor's resolution close to `(width, height)`.
    fn adapt_resolution(
        &mut self,
        _monitor_index: usize,
        _width: u32,
        _height: u32,
    ) -> Result<(), CaptureError> {
        Ok(())
    }

    /// Restores any previously adapted monitor resolution back to its original setting.
    fn restore_resolution(&mut self) {}
}

pub fn create_capturer() -> Box<dyn ScreenCapturer> {
    #[cfg(windows)]
    {
        Box::new(windows_impl::WindowsCapturer::new())
    }
    #[cfg(target_os = "macos")]
    {
        Box::new(macos_impl::MacosCapturer::new())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        Box::new(stub::StubCapturer)
    }
}
