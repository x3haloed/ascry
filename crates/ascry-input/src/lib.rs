//! Platform input injection for an authorized physical-console session.

use std::error::Error;

use ascry_protocol::InputEvent;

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

    #[cfg(not(target_os = "linux"))]
    {
        let _ = display;
        Err("physical-console input is not implemented on this platform".into())
    }
}
