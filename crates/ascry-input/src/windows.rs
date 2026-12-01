#![allow(unsafe_code, reason = "audited Win32 SendInput and desktop-switching boundary")]

use std::collections::HashSet;
use std::error::Error;
use std::ffi::c_void;
use std::time::{Duration, Instant};

use ascry_protocol::{InputEvent, PointerButton};
use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_SUCCESS, FreeLibrary, GetLastError, HANDLE, POINT,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, DESKTOP_ACCESS_FLAGS, DESKTOP_CONTROL_FLAGS, GetUserObjectInformationW, HDESK,
    OpenInputDesktop, SetThreadDesktop, UOI_NAME,
};
use windows::Win32::System::SystemServices::MAXIMUM_ALLOWED;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MAPVK_VSC_TO_VK_EX,
    MOUSE_EVENT_FLAGS, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN,
    MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE,
    MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL,
    MOUSEINPUT, MapVirtualKeyW, SendInput,
};
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
use windows::core::{s, w};

use crate::InputInjector;

const DESKTOP_SYNC_INTERVAL: Duration = Duration::from_millis(75);
const HID_DELETE_FORWARD: u16 = 0x4c;
const HID_LEFT_CTRL: u16 = 0xe0;
const HID_LEFT_ALT: u16 = 0xe2;
const HID_RIGHT_CTRL: u16 = 0xe4;
const HID_RIGHT_ALT: u16 = 0xe6;

struct DesktopTracker {
    owned_desktop: Option<HDESK>,
    current_name: Option<String>,
    last_checked: Option<Instant>,
}

impl DesktopTracker {
    const fn new() -> Self {
        Self {
            owned_desktop: None,
            current_name: None,
            last_checked: None,
        }
    }

    fn sync_if_due(&mut self, force: bool) -> Result<bool, Box<dyn Error>> {
        if !force
            && self
                .last_checked
                .is_some_and(|checked| checked.elapsed() < DESKTOP_SYNC_INTERVAL)
        {
            return Ok(false);
        }
        self.last_checked = Some(Instant::now());
        unsafe {
            let input_desktop = OpenInputDesktop(
                DESKTOP_CONTROL_FLAGS(0),
                false,
                DESKTOP_ACCESS_FLAGS(MAXIMUM_ALLOWED),
            )?;
            let name = match read_desktop_name(input_desktop) {
                Ok(name) => name,
                Err(error) => {
                    let _ = CloseDesktop(input_desktop);
                    return Err(error);
                }
            };
            if self.current_name.as_deref() == Some(name.as_str()) {
                let _ = CloseDesktop(input_desktop);
                return Ok(false);
            }
            if let Err(error) = SetThreadDesktop(input_desktop) {
                let _ = CloseDesktop(input_desktop);
                return Err(error.into());
            }
            let switched = self.current_name.is_some();
            if let Some(previous) = self.owned_desktop.replace(input_desktop) {
                let _ = CloseDesktop(previous);
            }
            self.current_name = Some(name);
            Ok(switched)
        }
    }
}

impl Drop for DesktopTracker {
    fn drop(&mut self) {
        if let Some(desktop) = self.owned_desktop.take() {
            unsafe {
                let _ = CloseDesktop(desktop);
            }
        }
    }
}

unsafe fn read_desktop_name(desktop: HDESK) -> Result<String, Box<dyn Error>> {
    let mut buffer = [0_u16; 256];
    let mut needed = 0_u32;
    let byte_len = u32::try_from(std::mem::size_of_val(&buffer))?;
    unsafe {
        GetUserObjectInformationW(
            HANDLE(desktop.0),
            UOI_NAME,
            Some(buffer.as_mut_ptr().cast::<c_void>()),
            byte_len,
            Some(&raw mut needed),
        )?;
    }
    let units = usize::try_from(needed)? / std::mem::size_of::<u16>();
    let end = buffer[..units.min(buffer.len())]
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or_else(|| units.min(buffer.len()));
    Ok(String::from_utf16_lossy(&buffer[..end]))
}

pub struct WindowsInput {
    desktop: DesktopTracker,
    held_keys: HashSet<u16>,
    held_buttons: HashSet<PointerButton>,
    clipboard: Option<arboard::Clipboard>,
}

