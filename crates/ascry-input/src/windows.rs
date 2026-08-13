#![allow(unsafe_code, reason = "audited Win32 SendInput boundary")]

use std::collections::HashSet;
use std::error::Error;

use ascry_protocol::{InputEvent, PointerButton};
use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MAPVK_VSC_TO_VK_EX,
    MOUSE_EVENT_FLAGS, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN,
    MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE,
    MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL,
    MOUSEINPUT, MapVirtualKeyW, SendInput,
};
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

use crate::InputInjector;

pub struct WindowsInput {
    held_keys: HashSet<u16>,
    held_buttons: HashSet<PointerButton>,
    clipboard: Option<arboard::Clipboard>,
}

impl WindowsInput {
    pub fn open(display: Option<&str>) -> Result<Self, Box<dyn Error>> {
        if display.is_some() {
            return Err("named displays are not implemented by the Windows input backend".into());
        }
        Ok(Self {
            held_keys: HashSet::new(),
            held_buttons: HashSet::new(),
            clipboard: None,
        })
    }

    fn send_key(usage: u16, pressed: bool) -> Result<(), Box<dyn Error>> {
        let (scan_code, extended) =
            hid_to_scan_code(usage).ok_or("unsupported Windows keyboard usage")?;
        let mut flags = KEYEVENTF_SCANCODE;
        if extended {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        if !pressed {
            flags |= KEYEVENTF_KEYUP;
        }
        send(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wScan: scan_code,
                    dwFlags: flags,
                    ..KEYBDINPUT::default()
                },
            },
        })
    }

    fn send_button(button: PointerButton, pressed: bool) -> Result<(), Box<dyn Error>> {
        let flags = match (button, pressed) {
            (PointerButton::Left, true) => MOUSEEVENTF_LEFTDOWN,
            (PointerButton::Left, false) => MOUSEEVENTF_LEFTUP,
            (PointerButton::Middle, true) => MOUSEEVENTF_MIDDLEDOWN,
            (PointerButton::Middle, false) => MOUSEEVENTF_MIDDLEUP,
            (PointerButton::Right, true) => MOUSEEVENTF_RIGHTDOWN,
            (PointerButton::Right, false) => MOUSEEVENTF_RIGHTUP,
        };
        send_mouse(0, 0, 0, flags)
    }
}

impl InputInjector for WindowsInput {
    fn apply(&mut self, event: InputEvent) -> Result<(), Box<dyn Error>> {
        match event {
            InputEvent::PointerMove { x, y } => send_mouse(
                i32::from(x),
                i32::from(y),
                0,
                MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            )?,
            InputEvent::PointerButton { button, pressed } => {
                Self::send_button(button, pressed)?;
                if pressed {
                    self.held_buttons.insert(button);
                } else {
                    self.held_buttons.remove(&button);
                }
            }
            InputEvent::Scroll {
                horizontal,
                vertical,
            } => {
                if vertical != 0 {
                    send_mouse(0, 0, wheel_data(vertical), MOUSEEVENTF_WHEEL)?;
                }
                if horizontal != 0 {
                    send_mouse(0, 0, wheel_data(horizontal), MOUSEEVENTF_HWHEEL)?;
                }
            }
            InputEvent::Key { usage, pressed } => {
                Self::send_key(usage, pressed)?;
                if pressed {
                    self.held_keys.insert(usage);
                } else {
                    self.held_keys.remove(&usage);
                }
            }
            InputEvent::ReleaseAll => self.release_all()?,
        }
        Ok(())
    }

    fn release_all(&mut self) -> Result<(), Box<dyn Error>> {
        let keys: Vec<_> = self.held_keys.drain().collect();
        for usage in keys {
            Self::send_key(usage, false)?;
        }
        let buttons: Vec<_> = self.held_buttons.drain().collect();
        for button in buttons {
            Self::send_button(button, false)?;
        }
        Ok(())
    }

    fn pointer_position(&self) -> Result<Option<(i32, i32)>, Box<dyn Error>> {
        let mut point = POINT::default();
        unsafe { GetCursorPos(&raw mut point)? };
        Ok(Some((point.x, point.y)))
    }

    fn key_pressed(&self, usage: u16) -> Result<Option<bool>, Box<dyn Error>> {
        let Some((scan_code, extended)) = hid_to_scan_code(usage) else {
            return Ok(None);
        };
        let scan_code = if extended {
            u32::from(scan_code) | 0xe000
        } else {
            u32::from(scan_code)
        };
        let virtual_key = unsafe { MapVirtualKeyW(scan_code, MAPVK_VSC_TO_VK_EX) };
        if virtual_key == 0 {
            return Ok(None);
        }
        let state = unsafe { GetAsyncKeyState(i32::try_from(virtual_key)?) };
        Ok(Some(state < 0))
    }

