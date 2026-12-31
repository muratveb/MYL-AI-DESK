use desk_core::QualityPreset;

use crate::{CaptureError, CapturedFrame, MonitorDescriptor, ScreenCapturer};

/// Placeholder capturer for macOS (ScreenCaptureKit) and Linux (PipeWire/X11) — Phase 2.
pub struct StubCapturer;

impl ScreenCapturer for StubCapturer {
    fn monitors(&self) -> Result<Vec<MonitorDescriptor>, CaptureError> {
        Err(CaptureError::UnsupportedPlatform)
    }

    fn capture_frame(
        &mut self,
        _monitor_index: usize,
        _quality: QualityPreset,
    ) -> Result<CapturedFrame, CaptureError> {
        Err(CaptureError::UnsupportedPlatform)
    }
}
