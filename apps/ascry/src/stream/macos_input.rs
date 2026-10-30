//! Ordered local `AppKit` events, scoped to the viewer window and its lifetime.
#![allow(unsafe_code, reason = "small owned AppKit event-monitor FFI boundary")]

use super::{MessageSender, send_input};
use ascry_protocol::{InputEvent, PointerButton};
use std::{collections::HashSet, error::Error, ffi::c_void, marker::PhantomData, rc::Rc};

#[repr(C)]
#[derive(Default)]
struct Event {
    kind: u32,
    code: u32,
    pressed: u32,
    flags: u32,
    x: f64,
    y: f64,
}

unsafe extern "C" {
    fn ascry_viewer_wake();
    fn ascry_viewer_wait(timeout_ms: u32, observed_generation: u64);
    fn ascry_viewer_wake_generation() -> u64;
    fn ascry_input_open(window: *mut c_void) -> *mut c_void;
    fn ascry_input_poll(handle: *mut c_void, event: *mut Event) -> i32;
    fn ascry_input_close(handle: *mut c_void);
    fn ascry_viewer_is_minimized(window: *mut c_void) -> i32;
    fn ascry_viewer_prepare(window: *mut c_void);
    fn ascry_viewer_set_minimized(window: *mut c_void, minimized: i32) -> i32;
    fn ascry_viewer_visible(window: *mut c_void) -> i32;
    fn ascry_render_on_demand(window: *mut c_void, redraw: i32) -> i32;
    fn ascry_launch_viewer(bundle: *const std::ffi::c_char, profile: *const std::ffi::c_char);
}

/// The native application owns the event queue; no window pointer crosses threads.
pub(super) fn wake() {
    unsafe { ascry_viewer_wake() };
}
pub(super) fn wake_generation() -> u64 {
    unsafe { ascry_viewer_wake_generation() }
}
pub(super) fn wait_for_events(observed_generation: u64) {
    unsafe { ascry_viewer_wait(200, observed_generation) };
}

pub(super) fn prepare_window(window: &minifb::Window) {
    unsafe { ascry_viewer_prepare(window.get_window_handle()) };
}

pub(super) fn is_minimized(window: &minifb::Window) -> bool {
    unsafe { ascry_viewer_is_minimized(window.get_window_handle()) != 0 }
}

pub(super) fn set_minimized(
    window: &minifb::Window,
    minimized: bool,
) -> Result<bool, Box<dyn Error>> {
    let state =
        unsafe { ascry_viewer_set_minimized(window.get_window_handle(), i32::from(minimized)) };
    if state < 0 {
        return Err("native window state requires the main viewer thread".into());
    }
    Ok(state != 0)
}

/// macOS native visibility is authoritative; focus alone never suspends a view.
pub(super) fn is_visible(window: &minifb::Window) -> bool {
    unsafe { ascry_viewer_visible(window.get_window_handle()) != 0 }
}

/// Configure minifb's native Metal view without taking ownership of the window.
pub(super) fn render_on_demand(
    window: &minifb::Window,
    redraw: bool,
) -> Result<(), Box<dyn Error>> {
    if unsafe { ascry_render_on_demand(window.get_window_handle(), i32::from(redraw)) } == 0 {
        return Err(
            "macOS on-demand rendering requires the viewer's Metal view on its main thread".into(),
        );
    }
    Ok(())
}

pub(super) struct Input {
    window: *mut c_void,
    handle: *mut c_void,
    modifiers: HashSet<u16>,
    pointer: Option<(u16, u16)>,
    paste_down: bool,
    wheel_horizontal: WheelAxis,
    wheel_vertical: WheelAxis,
    // AppKit and the monitor's queue are confined to the desktop thread.
    _main_thread: PhantomData<Rc<()>>,
}

impl Input {
    pub fn new(window: &minifb::Window) -> Result<Self, Box<dyn Error>> {
        let window = window.get_window_handle();
        let handle = unsafe { ascry_input_open(window) };
        if handle.is_null() {
            return Err("could not observe viewer input".into());
        }
        Ok(Self {
            window,
            handle,
            modifiers: HashSet::new(),
            pointer: None,
            paste_down: false,
            wheel_horizontal: WheelAxis::default(),
            wheel_vertical: WheelAxis::default(),
            _main_thread: PhantomData,
        })
    }

    pub fn matches(&self, window: &minifb::Window) -> bool {
        self.window == window.get_window_handle()
    }

