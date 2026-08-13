//! Physical-console capture primitives and platform backends.

use std::error::Error;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "linux")]
mod x11;

/// One packed RGB frame captured from a physical console.
#[derive(Debug, Eq, PartialEq)]
pub struct Frame {
    pub width: u16,
    pub height: u16,
    /// Pixels in row-major RGB24 order.
    pub rgb: Vec<u8>,
}

/// Captures one frame from the active physical-console display.
///
/// `display` follows the platform convention. On X11, `None` uses `DISPLAY`.
///
/// # Errors
///
/// Returns an error when no platform capture backend is available or the
/// physical console cannot be opened or read.
pub fn capture_physical_console(display: Option<&str>) -> Result<Frame, Box<dyn Error>> {
    #[cfg(target_os = "linux")]
    {
        x11::capture(display)
    }

    #[cfg(target_os = "macos")]
    {
        macos::capture(display)
    }

    #[cfg(target_os = "windows")]
    {
        windows::capture(display)
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = display;
        Err("physical-console capture is not implemented on this platform".into())
    }
}
