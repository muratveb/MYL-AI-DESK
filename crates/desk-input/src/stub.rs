use desk_core::{InputEvent, MonitorRect};

use crate::{InputError, InputInjector};

/// Placeholder injector for macOS (CGEventPost) and Linux (uinput/XTest) — Phase 2.
pub struct StubInjector;

impl InputInjector for StubInjector {
    fn inject(&mut self, _event: &InputEvent, _bounds: MonitorRect) -> Result<(), InputError> {
        Err(InputError::UnsupportedPlatform)
    }

    fn release_all(&mut self) -> Result<(), InputError> {
        Ok(())
    }
}