    fn paste_text(&mut self, text: &str) -> Result<(), Box<dyn Error>> {
        self.release_all()?;
        let clipboard = self.clipboard.get_or_insert(arboard::Clipboard::new()?);
        clipboard.set_text(text)?;
        Self::send_key(0xe0, true)?;
        let paste = Self::send_key(0x19, true)
            .and_then(|()| Self::send_key(0x19, false))
            .and_then(|()| Self::send_key(0xe0, false));
        if paste.is_err() {
            let _ = Self::send_key(0x19, false);
            let _ = Self::send_key(0xe0, false);
        }
        paste
    }
}

impl Drop for WindowsInput {
    fn drop(&mut self) {
        let _ = self.release_all();
    }
}

fn send_mouse(dx: i32, dy: i32, data: u32, flags: MOUSE_EVENT_FLAGS) -> Result<(), Box<dyn Error>> {
    send(INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data,
                dwFlags: flags,
                ..MOUSEINPUT::default()
            },
        },
    })
}

fn wheel_data(steps: i16) -> u32 {
    u32::from_ne_bytes(i32::from(steps).saturating_mul(120).to_ne_bytes())
}

fn send(input: INPUT) -> Result<(), Box<dyn Error>> {
    let structure_size = i32::try_from(std::mem::size_of::<INPUT>())?;
    let sent = unsafe { SendInput(&[input], structure_size) };
    if sent == 1 {
        Ok(())
    } else {
        let error = windows::core::Error::from_thread();
        Err(format!("SendInput inserted {sent} of 1 requested events: {error}").into())
    }
}

fn hid_to_scan_code(usage: u16) -> Option<(u16, bool)> {
    const LETTERS: [u16; 26] = [
        0x1e, 0x30, 0x2e, 0x20, 0x12, 0x21, 0x22, 0x23, 0x17, 0x24, 0x25, 0x26, 0x32, 0x31, 0x18,
        0x19, 0x10, 0x13, 0x1f, 0x14, 0x16, 0x2f, 0x11, 0x2d, 0x15, 0x2c,
    ];
    if (0x04..=0x1d).contains(&usage) {
        return Some((LETTERS[usize::from(usage - 0x04)], false));
    }
    Some(match usage {
        0x1e..=0x26 => (0x02 + usage - 0x1e, false),
        0x27 => (0x0b, false),
        0x28 => (0x1c, false),
        0x29 => (0x01, false),
        0x2a => (0x0e, false),
        0x2b => (0x0f, false),
        0x2c => (0x39, false),
        0x2d => (0x0c, false),
        0x2e => (0x0d, false),
        0x2f => (0x1a, false),
        0x30 => (0x1b, false),
        0x31 => (0x2b, false),
        0x33 => (0x27, false),
        0x34 => (0x28, false),
        0x35 => (0x29, false),
        0x36 => (0x33, false),
        0x37 => (0x34, false),
        0x38 => (0x35, false),
        0x3a..=0x43 => (0x3b + usage - 0x3a, false),
        0x44 => (0x57, false),
        0x45 => (0x58, false),
        0x49 => (0x52, true),
        0x4a => (0x47, true),
        0x4b => (0x49, true),
        0x4c => (0x53, true),
        0x4d => (0x4f, true),
        0x4e => (0x51, true),
        0x4f => (0x4d, true),
        0x50 => (0x4b, true),
        0x51 => (0x50, true),
        0x52 => (0x48, true),
        0xe0 => (0x1d, false),
        0xe1 => (0x2a, false),
        0xe2 => (0x38, false),
        0xe3 => (0x5b, true),
        0xe4 => (0x1d, true),
        0xe5 => (0x36, false),
        0xe6 => (0x38, true),
        0xe7 => (0x5c, true),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::hid_to_scan_code;

    #[test]
    fn common_hid_usages_map_to_set_one_scan_codes() {
        assert_eq!(hid_to_scan_code(0x04), Some((0x1e, false)));
        assert_eq!(hid_to_scan_code(0x1d), Some((0x2c, false)));
        assert_eq!(hid_to_scan_code(0x28), Some((0x1c, false)));
        assert_eq!(hid_to_scan_code(0x4f), Some((0x4d, true)));
        assert_eq!(hid_to_scan_code(0xffff), None);
    }
}
