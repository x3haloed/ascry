use std::collections::HashSet;
use std::error::Error;
use std::time::{Duration, Instant};

use ascry_protocol::{InputEvent, PointerButton};
use core_graphics::display::CGDisplay;
use core_graphics::event::{
    CGEvent, CGEventFlags, CGEventTapLocation, CGEventType, CGMouseButton, EventField,
    ScrollEventUnit,
};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use core_graphics::geometry::CGPoint;

use crate::InputInjector;

pub struct MacOsInput {
    source: CGEventSource,
    held_keys: HashSet<u16>,
    held_buttons: HashSet<PointerButton>,
    position: CGPoint,
    clipboard: Option<arboard::Clipboard>,
    clicks: [ButtonClicks; 3],
    double_click_interval: Duration,
}

/// Quartz does not infer multi-click counts for independently created events.
/// Keep one sequence per button, owned by this authorized session.
#[derive(Default)]
struct ButtonClicks {
    last_press: Option<Instant>,
    position: (f64, f64),
    count: i64,
    down: bool,
    dragged: bool,
}

impl ButtonClicks {
    fn press(&mut self, position: CGPoint, now: Instant, interval: Duration) -> i64 {
        if self.down {
            return self.count;
        }
        let nearby = (position.x - self.position.0).abs() <= 4.0
            && (position.y - self.position.1).abs() <= 4.0;
        let timely = self
            .last_press
            .is_some_and(|last| now.saturating_duration_since(last) <= interval);
        self.count = if timely && nearby && !self.dragged {
            self.count.saturating_add(1)
        } else {
            1
        };
        self.position = (position.x, position.y);
        self.last_press = Some(now);
        self.down = true;
        self.dragged = false;
        self.count
    }

    fn moved(&mut self, position: CGPoint) {
        if self.down
            && ((position.x - self.position.0).abs() > 4.0
                || (position.y - self.position.1).abs() > 4.0)
        {
            self.dragged = true;
        }
    }

    fn release(&mut self) -> i64 {
        self.down = false;
        self.count.max(1)
    }
}

fn button_index(button: PointerButton) -> usize {
    match button {
        PointerButton::Left => 0,
        PointerButton::Middle => 1,
        PointerButton::Right => 2,
    }
}

fn pointer_motion(buttons: &HashSet<PointerButton>) -> (CGEventType, CGMouseButton) {
    if buttons.contains(&PointerButton::Left) {
        (CGEventType::LeftMouseDragged, CGMouseButton::Left)
    } else if buttons.contains(&PointerButton::Right) {
        (CGEventType::RightMouseDragged, CGMouseButton::Right)
    } else if buttons.contains(&PointerButton::Middle) {
        (CGEventType::OtherMouseDragged, CGMouseButton::Center)
    } else {
        (CGEventType::MouseMoved, CGMouseButton::Left)
    }
}

impl MacOsInput {
    pub fn open(display: Option<&str>) -> Result<Self, Box<dyn Error>> {
        if display.is_some() {
            return Err("named displays are not implemented by the macOS input backend".into());
        }
        if !crate::permission_granted() {
            return Err(
                "macOS denied remote control; grant Accessibility permission to Ascry".into(),
            );
        }
        let source = CGEventSource::new(CGEventSourceStateID::Private)
            .map_err(|()| "macOS could not create an input event source")?;
        let position = CGEvent::new(source.clone())
            .map_err(|()| "macOS could not read the pointer position")?
            .location();
        Ok(Self {
            source,
            held_keys: HashSet::new(),
            held_buttons: HashSet::new(),
            position,
            clipboard: None,
            clicks: Default::default(),
            double_click_interval: Duration::from_secs_f64(
                objc2_app_kit::NSEvent::doubleClickInterval(),
            ),
        })
    }

    fn post_key(&self, usage: u16, pressed: bool) -> Result<(), Box<dyn Error>> {
        let keycode = hid_to_keycode(usage).ok_or("unsupported macOS keyboard usage")?;
        let event = CGEvent::new_keyboard_event(self.source.clone(), keycode, pressed)
            .map_err(|()| "macOS could not create a keyboard event")?;
        event.set_flags(modifier_flags(&self.held_keys, Some((usage, pressed))));
        event.post(CGEventTapLocation::HID);
        Ok(())
    }

