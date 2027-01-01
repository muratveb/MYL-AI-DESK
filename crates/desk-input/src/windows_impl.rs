use std::collections::HashSet;

use desk_core::{InputEvent, MonitorRect, MouseBtn};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK,
    MOUSEEVENTF_WHEEL, MOUSEINPUT, SendInput,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

use crate::{InputError, InputInjector};

pub struct WindowsInjector {
    pressed_keys: HashSet<String>,
    local_only: bool,
    desktop_name: String,
    desktop_handle: isize,
    pipe_client: desk_core::secure_desktop::SecurePipeClient,
}

impl WindowsInjector {
    pub fn new() -> Self {
        Self::new_with_mode(false)
    }

    /// Creates an injector used strictly inside `--desktop-helper` (never recurses onto the Named Pipe).
    pub fn new_local_only() -> Self {
        Self::new_with_mode(true)
    }

    fn new_with_mode(local_only: bool) -> Self {
        Self {
            pressed_keys: HashSet::new(),
            local_only,
            desktop_name: String::new(),
            desktop_handle: 0,
            pipe_client: desk_core::secure_desktop::SecurePipeClient::new(),
        }
    }

    fn send_inputs(&self, inputs: &[INPUT]) -> Result<(), InputError> {
        if inputs.is_empty() {
            return Ok(());
        }
        let sent = unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) };
        if sent == 0 {
            return Err(InputError::Failed("SendInput 0 olay gönderdi".into()));
        }
        Ok(())
    }

    fn send_key(&self, code: &str, down: bool) -> Result<(), InputError> {
        let Some((scancode, extended)) = w3c_code_to_scancode(code) else {
            return Ok(());
        };
        let mut flags = KEYEVENTF_SCANCODE;
        if extended {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        if !down {
            flags |= KEYEVENTF_KEYUP;
        }
        let input = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wScan: scancode,
                    dwFlags: flags,
                    ..Default::default()
                },
            },
        };
        self.send_inputs(&[input])
    }
}

impl Drop for WindowsInjector {
    fn drop(&mut self) {
        desk_core::secure_desktop::close_desktop_handle(&mut self.desktop_handle);
    }
}

impl Default for WindowsInjector {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowsInjector {
    fn inject_local(&mut self, event: &InputEvent, bounds: MonitorRect) -> Result<(), InputError> {
        match event {
            InputEvent::MouseMove { x, y } => {
                let (vx, vy, vw, vh) = unsafe {
                    (
                        GetSystemMetrics(SM_XVIRTUALSCREEN),
                        GetSystemMetrics(SM_YVIRTUALSCREEN),
                        GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1),
                        GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1),
                    )
                };
                let (ax, ay) = map_normalized_to_virtual_abs(*x, *y, bounds, vx, vy, vw, vh);
                let input = INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 {
                        mi: MOUSEINPUT {
                            dx: ax,
                            dy: ay,
                            dwFlags: MOUSEEVENTF_MOVE
                                | MOUSEEVENTF_ABSOLUTE
                                | MOUSEEVENTF_VIRTUALDESK,
                            ..Default::default()
                        },
                    },
                };
                self.send_inputs(&[input])
            }
            InputEvent::MouseButton { button, down } => {
                let flag = match (button, down) {
                    (MouseBtn::Left, true) => MOUSEEVENTF_LEFTDOWN,
                    (MouseBtn::Left, false) => MOUSEEVENTF_LEFTUP,
                    (MouseBtn::Right, true) => MOUSEEVENTF_RIGHTDOWN,
                    (MouseBtn::Right, false) => MOUSEEVENTF_RIGHTUP,
                    (MouseBtn::Middle, true) => MOUSEEVENTF_MIDDLEDOWN,
                    (MouseBtn::Middle, false) => MOUSEEVENTF_MIDDLEUP,
                };
                let input = INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 {
                        mi: MOUSEINPUT {
                            dwFlags: flag,
                            ..Default::default()
                        },
                    },
                };
                self.send_inputs(&[input])
            }
            InputEvent::MouseWheel { dx, dy } => {
                let mut inputs = Vec::with_capacity(2);
                if *dy != 0 {
                    inputs.push(INPUT {
                        r#type: INPUT_MOUSE,
                        Anonymous: INPUT_0 {
                            mi: MOUSEINPUT {
                                mouseData: (*dy) as u32,
                                dwFlags: MOUSEEVENTF_WHEEL,
                                ..Default::default()
                            },
                        },
                    });
                }
                if *dx != 0 {
                    inputs.push(INPUT {
                        r#type: INPUT_MOUSE,
                        Anonymous: INPUT_0 {
                            mi: MOUSEINPUT {
                                mouseData: (*dx) as u32,
                                dwFlags: MOUSEEVENTF_HWHEEL,
                                ..Default::default()
                            },
                        },
                    });
                }
                self.send_inputs(&inputs)
            }
            InputEvent::Key { code, down } => {
                if *down {
                    self.pressed_keys.insert(code.clone());
                } else {
                    self.pressed_keys.remove(code);
                }
                self.send_key(code, *down)
            }
            InputEvent::ReleaseAllKeys => self.release_all(),
            InputEvent::SendSas => {
                desk_core::secure_desktop::send_sas_local().map_err(InputError::Failed)
            }
        }
    }
}