    pub fn poll(&mut self, sender: &mut impl MessageSender) -> Result<(), Box<dyn Error>> {
        let mut event = Event::default();
        while unsafe { ascry_input_poll(self.handle, &raw mut event) } != 0 {
            if event.kind == 5 {
                send_input(sender, InputEvent::ReleaseAll)?;
                self.modifiers.clear();
                self.pointer = None;
                self.paste_down = false;
                self.wheel_horizontal = WheelAxis::default();
                self.wheel_vertical = WheelAxis::default();
                continue;
            }
            for transition in modifier_transitions(&self.modifiers, event.flags) {
                if let InputEvent::Key { usage, pressed } = transition {
                    send_input(sender, transition)?;
                    if pressed {
                        self.modifiers.insert(usage);
                    } else {
                        self.modifiers.remove(&usage);
                    }
                }
            }
            match event.kind {
                1 => {
                    let Some(usage) = u16::try_from(event.code)
                        .ok()
                        .and_then(ascry_input::macos_keyboard_usage)
                    else {
                        continue;
                    };
                    let pressed = event.pressed != 0;
                    if usage == 0x19
                        && (self.paste_down || (pressed && self.modifiers.contains(&0xe3)))
                    {
                        if pressed && !self.paste_down {
                            send_input(sender, InputEvent::ReleaseAll)?;
                            self.modifiers.clear();
                            let mut message = Vec::new();
                            ascry_protocol::write_clipboard_text(
                                &super::local_clipboard_text()?,
                                &mut message,
                            )?;
                            sender.send(&message)?;
                        }
                        self.paste_down = pressed;
                    } else {
                        send_input(sender, InputEvent::Key { usage, pressed })?;
                    }
                }
                2 | 3 => {
                    let pointer = (normalize(event.x), normalize(event.y));
                    if self.pointer != Some(pointer) {
                        send_input(
                            sender,
                            InputEvent::PointerMove {
                                x: pointer.0,
                                y: pointer.1,
                            },
                        )?;
                        self.pointer = Some(pointer);
                    }
                    if event.kind == 2 {
                        let button = match event.code {
                            0 => PointerButton::Left,
                            1 => PointerButton::Right,
                            2 => PointerButton::Middle,
                            _ => continue,
                        };
                        send_input(
                            sender,
                            InputEvent::PointerButton {
                                button,
                                pressed: event.pressed != 0,
                            },
                        )?;
                    }
                }
                4 => {
                    let horizontal = self.wheel_horizontal.push(event.x);
                    let vertical = self.wheel_vertical.push(event.y);
                    if horizontal != 0 || vertical != 0 {
                        send_input(
                            sender,
                            InputEvent::Scroll {
                                horizontal,
                                vertical,
                            },
                        )?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        unsafe {
            ascry_input_close(self.handle);
        }
    }
}

fn modifier_transitions(previous: &HashSet<u16>, flags: u32) -> Vec<InputEvent> {
    [
        (1 << 17, 0xe1),
        (1 << 18, 0xe0),
        (1 << 19, 0xe2),
        (1 << 20, 0xe3),
    ]
    .into_iter()
    .filter_map(|(mask, usage)| {
        let pressed = flags & mask != 0;
        (previous.contains(&usage) != pressed).then_some(InputEvent::Key { usage, pressed })
    })
    .collect()
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "normalized finite bounded native coordinates"
)]
fn normalize(value: f64) -> u16 {
    (value.clamp(0.0, 1.0) * f64::from(u16::MAX)).round() as u16
}
#[derive(Default)]
struct WheelAxis {
    remainder: f64,
}

impl WheelAxis {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "finite clamped wheel steps"
    )]
    fn push(&mut self, delta: f64) -> i16 {
        if !delta.is_finite() {
            return 0;
        }
        let total = (self.remainder + delta).clamp(f64::from(i16::MIN), f64::from(i16::MAX));
        let steps = total.trunc() as i16;
        self.remainder = total - f64::from(steps);
        steps
    }
}

/// Launch through `AppKit` so macOS registers the viewer as an application instance.
pub(crate) fn launch_viewer(profile: &std::path::Path) -> Result<(), Box<dyn Error>> {
    use std::os::unix::ffi::OsStrExt;
    let executable = std::env::current_exe()?;
    let bundle = executable
        .ancestors()
        .nth(3)
        .filter(|path| path.extension().is_some_and(|ext| ext == "app"))
        .ok_or("viewer launch requires an application bundle")?;
    let bundle = std::ffi::CString::new(bundle.as_os_str().as_bytes())?;
    let profile = std::ffi::CString::new(profile.as_os_str().as_bytes())?;
    unsafe {
        ascry_launch_viewer(bundle.as_ptr(), profile.as_ptr());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_trackpad_deltas_accumulate_without_inventing_steps() {
        let mut axis = WheelAxis::default();
        let total: i32 = (0..10).map(|_| i32::from(axis.push(0.125))).sum();
        assert_eq!(total, 1);
        assert!((axis.remainder - 0.25).abs() < f64::EPSILON);
        assert_eq!(axis.push(-0.25), 0);
        assert_eq!(axis.push(-1.5), -1);
        assert_eq!(axis.push(-0.5), -1);
        assert_eq!(axis.push(f64::NAN), 0);
        assert_eq!(axis.push(f64::INFINITY), 0);
        assert_eq!(axis.push(1.0), 1);
    }
    #[test]
    fn shortcut_modifiers_release_even_when_press_and_release_share_a_poll() {
        let mut held = HashSet::new();
        for flags in [1 << 20, (1 << 20) | (1 << 17), 1 << 20, 0] {
            for event in modifier_transitions(&held, flags) {
                let InputEvent::Key { usage, pressed } = event else {
                    unreachable!()
                };
                if pressed {
                    held.insert(usage);
                } else {
                    held.remove(&usage);
                }
            }
        }
        assert!(held.is_empty());
        assert_eq!(normalize(0.5), 32768);
    }
    #[test]
    fn physical_keys_preserve_shortcut_and_shift_meaning() {
        assert_eq!(ascry_input::macos_keyboard_usage(0x03), Some(0x09)); // F
        assert_eq!(ascry_input::macos_keyboard_usage(0x00), Some(0x04)); // A
        assert_eq!(ascry_input::macos_keyboard_usage(0x37), Some(0xe3));
    }
}