    fn post_button(&mut self, button: PointerButton, pressed: bool) -> Result<(), Box<dyn Error>> {
        let (mouse_button, down, up) = match button {
            PointerButton::Left => (
                CGMouseButton::Left,
                CGEventType::LeftMouseDown,
                CGEventType::LeftMouseUp,
            ),
            PointerButton::Middle => (
                CGMouseButton::Center,
                CGEventType::OtherMouseDown,
                CGEventType::OtherMouseUp,
            ),
            PointerButton::Right => (
                CGMouseButton::Right,
                CGEventType::RightMouseDown,
                CGEventType::RightMouseUp,
            ),
        };
        let event = CGEvent::new_mouse_event(
            self.source.clone(),
            if pressed { down } else { up },
            self.position,
            mouse_button,
        )
        .map_err(|()| "macOS could not create a pointer-button event")?;
        let clicks = &mut self.clicks[button_index(button)];
        let count = if pressed {
            clicks.press(self.position, Instant::now(), self.double_click_interval)
        } else {
            clicks.release()
        };
        event.set_integer_value_field(EventField::MOUSE_EVENT_CLICK_STATE, count);
        event.set_flags(modifier_flags(&self.held_keys, None));
        event.post(CGEventTapLocation::HID);
        Ok(())
    }
}

pub(super) fn permission_granted() -> bool {
    objc2_core_graphics::CGPreflightPostEventAccess()
}

pub(super) fn request_permission() -> bool {
    objc2_core_graphics::CGRequestPostEventAccess()
}

impl InputInjector for MacOsInput {
    fn apply(&mut self, event: InputEvent) -> Result<(), Box<dyn Error>> {
        match event {
            InputEvent::PointerMove { x, y } => {
                let bounds = CGDisplay::main().bounds();
                self.position = CGPoint::new(
                    bounds.origin.x + bounds.size.width * f64::from(x) / f64::from(u16::MAX),
                    bounds.origin.y + bounds.size.height * f64::from(y) / f64::from(u16::MAX),
                );
                for clicks in &mut self.clicks {
                    clicks.moved(self.position);
                }
                let (event_type, mouse_button) = pointer_motion(&self.held_buttons);
                let event = CGEvent::new_mouse_event(
                    self.source.clone(),
                    event_type,
                    self.position,
                    mouse_button,
                )
                .map_err(|()| "macOS could not create a pointer event")?;
                event.set_flags(modifier_flags(&self.held_keys, None));
                event.post(CGEventTapLocation::HID);
            }
            InputEvent::PointerButton { button, pressed } => {
                self.post_button(button, pressed)?;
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
                let event = CGEvent::new_scroll_event(
                    self.source.clone(),
                    ScrollEventUnit::LINE,
                    2,
                    i32::from(vertical),
                    i32::from(horizontal),
                    0,
                )
                .map_err(|()| "macOS could not create a scroll event")?;
                event.set_flags(modifier_flags(&self.held_keys, None));
                event.post(CGEventTapLocation::HID);
            }
            InputEvent::Key { usage, pressed } => {
                self.post_key(usage, pressed)?;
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
            self.post_key(usage, false)?;
        }
        let buttons: Vec<_> = self.held_buttons.drain().collect();
        for button in buttons {
            self.post_button(button, false)?;
        }
        self.clicks = Default::default();
        Ok(())
    }

    fn pointer_position(&self) -> Result<Option<(i32, i32)>, Box<dyn Error>> {
        let position = CGEvent::new(self.source.clone())
            .map_err(|()| "macOS could not read the pointer position")?
            .location();
        #[allow(
            clippy::cast_possible_truncation,
            reason = "macOS display coordinates are bounded far below the i32 range"
        )]
        Ok(Some((position.x.round() as i32, position.y.round() as i32)))
    }

    fn paste_text(&mut self, text: &str) -> Result<(), Box<dyn Error>> {
        self.release_all()?;
        let clipboard = self.clipboard.get_or_insert(arboard::Clipboard::new()?);
        clipboard.set_text(text)?;
        self.apply(InputEvent::Key {
            usage: 0xe3,
            pressed: true,
        })?;
        let paste = self
            .apply(InputEvent::Key {
                usage: 0x19,
                pressed: true,
            })
            .and_then(|()| {
                self.apply(InputEvent::Key {
                    usage: 0x19,
                    pressed: false,
                })
            })
            .and_then(|()| {
                self.apply(InputEvent::Key {
                    usage: 0xe3,
                    pressed: false,
                })
            });
        if paste.is_err() {
            let _ = self.release_all();
        }
        paste
    }
}

