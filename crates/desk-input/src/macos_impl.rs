use std::collections::HashSet;
use std::ffi::c_void;
use std::ptr;

use desk_core::{InputEvent, MonitorRect, MouseBtn};

use crate::{InputError, InputInjector};

type CGEventRef = *mut c_void;
type CGEventSourceRef = *mut c_void;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct CGPoint {
    x: f64,
    y: f64,
}

const K_CG_HID_EVENT_TAP: u32 = 0;

const K_CG_EVENT_LEFT_MOUSE_DOWN: u32 = 1;
const K_CG_EVENT_LEFT_MOUSE_UP: u32 = 2;
const K_CG_EVENT_RIGHT_MOUSE_DOWN: u32 = 3;
const K_CG_EVENT_RIGHT_MOUSE_UP: u32 = 4;
const K_CG_EVENT_MOUSE_MOVED: u32 = 5;
const K_CG_EVENT_LEFT_MOUSE_DRAGGED: u32 = 6;
const K_CG_EVENT_RIGHT_MOUSE_DRAGGED: u32 = 7;
const K_CG_EVENT_OTHER_MOUSE_DOWN: u32 = 25;
const K_CG_EVENT_OTHER_MOUSE_UP: u32 = 26;
const K_CG_EVENT_OTHER_MOUSE_DRAGGED: u32 = 27;

const K_CG_MOUSE_BUTTON_LEFT: u32 = 0;
const K_CG_MOUSE_BUTTON_RIGHT: u32 = 1;
const K_CG_MOUSE_BUTTON_CENTER: u32 = 2;

const K_CG_SCROLL_EVENT_UNIT_LINE: u32 = 1;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventCreateMouseEvent(
        source: CGEventSourceRef,
        mouse_type: u32,
        mouse_cursor_position: CGPoint,
        mouse_button: u32,
    ) -> CGEventRef;
    fn CGEventCreateScrollWheelEvent(
        source: CGEventSourceRef,
        units: u32,
        wheel_count: u32,
        wheel1: i32,
        wheel2: i32,
    ) -> CGEventRef;
    fn CGEventCreateKeyboardEvent(
        source: CGEventSourceRef,
        virtual_key: u16,
        key_down: bool,
    ) -> CGEventRef;
    fn CGEventPost(tap: u32, event: CGEventRef);
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: *const c_void);
}

pub struct MacosInjector {
    last_x: f64,
    last_y: f64,
    left_down: bool,
    right_down: bool,
    middle_down: bool,
    pressed_keys: HashSet<u16>,
}

impl MacosInjector {
    pub fn new() -> Self {
        Self {
            last_x: 0.0,
            last_y: 0.0,
            left_down: false,
            right_down: false,
            middle_down: false,
            pressed_keys: HashSet::new(),
        }
    }

    fn post_mouse(&self, ev_type: u32, button: u32, x: f64, y: f64) -> Result<(), InputError> {
        unsafe {
            let ev = CGEventCreateMouseEvent(ptr::null_mut(), ev_type, CGPoint { x, y }, button);
            if ev.is_null() {
                return Err(InputError::Failed("CGEventCreateMouseEvent başarısız".into()));
            }
            CGEventPost(K_CG_HID_EVENT_TAP, ev);
            CFRelease(ev);
        }
        Ok(())
    }

    fn post_key(&self, keycode: u16, down: bool) -> Result<(), InputError> {
        unsafe {
            let ev = CGEventCreateKeyboardEvent(ptr::null_mut(), keycode, down);
            if ev.is_null() {
                return Err(InputError::Failed("CGEventCreateKeyboardEvent başarısız".into()));
            }
            CGEventPost(K_CG_HID_EVENT_TAP, ev);
            CFRelease(ev);
        }
        Ok(())
    }
}

impl Default for MacosInjector {
    fn default() -> Self {
        Self::new()
    }
}