impl InputInjector for WindowsInjector {
    fn inject(&mut self, event: &InputEvent, bounds: MonitorRect) -> Result<(), InputError> {
        use desk_core::secure_desktop::{
            DesktopAccess, query_input_desktop_access, send_sas_local, sync_thread_to_input_desktop,
        };

        if matches!(event, InputEvent::SendSas) {
            if self.local_only {
                return send_sas_local().map_err(InputError::Failed);
            }
            return self.pipe_client.request_send_sas().map_err(|e| {
                InputError::Failed(format!(
                    "Ctrl+Alt+Del için karşı bilgisayarda MYL AI DESK kurulu ve MYLAIDeskService çalışıyor olmalıdır ({e})."
                ))
            });
        }

        if self.local_only {
            let _ = sync_thread_to_input_desktop(&mut self.desktop_name, &mut self.desktop_handle);
            return self.inject_local(event, bounds);
        }

        match query_input_desktop_access() {
            DesktopAccess::SecureAccessDenied => {
                self.pipe_client
                    .request_input(event, bounds)
                    .map_err(InputError::Failed)
            }
            DesktopAccess::SecureAccessible(_) => {
                let _ =
                    sync_thread_to_input_desktop(&mut self.desktop_name, &mut self.desktop_handle);
                let res = self.inject_local(event, bounds);
                if res.is_err() {
                    self.pipe_client
                        .request_input(event, bounds)
                        .map_err(InputError::Failed)
                } else {
                    res
                }
            }
            DesktopAccess::Default => {
                if self.pipe_client.is_connected() {
                    self.pipe_client.disconnect();
                }
                let res = self.inject_local(event, bounds);
                if res.is_err() {
                    // Fallback for UIPI-blocked elevated windows on Default desktop.
                    self.pipe_client
                        .request_input(event, bounds)
                        .or(res.map_err(|e| e.to_string()))
                        .map_err(InputError::Failed)
                } else {
                    res
                }
            }
        }
    }

    fn release_all(&mut self) -> Result<(), InputError> {
        let keys: Vec<String> = self.pressed_keys.drain().collect();
        for code in keys {
            let _ = self.send_key(&code, false);
        }
        Ok(())
    }
}

/// Maps normalized coordinates `(0.0..=1.0)` within `bounds` to Win32 `0..=65535` virtual desktop space.
pub fn map_normalized_to_virtual_abs(
    nx: f32,
    ny: f32,
    bounds: MonitorRect,
    vx: i32,
    vy: i32,
    vw: i32,
    vh: i32,
) -> (i32, i32) {
    let px = bounds.left as f32 + nx.clamp(0.0, 1.0) * (bounds.width - 1).max(1) as f32;
    let py = bounds.top as f32 + ny.clamp(0.0, 1.0) * (bounds.height - 1).max(1) as f32;
    let ax = (((px - vx as f32) * 65535.0) / (vw - 1).max(1) as f32).round() as i32;
    let ay = (((py - vy as f32) * 65535.0) / (vh - 1).max(1) as f32).round() as i32;
    (ax.clamp(0, 65535), ay.clamp(0, 65535))
}