// Every injected event carries this session's state, including the state after
// the current transition. Never inherit flags left by a previous injected event
// or by someone using the physical keyboard on the host.
fn modifier_flags(held: &HashSet<u16>, transition: Option<(u16, bool)>) -> CGEventFlags {
    let down = |usage| {
        transition
            .filter(|(key, _)| *key == usage)
            .map_or_else(|| held.contains(&usage), |(_, pressed)| pressed)
    };
    let mut flags = CGEventFlags::empty();
    for (left, right, flag) in [
        (0xe0, 0xe4, CGEventFlags::CGEventFlagControl),
        (0xe1, 0xe5, CGEventFlags::CGEventFlagShift),
        (0xe2, 0xe6, CGEventFlags::CGEventFlagAlternate),
        (0xe3, 0xe7, CGEventFlags::CGEventFlagCommand),
    ] {
        if down(left) || down(right) {
            flags.insert(flag);
        }
    }
    flags
}

impl Drop for MacOsInput {
    fn drop(&mut self) {
        let _ = self.release_all();
    }
}

pub(super) fn hid_to_keycode(usage: u16) -> Option<u16> {
    const LETTERS: [u16; 26] = [
        0x00, 0x0b, 0x08, 0x02, 0x0e, 0x03, 0x05, 0x04, 0x22, 0x26, 0x28, 0x25, 0x2e, 0x2d, 0x1f,
        0x23, 0x0c, 0x0f, 0x01, 0x11, 0x20, 0x09, 0x0d, 0x07, 0x10, 0x06,
    ];
    if (0x04..=0x1d).contains(&usage) {
        return Some(LETTERS[usize::from(usage - 0x04)]);
    }
    Some(match usage {
        0x1e..=0x26 => {
            [0x12, 0x13, 0x14, 0x15, 0x17, 0x16, 0x1a, 0x1c, 0x19][usize::from(usage - 0x1e)]
        }
        0x27 => 0x1d,
        0x28 => 0x24,
        0x29 => 0x35,
        0x2a => 0x33,
        0x2b => 0x30,
        0x2c => 0x31,
        0x2d => 0x1b,
        0x2e => 0x18,
        0x2f => 0x21,
        0x30 => 0x1e,
        0x31 => 0x2a,
        0x33 => 0x29,
        0x34 => 0x27,
        0x35 => 0x32,
        0x36 => 0x2b,
        0x37 => 0x2f,
        0x38 => 0x2c,
        0x3a..=0x45 => [
            0x7a, 0x78, 0x63, 0x76, 0x60, 0x61, 0x62, 0x64, 0x65, 0x6d, 0x67, 0x6f,
        ][usize::from(usage - 0x3a)],
        0x49 => 0x72,
        0x4a => 0x73,
        0x4b => 0x74,
        0x4c => 0x75,
        0x4d => 0x77,
        0x4e => 0x79,
        0x4f => 0x7c,
        0x50 => 0x7b,
        0x51 => 0x7d,
        0x52 => 0x7e,
        0xe0 => 0x3b,
        0xe1 => 0x38,
        0xe2 => 0x3a,
        0xe3 => 0x37,
        0xe4 => 0x3e,
        0xe5 => 0x3c,
        0xe6 => 0x3d,
        0xe7 => 0x36,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use std::thread;
    use std::time::Duration;

    use ascry_protocol::InputEvent;
    use core_graphics::display::CGDisplay;
    use core_graphics::event::CGEvent;

    use super::{MacOsInput, hid_to_keycode};
    use crate::InputInjector;

    #[test]
    fn simultaneous_buttons_keep_drag_type_and_button_consistent() {
        use super::pointer_motion;
        use ascry_protocol::PointerButton::{Left, Middle, Right};
        use core_graphics::event::{CGEventType, CGMouseButton};
        use std::collections::HashSet;
        assert!(matches!(
            pointer_motion(&HashSet::from([Left, Right])),
            (CGEventType::LeftMouseDragged, CGMouseButton::Left)
        ));
        assert!(matches!(
            pointer_motion(&HashSet::from([Right, Middle])),
            (CGEventType::RightMouseDragged, CGMouseButton::Right)
        ));
        assert!(matches!(
            pointer_motion(&HashSet::from([Middle])),
            (CGEventType::OtherMouseDragged, CGMouseButton::Center)
        ));
    }

    #[test]
    fn click_sequences_preserve_up_counts_and_reset_after_drags_distance_and_timeout() {
        use super::ButtonClicks;
        use core_graphics::geometry::CGPoint;
        use std::time::Instant;
        let now = Instant::now();
        let interval = Duration::from_millis(500);
        let point = CGPoint::new(100.0, 200.0);
        let mut clicks = ButtonClicks::default();
        assert_eq!(clicks.press(point, now, interval), 1);
        assert_eq!(clicks.press(point, now, interval), 1); // duplicate down
        assert_eq!(clicks.release(), 1);
        assert_eq!(clicks.press(point, now + interval / 2, interval), 2);
        assert_eq!(clicks.release(), 2);
        assert_eq!(clicks.press(point, now + interval * 2, interval), 1);
        clicks.release();
        let elsewhere = CGPoint::new(200.0, 200.0);
        assert_eq!(clicks.press(elsewhere, now + interval * 2, interval), 1);
        clicks.moved(point);
        clicks.moved(elsewhere); // returning must not undo the drag
        clicks.release();
        assert_eq!(clicks.press(elsewhere, now + interval * 2, interval), 1);
    }

    #[test]
    fn modifier_release_clears_flags_before_the_next_event() {
        use core_graphics::event::CGEventFlags;
        use std::collections::HashSet;
        let held = HashSet::from([0xe1, 0xe3]);
        let flags = super::modifier_flags(&held, Some((0xe1, false)));
        assert!(!flags.contains(CGEventFlags::CGEventFlagShift));
        assert!(flags.contains(CGEventFlags::CGEventFlagCommand));
        assert!(super::modifier_flags(&HashSet::new(), None).is_empty());
    }

    #[test]
    fn common_hid_usages_map_to_quartz_keycodes() {
        assert_eq!(hid_to_keycode(0x04), Some(0x00));
        assert_eq!(hid_to_keycode(0x1d), Some(0x06));
        assert_eq!(hid_to_keycode(0x28), Some(0x24));
        assert_eq!(hid_to_keycode(0xe1), Some(0x38));
        assert_eq!(hid_to_keycode(0xffff), None);
    }

    #[test]
    #[ignore = "requires Accessibility permission and temporarily controls the pointer"]
    fn live_pointer_moves_and_is_restored() {
        let mut input = MacOsInput::open(None).unwrap();
        let original = CGEvent::new(input.source.clone()).unwrap().location();
        input
            .apply(InputEvent::PointerMove {
                x: u16::MAX / 2,
                y: u16::MAX / 2,
            })
            .unwrap();
        thread::sleep(Duration::from_millis(100));
        let moved = CGEvent::new(input.source.clone()).unwrap().location();
        let bounds = CGDisplay::main().bounds();
        assert!((moved.x - (bounds.origin.x + bounds.size.width / 2.0)).abs() < 3.0);
        assert!((moved.y - (bounds.origin.y + bounds.size.height / 2.0)).abs() < 3.0);

        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "the normalized value is clamped to the u16 range before conversion"
        )]
        let normalize = |position: f64, origin: f64, extent: f64| {
            (((position - origin) / extent) * f64::from(u16::MAX))
                .clamp(0.0, f64::from(u16::MAX))
                .round() as u16
        };
        input
            .apply(InputEvent::PointerMove {
                x: normalize(original.x, bounds.origin.x, bounds.size.width),
                y: normalize(original.y, bounds.origin.y, bounds.size.height),
            })
            .unwrap();
    }
}
