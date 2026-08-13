use std::collections::HashSet;
use std::error::Error;

use ascry_protocol::{InputEvent, PointerButton};
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{
    BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, ConnectionExt as _, KEY_PRESS_EVENT,
    KEY_RELEASE_EVENT, MOTION_NOTIFY_EVENT,
};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

use crate::InputInjector;

pub struct X11Input {
    connection: RustConnection,
    root: u32,
    width: u16,
    height: u16,
    keymap: Vec<u32>,
    keysyms_per_keycode: usize,
    min_keycode: u8,
    held_keys: HashSet<u8>,
    held_buttons: HashSet<u8>,
    clipboard: Option<arboard::Clipboard>,
}

impl X11Input {
    pub fn open(display: Option<&str>) -> Result<Self, Box<dyn Error>> {
        let (connection, screen_index) = x11rb::connect(display)?;
        connection.xtest_get_version(2, 2)?.reply()?;
        let setup = connection.setup();
        let screen = &setup.roots[screen_index];
        let min_keycode = setup.min_keycode;
        let count = setup.max_keycode - min_keycode + 1;
        let mapping = connection
            .get_keyboard_mapping(min_keycode, count)?
            .reply()?;
        Ok(Self {
            root: screen.root,
            width: screen.width_in_pixels,
            height: screen.height_in_pixels,
            keysyms_per_keycode: usize::from(mapping.keysyms_per_keycode),
            keymap: mapping.keysyms,
            min_keycode,
            connection,
            held_keys: HashSet::new(),
            held_buttons: HashSet::new(),
            clipboard: None,
        })
    }

    fn inject_button(&self, button: u8, pressed: bool) -> Result<(), Box<dyn Error>> {
        self.connection.xtest_fake_input(
            if pressed {
                BUTTON_PRESS_EVENT
            } else {
                BUTTON_RELEASE_EVENT
            },
            button,
            0,
            self.root,
            0,
            0,
            0,
        )?;
        self.connection.flush()?;
        Ok(())
    }

    fn keycode_for_usage(&self, usage: u16) -> Result<u8, Box<dyn Error>> {
        let keysym = hid_usage_to_keysym(usage).ok_or("unsupported keyboard usage")?;
        self.keymap
            .chunks(self.keysyms_per_keycode)
            .position(|symbols| symbols.contains(&keysym))
            .and_then(|offset| u8::try_from(offset).ok())
            .and_then(|offset| self.min_keycode.checked_add(offset))
            .ok_or_else(|| "keyboard usage is unavailable in the active X11 layout".into())
    }
}

impl InputInjector for X11Input {
    fn apply(&mut self, event: InputEvent) -> Result<(), Box<dyn Error>> {
        match event {
            InputEvent::PointerMove { x, y } => {
                let root_x = normalized_coordinate(x, self.width);
                let root_y = normalized_coordinate(y, self.height);
                self.connection.xtest_fake_input(
                    MOTION_NOTIFY_EVENT,
                    0,
                    0,
                    self.root,
                    root_x,
                    root_y,
                    0,
                )?;
                self.connection.flush()?;
            }
            InputEvent::PointerButton { button, pressed } => {
                let button = x11_button(button);
                self.inject_button(button, pressed)?;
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
                self.inject_scroll(horizontal, 6, 7)?;
                self.inject_scroll(vertical, 4, 5)?;
            }
            InputEvent::Key { usage, pressed } => {
                let keycode = self.keycode_for_usage(usage)?;
                self.connection.xtest_fake_input(
                    if pressed {
                        KEY_PRESS_EVENT
                    } else {
                        KEY_RELEASE_EVENT
                    },
                    keycode,
                    0,
                    self.root,
                    0,
                    0,
                    0,
                )?;
                self.connection.flush()?;
                if pressed {
                    self.held_keys.insert(keycode);
                } else {
                    self.held_keys.remove(&keycode);
                }
            }
            InputEvent::ReleaseAll => self.release_all()?,
        }
        Ok(())
    }

    fn release_all(&mut self) -> Result<(), Box<dyn Error>> {
        for keycode in std::mem::take(&mut self.held_keys) {
            self.connection
                .xtest_fake_input(KEY_RELEASE_EVENT, keycode, 0, self.root, 0, 0, 0)?;
        }
        for button in std::mem::take(&mut self.held_buttons) {
            self.connection.xtest_fake_input(
                BUTTON_RELEASE_EVENT,
                button,
                0,
                self.root,
                0,
                0,
                0,
            )?;
        }
        self.connection.flush()?;
        Ok(())
    }

    fn paste_text(&mut self, text: &str) -> Result<(), Box<dyn Error>> {
        self.release_all()?;
        let clipboard = self.clipboard.get_or_insert(arboard::Clipboard::new()?);
        clipboard.set_text(text)?;
        for event in [
            InputEvent::Key {
                usage: 0xe0,
                pressed: true,
            },
            InputEvent::Key {
                usage: 0x19,
                pressed: true,
            },
            InputEvent::Key {
                usage: 0x19,
                pressed: false,
            },
            InputEvent::Key {
                usage: 0xe0,
                pressed: false,
            },
        ] {
            self.apply(event)?;
        }
        Ok(())
    }
}

