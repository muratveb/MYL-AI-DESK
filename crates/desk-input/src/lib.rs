use desk_core::{InputEvent, MonitorRect};
use thiserror::Error;

#[cfg(windows)]
mod windows_impl;
#[cfg(windows)]
pub use windows_impl::WindowsInjector;
#[cfg(target_os = "macos")]
mod macos_impl;
#[cfg(not(any(windows, target_os = "macos")))]
mod stub;

#[derive(Debug, Error)]
pub enum InputError {
    #[error("Girdi gönderilemedi: {0}")]
    Failed(String),
    #[error("Bu platformda girdi kontrolü henüz etkin değil (Faz 2).")]
    UnsupportedPlatform,
}

/// Platform-agnostic input injector trait.
/// Windows uses SendInput + hardware scancodes; macOS uses CoreGraphics CGEventPost.
pub trait InputInjector: Send {
    fn inject(&mut self, event: &InputEvent, bounds: MonitorRect) -> Result<(), InputError>;
    fn release_all(&mut self) -> Result<(), InputError>;
}

pub fn create_injector() -> Box<dyn InputInjector> {
    #[cfg(windows)]
    {
        Box::new(windows_impl::WindowsInjector::new())
    }
    #[cfg(target_os = "macos")]
    {
        Box::new(macos_impl::MacosInjector::new())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        Box::new(stub::StubInjector)
    }
}