/// Maps W3C `KeyboardEvent.code` to IBM PC/AT Set-1 hardware scancode `(scancode, is_extended)`.
/// Using scancodes guarantees Turkish Q/F and English layouts map physical keys accurately.
pub fn w3c_code_to_scancode(code: &str) -> Option<(u16, bool)> {
    let res = match code {
        "Escape" => (0x01, false),
        "Digit1" => (0x02, false),
        "Digit2" => (0x03, false),
        "Digit3" => (0x04, false),
        "Digit4" => (0x05, false),
        "Digit5" => (0x06, false),
        "Digit6" => (0x07, false),
        "Digit7" => (0x08, false),
        "Digit8" => (0x09, false),
        "Digit9" => (0x0A, false),
        "Digit0" => (0x0B, false),
        "Minus" => (0x0C, false),
        "Equal" => (0x0D, false),
        "Backspace" => (0x0E, false),
        "Tab" => (0x0F, false),
        "KeyQ" => (0x10, false),
        "KeyW" => (0x11, false),
        "KeyE" => (0x12, false),
        "KeyR" => (0x13, false),
        "KeyT" => (0x14, false),
        "KeyY" => (0x15, false),
        "KeyU" => (0x16, false),
        "KeyI" => (0x17, false),
        "KeyO" => (0x18, false),
        "KeyP" => (0x19, false),
        "BracketLeft" => (0x1A, false),
        "BracketRight" => (0x1B, false),
        "Enter" => (0x1C, false),
        "ControlLeft" => (0x1D, false),
        "KeyA" => (0x1E, false),
        "KeyS" => (0x1F, false),
        "KeyD" => (0x20, false),
        "KeyF" => (0x21, false),
        "KeyG" => (0x22, false),
        "KeyH" => (0x23, false),
        "KeyJ" => (0x24, false),
        "KeyK" => (0x25, false),
        "KeyL" => (0x26, false),
        "Semicolon" => (0x27, false),
        "Quote" => (0x28, false),
        "Backquote" => (0x29, false),
        "ShiftLeft" => (0x2A, false),
        "Backslash" => (0x2B, false),
        "KeyZ" => (0x2C, false),
        "KeyX" => (0x2D, false),
        "KeyC" => (0x2E, false),
        "KeyV" => (0x2F, false),
        "KeyB" => (0x30, false),
        "KeyN" => (0x31, false),
        "KeyM" => (0x32, false),
        "Comma" => (0x33, false),
        "Period" => (0x34, false),
        "Slash" => (0x35, false),
        "ShiftRight" => (0x36, false),
        "NumpadMultiply" => (0x37, false),
        "AltLeft" => (0x38, false),
        "Space" => (0x39, false),
        "CapsLock" => (0x3A, false),
        "F1" => (0x3B, false),
        "F2" => (0x3C, false),
        "F3" => (0x3D, false),
        "F4" => (0x3E, false),
        "F5" => (0x3F, false),
        "F6" => (0x40, false),
        "F7" => (0x41, false),
        "F8" => (0x42, false),
        "F9" => (0x43, false),
        "F10" => (0x44, false),
        "NumLock" => (0x45, false),
        "ScrollLock" => (0x46, false),
        "Numpad7" => (0x47, false),
        "Numpad8" => (0x48, false),
        "Numpad9" => (0x49, false),
        "NumpadSubtract" => (0x4A, false),
        "Numpad4" => (0x4B, false),
        "Numpad5" => (0x4C, false),
        "Numpad6" => (0x4D, false),
        "NumpadAdd" => (0x4E, false),
        "Numpad1" => (0x4F, false),
        "Numpad2" => (0x50, false),
        "Numpad3" => (0x51, false),
        "Numpad0" => (0x52, false),
        "NumpadDecimal" => (0x53, false),
        "IntlBackslash" => (0x56, false),
        "F11" => (0x57, false),
        "F12" => (0x58, false),
        // Extended keys
        "NumpadEnter" => (0x1C, true),
        "ControlRight" => (0x1D, true),
        "NumpadDivide" => (0x35, true),
        "PrintScreen" => (0x37, true),
        "AltRight" => (0x38, true),
        "Home" => (0x47, true),
        "ArrowUp" => (0x48, true),
        "PageUp" => (0x49, true),
        "ArrowLeft" => (0x4B, true),
        "ArrowRight" => (0x4D, true),
        "End" => (0x4F, true),
        "ArrowDown" => (0x50, true),
        "PageDown" => (0x51, true),
        "Insert" => (0x52, true),
        "Delete" => (0x53, true),
        "MetaLeft" => (0x5B, true),
        "MetaRight" => (0x5C, true),
        "ContextMenu" => (0x5D, true),
        _ => return None,
    };
    Some(res)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scancode_mapping_checks() {
        assert_eq!(w3c_code_to_scancode("KeyA"), Some((0x1E, false)));
        assert_eq!(w3c_code_to_scancode("Enter"), Some((0x1C, false)));
        assert_eq!(w3c_code_to_scancode("ArrowUp"), Some((0x48, true)));
        assert_eq!(w3c_code_to_scancode("Delete"), Some((0x53, true)));
        assert_eq!(w3c_code_to_scancode("UnknownKey"), None);
    }

    #[test]
    fn virtual_desktop_coord_mapping() {
        let single = MonitorRect {
            left: 0,
            top: 0,
            width: 1920,
            height: 1080,
        };
        assert_eq!(
            map_normalized_to_virtual_abs(0.0, 0.0, single, 0, 0, 1920, 1080),
            (0, 0)
        );
        assert_eq!(
            map_normalized_to_virtual_abs(1.0, 1.0, single, 0, 0, 1920, 1080),
            (65535, 65535)
        );
        // Secondary monitor on right half of 3840x1080 virtual desktop
        let right = MonitorRect {
            left: 1920,
            top: 0,
            width: 1920,
            height: 1080,
        };
        let (x, y) = map_normalized_to_virtual_abs(0.0, 0.5, right, 0, 0, 3840, 1080);
        assert!((32700..=32850).contains(&x));
        assert!((32700..=32850).contains(&y));
    }
}