impl WindowsInput {
    pub fn open(display: Option<&str>) -> Result<Self, Box<dyn Error>> {
        if display.is_some() {
            return Err("named displays are not implemented by the Windows input backend".into());
        }
        let mut desktop = DesktopTracker::new();
        let _ = desktop.sync_if_due(true);
        Ok(Self {
            desktop,
            held_keys: HashSet::new(),
            held_buttons: HashSet::new(),
            clipboard: None,
        })
    }

    fn send_input(&mut self, input: INPUT) -> Result<(), Box<dyn Error>> {
        let _ = self.desktop.sync_if_due(false);
        if send_raw(input)? {
            return Ok(());
        }
        // Retry once after forcibly re-checking the active input desktop so a
        // Default <-> Winlogon switch between polls does not drop the event.
        if self.desktop.sync_if_due(true).is_ok() && send_raw(input)? {
            return Ok(());
        }
        let last_error = unsafe { GetLastError() };
        // Windows UIPI and transient desktop switches report ERROR_ACCESS_DENIED
        // (or ERROR_SUCCESS with 0 inserted events). Do not tear down the whole
        // session over a single blocked event.
        if last_error == ERROR_ACCESS_DENIED || last_error == ERROR_SUCCESS {
            return Ok(());
        }
        let error = windows::core::Error::from(last_error);
        Err(format!("SendInput inserted 0 of 1 requested events: {error}").into())
    }