impl InputInjector for MacosInjector {
    fn inject(&mut self, event: &InputEvent, bounds: MonitorRect) -> Result<(), InputError> {
        match event {
            InputEvent::MouseMove { x, y } => {
                let px = bounds.left as f64 + (x.clamp(0.0, 1.0) as f64) * (bounds.width - 1).max(1) as f64;
                let py = bounds.top as f64 + (y.clamp(0.0, 1.0) as f64) * (bounds.height - 1).max(1) as f64;
                self.last_x = px;
                self.last_y = py;
                let (ev_type, btn) = if self.left_down {
                    (K_CG_EVENT_LEFT_MOUSE_DRAGGED, K_CG_MOUSE_BUTTON_LEFT)
                } else if self.right_down {
                    (K_CG_EVENT_RIGHT_MOUSE_DRAGGED, K_CG_MOUSE_BUTTON_RIGHT)
                } else if self.middle_down {
                    (K_CG_EVENT_OTHER_MOUSE_DRAGGED, K_CG_MOUSE_BUTTON_CENTER)
                } else {
                    (K_CG_EVENT_MOUSE_MOVED, K_CG_MOUSE_BUTTON_LEFT)
                };
                self.post_mouse(ev_type, btn, px, py)
            }
            InputEvent::MouseButton { button, down } => {
                let (ev_type, cg_btn) = match (button, down) {
                    (MouseBtn::Left, true) => {
                        self.left_down = true;
                        (K_CG_EVENT_LEFT_MOUSE_DOWN, K_CG_MOUSE_BUTTON_LEFT)
                    }
                    (MouseBtn::Left, false) => {
                        self.left_down = false;
                        (K_CG_EVENT_LEFT_MOUSE_UP, K_CG_MOUSE_BUTTON_LEFT)
                    }
                    (MouseBtn::Right, true) => {
                        self.right_down = true;
                        (K_CG_EVENT_RIGHT_MOUSE_DOWN, K_CG_MOUSE_BUTTON_RIGHT)
                    }
                    (MouseBtn::Right, false) => {
                        self.right_down = false;
                        (K_CG_EVENT_RIGHT_MOUSE_UP, K_CG_MOUSE_BUTTON_RIGHT)
                    }
                    (MouseBtn::Middle, true) => {
                        self.middle_down = true;
                        (K_CG_EVENT_OTHER_MOUSE_DOWN, K_CG_MOUSE_BUTTON_CENTER)
                    }
                    (MouseBtn::Middle, false) => {
                        self.middle_down = false;
                        (K_CG_EVENT_OTHER_MOUSE_UP, K_CG_MOUSE_BUTTON_CENTER)
                    }
                };
                self.post_mouse(ev_type, cg_btn, self.last_x, self.last_y)
            }
            InputEvent::MouseWheel { dx, dy } => {
                let sy = ((*dy as f32) / 40.0).round() as i32;
                let sx = ((*dx as f32) / 40.0).round() as i32;
                if sy == 0 && sx == 0 {
                    return Ok(());
                }
                unsafe {
                    let ev = CGEventCreateScrollWheelEvent(
                        ptr::null_mut(),
                        K_CG_SCROLL_EVENT_UNIT_LINE,
                        2,
                        sy,
                        sx,
                    );
                    if !ev.is_null() {
                        CGEventPost(K_CG_HID_EVENT_TAP, ev);
                        CFRelease(ev);
                    }
                }
                Ok(())
            }
            InputEvent::Key { code, down } => {
                let Some(vk) = w3c_code_to_mac_vk(code) else {
                    return Ok(());
                };
                if *down {
                    self.pressed_keys.insert(vk);
                } else {
                    self.pressed_keys.remove(&vk);
                }
                self.post_key(vk, *down)
            }
            InputEvent::ReleaseAllKeys => self.release_all(),
            InputEvent::SendSas => Ok(()),
        }
    }

    fn release_all(&mut self) -> Result<(), InputError> {
        let keys: Vec<u16> = self.pressed_keys.drain().collect();
        for vk in keys {
            let _ = self.post_key(vk, false);
        }
        if self.left_down {
            self.left_down = false;
            let _ = self.post_mouse(K_CG_EVENT_LEFT_MOUSE_UP, K_CG_MOUSE_BUTTON_LEFT, self.last_x, self.last_y);
        }
        if self.right_down {
            self.right_down = false;
            let _ = self.post_mouse(K_CG_EVENT_RIGHT_MOUSE_UP, K_CG_MOUSE_BUTTON_RIGHT, self.last_x, self.last_y);
        }
        if self.middle_down {
            self.middle_down = false;
            let _ = self.post_mouse(K_CG_EVENT_OTHER_MOUSE_UP, K_CG_MOUSE_BUTTON_CENTER, self.last_x, self.last_y);
        }
        Ok(())
    }
}

