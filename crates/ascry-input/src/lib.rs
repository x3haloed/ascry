//! Platform input injection for an authorized physical-console session.

use std::error::Error;

use ascry_protocol::InputEvent;

#[cfg(target_os = "macos")]
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(target_os = "macos")]
static MACOS_PERMISSION_ESTABLISHED: AtomicBool = AtomicBool::new(false);

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "linux")]
mod x11;

/// Stateful injection owned by one remote session.
///
/// Implementations must release remotely held state when dropped.
pub trait InputInjector {
    /// Applies one normalized input event.
    ///
    /// # Errors
    ///
    /// Returns an error when the platform rejects or cannot map the event.
    fn apply(&mut self, event: InputEvent) -> Result<(), Box<dyn Error>>;

    /// Releases every key and button held by this injector.
    ///
    /// # Errors
    ///
    /// Returns an error when the platform cannot release injected state.
    fn release_all(&mut self) -> Result<(), Box<dyn Error>>;

    /// Returns the physical-console pointer position when the backend can observe it.
    ///
    /// This optional diagnostic lets an interactive host verify that the operating
    /// system accepted injected pointer input without imposing that capability on
    /// every platform backend.
    ///
    /// # Errors
    ///
    /// Returns an error when the platform cannot query its physical-console pointer.
    fn pointer_position(&self) -> Result<Option<(i32, i32)>, Box<dyn Error>> {
        Ok(None)
    }

    /// Reports whether a USB HID keyboard usage is down on the physical console
    /// when the backend can observe that state.
    ///
    /// # Errors
    ///
    /// Returns an error when the platform cannot query its physical-console key state.
    fn key_pressed(&self, _usage: u16) -> Result<Option<bool>, Box<dyn Error>> {
        Ok(None)
    }

    /// Places UTF-8 text in the physical console clipboard and invokes its
    /// conventional paste shortcut in the focused application.
    ///
    /// # Errors
    ///
    /// Returns an error when clipboard ownership or input injection fails.
    fn paste_text(&mut self, text: &str) -> Result<(), Box<dyn Error>>;
}

/// Opens the current platform's physical-console input backend.
///
/// # Errors
///
/// Returns an error when no backend exists or the console cannot be opened.
pub fn open_physical_console(
    display: Option<&str>,
) -> Result<Box<dyn InputInjector>, Box<dyn Error>> {
    #[cfg(target_os = "linux")]
    {
        Ok(Box::new(x11::X11Input::open(display)?))
    }

    #[cfg(target_os = "macos")]
    {
        Ok(Box::new(macos::MacOsInput::open(display)?))
    }

    #[cfg(target_os = "windows")]
    {
        Ok(Box::new(windows::WindowsInput::open(display)?))
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = display;
        Err("physical-console input is not implemented on this platform".into())
    }
}

/// Reports whether the current process may inject physical-console input.
#[must_use]
pub fn permission_granted() -> bool {
    #[cfg(target_os = "macos")]
    return MACOS_PERMISSION_ESTABLISHED.load(Ordering::Acquire) || macos::permission_granted();
    #[cfg(not(target_os = "macos"))]
    true
}

/// Establishes macOS input authorization from the application main thread.
///
/// macOS can report a different result when this TCC query originates from a
/// background worker. Call this after the application runtime is initialized
/// and before starting the host worker.
#[cfg(target_os = "macos")]
#[must_use]
pub fn establish_permission_context() -> bool {
    let granted = macos::permission_granted();
    MACOS_PERMISSION_ESTABLISHED.store(granted, Ordering::Release);
    granted
}

/// Requests physical-console input permission when the platform requires it.
#[must_use]
pub fn request_permission() -> bool {
    #[cfg(target_os = "macos")]
    return macos::request_permission();
    #[cfg(not(target_os = "macos"))]
    true
}

/// Maps a macOS physical key code to the USB HID usage used on the wire.
#[cfg(target_os = "macos")]
#[must_use]
pub fn macos_keyboard_usage(keycode: u16) -> Option<u16> {
    (0x04..=0xe7).find(|usage| macos::hid_to_keycode(*usage) == Some(keycode))
}