    fn send_key(&mut self, usage: u16, pressed: bool) -> Result<(), Box<dyn Error>> {
        let (scan_code, extended) =
            hid_to_scan_code(usage).ok_or("unsupported Windows keyboard usage")?;
        let mut flags = KEYEVENTF_SCANCODE;
        if extended {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        if !pressed {
            flags |= KEYEVENTF_KEYUP;
        }
        self.send_input(INPUT {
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

    fn send_button(&mut self, button: PointerButton, pressed: bool) -> Result<(), Box<dyn Error>> {
        let flags = match (button, pressed) {
            (PointerButton::Left, true) => MOUSEEVENTF_LEFTDOWN,
            (PointerButton::Left, false) => MOUSEEVENTF_LEFTUP,
            (PointerButton::Middle, true) => MOUSEEVENTF_MIDDLEDOWN,
            (PointerButton::Middle, false) => MOUSEEVENTF_MIDDLEUP,
            (PointerButton::Right, true) => MOUSEEVENTF_RIGHTDOWN,
            (PointerButton::Right, false) => MOUSEEVENTF_RIGHTUP,
        };
        self.send_mouse(0, 0, 0, flags)
    }

    fn send_mouse(
        &mut self,
        dx: i32,
        dy: i32,
        data: u32,
        flags: MOUSE_EVENT_FLAGS,
    ) -> Result<(), Box<dyn Error>> {
        self.send_input(INPUT {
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
}

impl InputInjector for WindowsInput {
    fn apply(&mut self, event: InputEvent) -> Result<(), Box<dyn Error>> {
        match event {
            InputEvent::PointerMove { x, y } => self.send_mouse(
                i32::from(x),
                i32::from(y),
                0,
                MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            )?,
            InputEvent::PointerButton { button, pressed } => {
                self.send_button(button, pressed)?;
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
                    self.send_mouse(0, 0, wheel_data(vertical), MOUSEEVENTF_WHEEL)?;
                }
                if horizontal != 0 {
                    self.send_mouse(0, 0, wheel_data(horizontal), MOUSEEVENTF_HWHEEL)?;
                }
            }
            InputEvent::Key { usage, pressed } => {
                if pressed && is_ctrl_alt_delete(&self.held_keys, usage) {
                    // SendInput cannot synthesize the Secure Attention Sequence; release held
                    // modifiers first and ask Winlogon for SAS via sas.dll.
                    self.release_all()?;
                    send_sas();
                    return Ok(());
                }
                self.send_key(usage, pressed)?;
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
        let _ = self.desktop.sync_if_due(false);
        let keys: Vec<_> = self.held_keys.drain().collect();
        for usage in keys {
            self.send_key(usage, false)?;
        }
        let buttons: Vec<_> = self.held_buttons.drain().collect();
        for button in buttons {
            self.send_button(button, false)?;
        }
        Ok(())
    }

    fn pointer_position(&self) -> Result<Option<(i32, i32)>, Box<dyn Error>> {
        let mut point = POINT::default();
        match unsafe { GetCursorPos(&raw mut point) } {
            Ok(()) => Ok(Some((point.x, point.y))),
            Err(error) if error.code() == ERROR_ACCESS_DENIED.to_hresult() => Ok(None),
            Err(error) => Err(error.into()),
        }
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
        let _ = self.desktop.sync_if_due(true);
        self.release_all()?;
        let clipboard = self.clipboard.get_or_insert(arboard::Clipboard::new()?);
        clipboard.set_text(text)?;
        self.send_key(HID_LEFT_CTRL, true)?;
        let paste = self
            .send_key(0x19, true)
            .and_then(|()| self.send_key(0x19, false))
            .and_then(|()| self.send_key(HID_LEFT_CTRL, false));
        if paste.is_err() {
            let _ = self.send_key(0x19, false);
            let _ = self.send_key(HID_LEFT_CTRL, false);
        }
        paste
    }
}

impl Drop for WindowsInput {
    fn drop(&mut self) {
        let _ = self.release_all();
    }
}

fn is_ctrl_alt_delete(held_keys: &HashSet<u16>, pressed_usage: u16) -> bool {
    pressed_usage == HID_DELETE_FORWARD
        && (held_keys.contains(&HID_LEFT_CTRL) || held_keys.contains(&HID_RIGHT_CTRL))
        && (held_keys.contains(&HID_LEFT_ALT) || held_keys.contains(&HID_RIGHT_ALT))
}

fn send_sas() {
    unsafe {
        let Ok(module) = LoadLibraryW(w!("sas.dll")) else {
            return;
        };
        if let Some(symbol) = GetProcAddress(module, s!("SendSAS")) {
            let func: unsafe extern "system" fn(i32) = std::mem::transmute(symbol);
            // FALSE (0): invoke as a LocalSystem service / session helper.
            func(0);
        }
        let _ = FreeLibrary(module);
    }
}

fn wheel_data(steps: i16) -> u32 {
    u32::from_ne_bytes(i32::from(steps).saturating_mul(120).to_ne_bytes())
}

fn send_raw(input: INPUT) -> Result<bool, Box<dyn Error>> {
    let structure_size = i32::try_from(std::mem::size_of::<INPUT>())?;
    let sent = unsafe { SendInput(&[input], structure_size) };
    Ok(sent == 1)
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
    use std::collections::HashSet;

    use super::{
        HID_DELETE_FORWARD, HID_LEFT_ALT, HID_LEFT_CTRL, HID_RIGHT_ALT, HID_RIGHT_CTRL,
        hid_to_scan_code, is_ctrl_alt_delete,
    };

    #[test]
    fn common_hid_usages_map_to_set_one_scan_codes() {
        assert_eq!(hid_to_scan_code(0x04), Some((0x1e, false)));
        assert_eq!(hid_to_scan_code(0x1d), Some((0x2c, false)));
        assert_eq!(hid_to_scan_code(0x28), Some((0x1c, false)));
        assert_eq!(hid_to_scan_code(0x4f), Some((0x4d, true)));
        assert_eq!(hid_to_scan_code(0xffff), None);
    }

    #[test]
    fn detects_ctrl_alt_delete_chord() {
        let mut held = HashSet::from([HID_LEFT_CTRL, HID_LEFT_ALT]);
        assert!(is_ctrl_alt_delete(&held, HID_DELETE_FORWARD));
        assert!(!is_ctrl_alt_delete(&held, 0x04));

        held.clear();
        held.insert(HID_RIGHT_CTRL);
        held.insert(HID_RIGHT_ALT);
        assert!(is_ctrl_alt_delete(&held, HID_DELETE_FORWARD));

        held.remove(&HID_RIGHT_ALT);
        assert!(!is_ctrl_alt_delete(&held, HID_DELETE_FORWARD));
    }
}
