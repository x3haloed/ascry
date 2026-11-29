//! Cross-platform `winit` viewer input translation to Ascry HID & pointer events.

use std::collections::HashSet;
use std::error::Error;

use ascry_protocol::{InputEvent, PointerButton, write_clipboard_text};
use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};

use super::viewer_gpu::LensProjection;
use super::{MessageSender, local_clipboard_text, send_input};

#[derive(Default)]
pub(super) struct ViewerInput {
    held_modifiers: HashSet<u16>,
    pointer: Option<(u16, u16)>,
    paste_down: bool,
    wheel_horizontal: WheelAxis,
    wheel_vertical: WheelAxis,
}

impl ViewerInput {
    pub fn reset(&mut self, sender: &mut impl MessageSender) -> Result<(), Box<dyn Error>> {
        send_input(sender, InputEvent::ReleaseAll)?;
        self.clear_local_state();
        Ok(())
    }

    pub fn clear_local_state(&mut self) {
        self.held_modifiers.clear();
        self.pointer = None;
        self.paste_down = false;
        self.wheel_horizontal = WheelAxis::default();
        self.wheel_vertical = WheelAxis::default();
    }

    pub fn has_held_modifiers(&self) -> bool {
        !self.held_modifiers.is_empty()
    }

    pub fn sync_pointer(
        &mut self,
        cursor_px: (f64, f64),
        sender: &mut impl MessageSender,
        projection: LensProjection,
    ) -> Result<(), Box<dyn Error>> {
        let Some(pointer) = projection.map_pointer(cursor_px.0, cursor_px.1) else {
            return Ok(());
        };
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
        Ok(())
    }

