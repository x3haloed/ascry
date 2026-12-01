//! Physical-console capture primitives and platform backends.

use std::error::Error;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
mod macos_sck;
#[cfg(target_os = "macos")]
pub use macos_sck::MacOsPixelFrame;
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

/// A long-lived physical-console capture session.
///
/// Platform implementations retain native connections and surfaces between
/// frames so compatibility and GPU fast paths do not pay setup cost per poll.
pub trait CaptureSource {
    /// Captures the newest physical-console frame.
    ///
    /// # Errors
    ///
    /// Returns an error when the console becomes unavailable or capture fails.
    fn capture(&mut self) -> Result<Frame, Box<dyn Error>>;

    /// Stable diagnostic name for the selected platform backend.
    fn backend_name(&self) -> &'static str;
}

/// A retained native macOS pixel stream for hardware video encoders.
#[cfg(target_os = "macos")]
pub trait MacOsPixelCaptureSource {
    /// Captures the latest BGRA physical-console buffer without copying pixels.
    ///
    /// # Errors
    ///
    /// Returns an error if the stream stops or no frame arrives.
    fn capture_pixel(&mut self) -> Result<MacOsPixelFrame, Box<dyn Error>>;
    /// Waits for a newer surface or a bounded heartbeat deadline.
    /// # Errors
    /// Returns an error if capture stops while waiting.
    fn wait_for_change(
        &mut self,
        generation: u64,
        timeout: std::time::Duration,
    ) -> Result<(), Box<dyn Error>>;
    /// Tunes the macOS stream capture ceiling for visible or suspended viewing.
    /// # Errors
    /// Returns an error when the native stream configuration update fails.
    fn set_active(&mut self, active: bool) -> Result<(), Box<dyn Error>>;
}

/// Opens a native macOS display stream for hardware encoding.
///
/// # Errors
///
/// Returns an error when `ScreenCaptureKit` or the active display is unavailable.
#[cfg(target_os = "macos")]
pub fn open_macos_pixel_console() -> Result<Box<dyn MacOsPixelCaptureSource>, Box<dyn Error>> {
    macos_sck::open_pixel()
}

/// A retained Windows GPU frame for media backends that can avoid CPU readback.
#[cfg(target_os = "windows")]
#[derive(Clone)]
pub struct D3d11CaptureFrame {
    pub device: ::windows::Win32::Graphics::Direct3D11::ID3D11Device,
    pub texture: ::windows::Win32::Graphics::Direct3D11::ID3D11Texture2D,
    pub width: u16,
    pub height: u16,
    pub changed: bool,
    /// Monotonically incremented whenever Desktop Duplication recreates its D3D11 device
    /// (for example after a `Default` <-> `Winlogon` desktop switch or mode change).
    pub device_generation: u64,
}

/// Windows capture extension used only by GPU-native media implementations.
#[cfg(target_os = "windows")]
pub trait D3d11CaptureSource {
    /// Acquires the newest Desktop Duplication resource without mapping it to the CPU.
    ///
    /// # Errors
    ///
    /// Returns an error when Desktop Duplication loses the console or GPU resource.
    fn capture_d3d11(&mut self) -> Result<D3d11CaptureFrame, Box<dyn Error>>;

    /// Stable diagnostic name for the GPU-native backend.
    fn backend_name(&self) -> &'static str;
}

/// Opens Desktop Duplication without falling back to a CPU-only backend.
///
/// # Errors
///
/// Returns an error when the physical console cannot provide Desktop Duplication.
#[cfg(target_os = "windows")]
pub fn open_d3d11_physical_console() -> Result<Box<dyn D3d11CaptureSource>, Box<dyn Error>> {
    windows::open_d3d11()
}

/// Opens a reusable capture source for the active physical console.
///
/// # Errors
///
/// Returns an error when no backend is available or the console cannot be opened.
pub fn open_physical_console(
    display: Option<&str>,
) -> Result<Box<dyn CaptureSource>, Box<dyn Error>> {
    #[cfg(target_os = "linux")]
    {
        x11::open(display)
    }

    #[cfg(target_os = "macos")]
    {
        macos::open(display)
    }

    #[cfg(target_os = "windows")]
    {
        windows::open(display)
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = display;
        Err("physical-console capture is not implemented on this platform".into())
    }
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
    open_physical_console(display)?.capture()
}

/// Reports whether the current process may capture the physical console.
#[must_use]
pub fn permission_granted() -> bool {
    #[cfg(target_os = "macos")]
    return macos::permission_granted();
    #[cfg(not(target_os = "macos"))]
    true
}

/// Requests physical-console capture permission when the platform requires it.
#[must_use]
pub fn request_permission() -> bool {
    #[cfg(target_os = "macos")]
    return macos::request_permission();
    #[cfg(not(target_os = "macos"))]
    true
}
