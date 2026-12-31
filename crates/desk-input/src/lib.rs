use desk_core::{InputEvent, MonitorRect};
use thiserror::Error;

#[cfg(windows)]
mod windows_impl;
#[cfg(not(windows))]
mod stub;

#[derive(Debug, Error)]
pub enum InputError {
    #[error("Girdi gönderilemedi: {0}")]
    Failed(String),
    #[error("Bu platformda girdi kontrolü henüz etkin değil (Faz 2).")]
    UnsupportedPlatform,
}

/// Platform-agnostic input injector trait.
/// Windows uses SendInput + hardware scancodes (Phase 1);
/// macOS CGEventPost and Linux uinput/XTest plug in cleanly for Phase 2.
pub trait InputInjector: Send {
    fn inject(&mut self, event: &InputEvent, bounds: MonitorRect) -> Result<(), InputError>;
    fn release_all(&mut self) -> Result<(), InputError>;
}

pub fn create_injector() -> Box<dyn InputInjector> {
    #[cfg(windows)]
    {
        Box::new(windows_impl::WindowsInjector::new())
    }
    #[cfg(not(windows))]
    {
        Box::new(stub::StubInjector)
    }
}