    pub fn handle_window_event(
        &mut self,
        event: &WindowEvent,
        sender: &mut impl MessageSender,
        projection: LensProjection,
    ) -> Result<(), Box<dyn Error>> {
        match event {
            WindowEvent::Focused(false) => {
                self.reset(sender)?;
            }
            WindowEvent::ModifiersChanged(modifiers) => {
                self.reconcile_modifiers(modifiers.state(), sender)?;
            }
            WindowEvent::KeyboardInput {
                event: key_event, ..
            } => {
                self.handle_key(key_event, sender)?;
            }
            WindowEvent::CursorMoved { position, .. } => {
                let Some(pointer) = projection.map_pointer(position.x, position.y) else {
                    return Ok(());
                };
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
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let remote_button = match button {
                    MouseButton::Left => PointerButton::Left,
                    MouseButton::Right => PointerButton::Right,
                    MouseButton::Middle => PointerButton::Middle,
                    MouseButton::Back | MouseButton::Forward | MouseButton::Other(_) => {
                        return Ok(());
                    }
                };
                send_input(
                    sender,
                    InputEvent::PointerButton {
                        button: remote_button,
                        pressed: *state == ElementState::Pressed,
                    },
                )?;
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let (dx, dy) = match *delta {
                    MouseScrollDelta::LineDelta(x, y) => (f64::from(x), f64::from(y)),
                    MouseScrollDelta::PixelDelta(position) => {
                        (position.x / 10.0, position.y / 10.0)
                    }
                };
                let horizontal = self.wheel_horizontal.push(dx);
                let vertical = self.wheel_vertical.push(dy);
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
        Ok(())
    }

    fn handle_key(
        &mut self,
        event: &KeyEvent,
        sender: &mut impl MessageSender,
    ) -> Result<(), Box<dyn Error>> {
        let PhysicalKey::Code(code) = event.physical_key else {
            return Ok(());
        };
        let Some(usage) = keycode_to_hid_usage(code) else {
            return Ok(());
        };
        let pressed = event.state == ElementState::Pressed;
        if usage == 0x19
            && (self.paste_down || (pressed && has_paste_modifier(&self.held_modifiers)))
        {
            if pressed && !self.paste_down {
                send_input(sender, InputEvent::ReleaseAll)?;
                self.held_modifiers.clear();
                match local_clipboard_text() {
                    Ok(text) => {
                        let mut message = Vec::new();
                        write_clipboard_text(&text, &mut message)?;
                        sender.send(&message)?;
                        println!("sent authenticated clipboard text bytes={}", text.len());
                    }
                    Err(error) => eprintln!("could not paste local clipboard: {error}"),
                }
            }
            self.paste_down = pressed;
            return Ok(());
        }
        if is_modifier_usage(usage) {
            if pressed {
                self.held_modifiers.insert(usage);
            } else {
                self.held_modifiers.remove(&usage);
            }
        }
        send_input(sender, InputEvent::Key { usage, pressed })?;
        Ok(())
    }

    fn reconcile_modifiers(
        &mut self,
        state: ModifiersState,
        sender: &mut impl MessageSender,
    ) -> Result<(), Box<dyn Error>> {
        let groups: [(bool, u16, u16); 4] = [
            (state.control_key(), 0xe0, 0xe4),
            (state.shift_key(), 0xe1, 0xe5),
            (state.alt_key(), 0xe2, 0xe6),
            (state.super_key(), 0xe3, 0xe7),
        ];
        for (active, left, right) in groups {
            if !active {
                for usage in [left, right] {
                    if self.held_modifiers.remove(&usage) {
                        send_input(
                            sender,
                            InputEvent::Key {
                                usage,
                                pressed: false,
                            },
                        )?;
                    }
                }
            } else if !self.held_modifiers.contains(&left) && !self.held_modifiers.contains(&right)
            {
                self.held_modifiers.insert(left);
                send_input(
                    sender,
                    InputEvent::Key {
                        usage: left,
                        pressed: true,
                    },
                )?;
            }
        }
        Ok(())
    }
}

const fn is_modifier_usage(usage: u16) -> bool {
    matches!(usage, 0xe0..=0xe7)
}

pub(super) fn has_paste_modifier(held_modifiers: &HashSet<u16>) -> bool {
    #[cfg(target_os = "macos")]
    {
        held_modifiers.contains(&0xe3) || held_modifiers.contains(&0xe7)
    }
    #[cfg(not(target_os = "macos"))]
    {
        held_modifiers.contains(&0xe0) || held_modifiers.contains(&0xe4)
    }
}

#[derive(Default)]
struct WheelAxis {
    remainder: f64,
}

impl WheelAxis {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "finite clamped wheel steps fit inside i16"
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

#[allow(
    clippy::too_many_lines,
    reason = "explicit physical HID table is auditable"
)]
pub(super) const fn keycode_to_hid_usage(code: KeyCode) -> Option<u16> {
    Some(match code {
        KeyCode::KeyA => 0x04,
        KeyCode::KeyB => 0x05,
        KeyCode::KeyC => 0x06,
        KeyCode::KeyD => 0x07,
        KeyCode::KeyE => 0x08,
        KeyCode::KeyF => 0x09,
        KeyCode::KeyG => 0x0a,
        KeyCode::KeyH => 0x0b,
        KeyCode::KeyI => 0x0c,
        KeyCode::KeyJ => 0x0d,
        KeyCode::KeyK => 0x0e,
        KeyCode::KeyL => 0x0f,
        KeyCode::KeyM => 0x10,
        KeyCode::KeyN => 0x11,
        KeyCode::KeyO => 0x12,
        KeyCode::KeyP => 0x13,
        KeyCode::KeyQ => 0x14,
        KeyCode::KeyR => 0x15,
        KeyCode::KeyS => 0x16,
        KeyCode::KeyT => 0x17,
        KeyCode::KeyU => 0x18,
        KeyCode::KeyV => 0x19,
        KeyCode::KeyW => 0x1a,
        KeyCode::KeyX => 0x1b,
        KeyCode::KeyY => 0x1c,
        KeyCode::KeyZ => 0x1d,
        KeyCode::Digit1 => 0x1e,
        KeyCode::Digit2 => 0x1f,
        KeyCode::Digit3 => 0x20,
        KeyCode::Digit4 => 0x21,
        KeyCode::Digit5 => 0x22,
        KeyCode::Digit6 => 0x23,
        KeyCode::Digit7 => 0x24,
        KeyCode::Digit8 => 0x25,
        KeyCode::Digit9 => 0x26,
        KeyCode::Digit0 => 0x27,
        KeyCode::Enter | KeyCode::NumpadEnter => 0x28,
        KeyCode::Escape => 0x29,
        KeyCode::Backspace => 0x2a,
        KeyCode::Tab => 0x2b,
        KeyCode::Space => 0x2c,
        KeyCode::Minus => 0x2d,
        KeyCode::Equal => 0x2e,
        KeyCode::BracketLeft => 0x2f,
        KeyCode::BracketRight => 0x30,
        KeyCode::Backslash => 0x31,
        KeyCode::Semicolon => 0x33,
        KeyCode::Quote => 0x34,
        KeyCode::Backquote => 0x35,
        KeyCode::Comma => 0x36,
        KeyCode::Period => 0x37,
        KeyCode::Slash => 0x38,
        KeyCode::CapsLock => 0x39,
        KeyCode::F1 => 0x3a,
        KeyCode::F2 => 0x3b,
        KeyCode::F3 => 0x3c,
        KeyCode::F4 => 0x3d,
        KeyCode::F5 => 0x3e,
        KeyCode::F6 => 0x3f,
        KeyCode::F7 => 0x40,
        KeyCode::F8 => 0x41,
        KeyCode::F9 => 0x42,
        KeyCode::F10 => 0x43,
        KeyCode::F11 => 0x44,
        KeyCode::F12 => 0x45,
        KeyCode::Insert => 0x49,
        KeyCode::Home => 0x4a,
        KeyCode::PageUp => 0x4b,
        KeyCode::Delete => 0x4c,
        KeyCode::End => 0x4d,
        KeyCode::PageDown => 0x4e,
        KeyCode::ArrowRight => 0x4f,
        KeyCode::ArrowLeft => 0x50,
        KeyCode::ArrowDown => 0x51,
        KeyCode::ArrowUp => 0x52,
        KeyCode::ControlLeft => 0xe0,
        KeyCode::ShiftLeft => 0xe1,
        KeyCode::AltLeft => 0xe2,
        KeyCode::SuperLeft => 0xe3,
        KeyCode::ControlRight => 0xe4,
        KeyCode::ShiftRight => 0xe5,
        KeyCode::AltRight => 0xe6,
        KeyCode::SuperRight => 0xe7,
        _ => return None,
    })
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
    fn physical_keys_map_to_expected_usb_hid_usages() {
        assert_eq!(keycode_to_hid_usage(KeyCode::KeyA), Some(0x04));
        assert_eq!(keycode_to_hid_usage(KeyCode::KeyF), Some(0x09));
        assert_eq!(keycode_to_hid_usage(KeyCode::Digit0), Some(0x27));
        assert_eq!(keycode_to_hid_usage(KeyCode::SuperLeft), Some(0xe3));
        assert_eq!(keycode_to_hid_usage(KeyCode::ControlRight), Some(0xe4));
    }

    #[test]
    fn paste_modifier_matches_platform_convention() {
        #[cfg(target_os = "macos")]
        let (expected, other) = (0xe3, 0xe0);
        #[cfg(not(target_os = "macos"))]
        let (expected, other) = (0xe0, 0xe3);

        assert!(has_paste_modifier(&HashSet::from([expected])));
        assert!(!has_paste_modifier(&HashSet::from([other])));
        assert!(!has_paste_modifier(&HashSet::new()));
    }
}