/// Maps W3C `KeyboardEvent.code` to macOS virtual keycode (`kVK_*`).
pub fn w3c_code_to_mac_vk(code: &str) -> Option<u16> {
    let vk = match code {
        "KeyA" => 0x00,
        "KeyS" => 0x01,
        "KeyD" => 0x02,
        "KeyF" => 0x03,
        "KeyH" => 0x04,
        "KeyG" => 0x05,
        "KeyZ" => 0x06,
        "KeyX" => 0x07,
        "KeyC" => 0x08,
        "KeyV" => 0x09,
        "KeyB" => 0x0B,
        "KeyQ" => 0x0C,
        "KeyW" => 0x0D,
        "KeyE" => 0x0E,
        "KeyR" => 0x0F,
        "KeyY" => 0x10,
        "KeyT" => 0x11,
        "Digit1" => 0x12,
        "Digit2" => 0x13,
        "Digit3" => 0x14,
        "Digit4" => 0x15,
        "Digit6" => 0x16,
        "Digit5" => 0x17,
        "Equal" => 0x18,
        "Digit9" => 0x19,
        "Digit7" => 0x1A,
        "Minus" => 0x1B,
        "Digit8" => 0x1C,
        "Digit0" => 0x1D,
        "BracketRight" => 0x1E,
        "KeyO" => 0x1F,
        "KeyU" => 0x20,
        "BracketLeft" => 0x21,
        "KeyI" => 0x22,
        "KeyP" => 0x23,
        "Enter" => 0x24,
        "KeyL" => 0x25,
        "KeyJ" => 0x26,
        "Quote" => 0x27,
        "KeyK" => 0x28,
        "Semicolon" => 0x29,
        "Backslash" => 0x2A,
        "Comma" => 0x2B,
        "Slash" => 0x2C,
        "KeyN" => 0x2D,
        "KeyM" => 0x2E,
        "Period" => 0x2F,
        "Tab" => 0x30,
        "Space" => 0x31,
        "Backquote" => 0x32,
        "Backspace" => 0x33,
        "Escape" => 0x35,
        "MetaRight" => 0x36,
        "MetaLeft" => 0x37,
        "ShiftLeft" => 0x38,
        "CapsLock" => 0x39,
        "AltLeft" => 0x3A,
        "ControlLeft" => 0x3B,
        "ShiftRight" => 0x3C,
        "AltRight" => 0x3D,
        "ControlRight" => 0x3E,
        "NumpadDecimal" => 0x41,
        "NumpadMultiply" => 0x43,
        "NumpadAdd" => 0x45,
        "NumLock" => 0x47,
        "NumpadDivide" => 0x4B,
        "NumpadEnter" => 0x4C,
        "NumpadSubtract" => 0x4E,
        "NumpadEqual" => 0x51,
        "Numpad0" => 0x52,
        "Numpad1" => 0x53,
        "Numpad2" => 0x54,
        "Numpad3" => 0x55,
        "Numpad4" => 0x56,
        "Numpad5" => 0x57,
        "Numpad6" => 0x58,
        "Numpad7" => 0x59,
        "Numpad8" => 0x5B,
        "Numpad9" => 0x5C,
        "F5" => 0x60,
        "F6" => 0x61,
        "F7" => 0x62,
        "F3" => 0x63,
        "F8" => 0x64,
        "F9" => 0x65,
        "F11" => 0x67,
        "F10" => 0x6D,
        "F12" => 0x6F,
        "Home" => 0x73,
        "PageUp" => 0x74,
        "Delete" => 0x75,
        "F4" => 0x76,
        "End" => 0x77,
        "F2" => 0x78,
        "PageDown" => 0x79,
        "F1" => 0x7A,
        "ArrowLeft" => 0x7B,
        "ArrowRight" => 0x7C,
        "ArrowDown" => 0x7D,
        "ArrowUp" => 0x7E,
        _ => return None,
    };
    Some(vk)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_vk_mapping_covers_basics() {
        assert_eq!(w3c_code_to_mac_vk("KeyA"), Some(0x00));
        assert_eq!(w3c_code_to_mac_vk("Enter"), Some(0x24));
        assert_eq!(w3c_code_to_mac_vk("Escape"), Some(0x35));
        assert_eq!(w3c_code_to_mac_vk("MetaLeft"), Some(0x37));
        assert_eq!(w3c_code_to_mac_vk("ArrowUp"), Some(0x7E));
        assert_eq!(w3c_code_to_mac_vk("UnknownKey"), None);
    }
}