impl X11Input {
    fn inject_scroll(
        &self,
        steps: i16,
        positive_button: u8,
        negative_button: u8,
    ) -> Result<(), Box<dyn Error>> {
        let button = if steps >= 0 {
            positive_button
        } else {
            negative_button
        };
        for _ in 0..steps.unsigned_abs() {
            self.inject_button(button, true)?;
            self.inject_button(button, false)?;
        }
        Ok(())
    }
}

impl Drop for X11Input {
    fn drop(&mut self) {
        let _ = self.release_all();
    }
}

fn normalized_coordinate(value: u16, dimension: u16) -> i16 {
    let maximum = u32::from(dimension.saturating_sub(1));
    let coordinate = u32::from(value) * maximum / u32::from(u16::MAX);
    i16::try_from(coordinate.min(i16::MAX as u32)).unwrap_or(i16::MAX)
}

const fn x11_button(button: PointerButton) -> u8 {
    match button {
        PointerButton::Left => 1,
        PointerButton::Middle => 2,
        PointerButton::Right => 3,
    }
}

fn hid_usage_to_keysym(usage: u16) -> Option<u32> {
    use xkeysym::key;
    Some(match usage {
        0x04..=0x1d => key::a + u32::from(usage - 0x04),
        0x1e..=0x26 => key::_1 + u32::from(usage - 0x1e),
        0x27 => key::_0,
        0x28 => key::Return,
        0x29 => key::Escape,
        0x2a => key::BackSpace,
        0x2b => key::Tab,
        0x2c => key::space,
        0x2d => key::minus,
        0x2e => key::equal,
        0x2f => key::bracketleft,
        0x30 => key::bracketright,
        0x31 => key::backslash,
        0x33 => key::semicolon,
        0x34 => key::apostrophe,
        0x35 => key::grave,
        0x36 => key::comma,
        0x37 => key::period,
        0x38 => key::slash,
        0x39 => key::Caps_Lock,
        0x3a..=0x45 => key::F1 + u32::from(usage - 0x3a),
        0x49 => key::Insert,
        0x4a => key::Home,
        0x4b => key::Page_Up,
        0x4c => key::Delete,
        0x4d => key::End,
        0x4e => key::Page_Down,
        0x4f => key::Right,
        0x50 => key::Left,
        0x51 => key::Down,
        0x52 => key::Up,
        0xe0 => key::Control_L,
        0xe1 => key::Shift_L,
        0xe2 => key::Alt_L,
        0xe3 => key::Super_L,
        0xe4 => key::Control_R,
        0xe5 => key::Shift_R,
        0xe6 => key::Alt_R,
        0xe7 => key::Super_R,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use ascry_protocol::InputEvent;
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::ConnectionExt as _;
    use x11rb::protocol::xtest::ConnectionExt as _;

    use crate::InputInjector as _;

    use super::{X11Input, hid_usage_to_keysym, normalized_coordinate};

    #[test]
    fn normalized_pointer_spans_the_display() {
        assert_eq!(normalized_coordinate(0, 1024), 0);
        assert_eq!(normalized_coordinate(u16::MAX, 1024), 1023);
    }

    #[test]
    fn common_hid_usages_map_to_x11_symbols() {
        assert_eq!(hid_usage_to_keysym(0x04), Some(xkeysym::key::a));
        assert_eq!(hid_usage_to_keysym(0x1d), Some(xkeysym::key::z));
        assert_eq!(hid_usage_to_keysym(0x28), Some(xkeysym::key::Return));
        assert_eq!(hid_usage_to_keysym(0xe1), Some(xkeysym::key::Shift_L));
    }

    #[test]
    #[ignore = "requires and temporarily controls a live X11 physical console"]
    fn live_pointer_moves_and_is_restored() {
        let mut input = X11Input::open(None).unwrap();
        let original = input
            .connection
            .query_pointer(input.root)
            .unwrap()
            .reply()
            .unwrap();
        input
            .apply(InputEvent::PointerMove {
                x: u16::MAX,
                y: u16::MAX,
            })
            .unwrap();
        let moved = input
            .connection
            .query_pointer(input.root)
            .unwrap()
            .reply()
            .unwrap();
        assert_eq!(moved.root_x, i16::try_from(input.width - 1).unwrap());
        assert_eq!(moved.root_y, i16::try_from(input.height - 1).unwrap());
        input
            .connection
            .xtest_fake_input(
                super::MOTION_NOTIFY_EVENT,
                0,
                0,
                input.root,
                original.root_x,
                original.root_y,
                0,
            )
            .unwrap();
        input.connection.flush().unwrap();
    }

    #[test]
    #[ignore = "requires and temporarily controls a live X11 physical console"]
    fn release_all_clears_an_injected_key() {
        let mut input = X11Input::open(None).unwrap();
        let keycode = input.keycode_for_usage(0x04).unwrap();
        input
            .apply(InputEvent::Key {
                usage: 0x04,
                pressed: true,
            })
            .unwrap();
        assert!(key_is_down(&input, keycode));
        input.release_all().unwrap();
        assert!(!key_is_down(&input, keycode));
    }

    fn key_is_down(input: &X11Input, keycode: u8) -> bool {
        let map = input
            .connection
            .query_keymap()
            .unwrap()
            .reply()
            .unwrap()
            .keys;
        let index = usize::from(keycode);
        map[index / 8] & (1 << (index % 8)) != 0
    }
}
