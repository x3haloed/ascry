#![allow(
    unsafe_code,
    reason = "audited ScreenCaptureKit Objective-C bridge boundary"
)]

use std::error::Error;
use std::ffi::{CStr, c_char, c_void};
use std::ptr::NonNull;

use core_graphics::display::CGDisplay;

use crate::{CaptureSource, Frame, MacOsPixelCaptureSource};

unsafe extern "C" {
    fn ascry_sck_supported() -> i32;
    fn ascry_sck_open(display_id: u32, error_text: *mut c_char, error_length: usize)
    -> *mut c_void;
    fn ascry_sck_copy(
        handle: *mut c_void,
        rgb: *mut u8,
        capacity: usize,
        width: *mut u32,
        height: *mut u32,
    ) -> i32;
    fn ascry_sck_retain_pixel(
        handle: *mut c_void,
        pixel: *mut *mut c_void,
        width: *mut u32,
        height: *mut u32,
        generation: *mut u64,
    ) -> i32;
    fn ascry_sck_set_active(handle: *mut c_void, active: i32) -> i32;
    fn ascry_sck_wait_change(handle: *mut c_void, generation: u64, timeout_ms: u32) -> i32;
    fn ascry_sck_release_pixel(pixel: *mut c_void);
    fn ascry_sck_close(handle: *mut c_void);
}

/// One retained BGRA Core Video buffer. Its native pointer stays valid until drop.
pub struct MacOsPixelFrame {
    /// macOS `ScreenCaptureKit` complete-image generation, captured atomically with the buffer.
    /// Repeated reads of the same generation require no new encoding.
    pub generation: u64,
    pub width: u16,
    pub height: u16,
    pixel: NonNull<c_void>,
}

impl MacOsPixelFrame {
    #[must_use]
    pub fn pixel_buffer(&self) -> *mut c_void {
        self.pixel.as_ptr()
    }
}

impl Drop for MacOsPixelFrame {
    fn drop(&mut self) {
        unsafe { ascry_sck_release_pixel(self.pixel.as_ptr()) };
    }
}

struct ScreenCaptureKitCapture {
    handle: NonNull<c_void>,
    previous_size: Option<(u16, u16)>,
}

pub(super) fn open() -> Result<Option<Box<dyn CaptureSource>>, Box<dyn Error>> {
    let Some(handle) = open_handle()? else {
        return Ok(None);
    };
    Ok(Some(Box::new(ScreenCaptureKitCapture {
        handle,
        previous_size: None,
    })))
}

pub(super) fn open_pixel() -> Result<Box<dyn MacOsPixelCaptureSource>, Box<dyn Error>> {
    let handle = open_handle()?.ok_or("ScreenCaptureKit is unavailable on this macOS version")?;
    Ok(Box::new(ScreenCaptureKitCapture {
        handle,
        previous_size: None,
    }))
}

fn open_handle() -> Result<Option<NonNull<c_void>>, Box<dyn Error>> {
    if unsafe { ascry_sck_supported() } == 0 {
        return Ok(None);
    }
    let mut error_text = [0_i8; 256];
    let handle = unsafe {
        ascry_sck_open(
            CGDisplay::main().id,
            error_text.as_mut_ptr(),
            error_text.len(),
        )
    };
    let Some(handle) = NonNull::new(handle) else {
        let detail = unsafe { CStr::from_ptr(error_text.as_ptr()) }.to_string_lossy();
        return Err(format!("ScreenCaptureKit could not start: {detail}").into());
    };
    Ok(Some(handle))
}

impl MacOsPixelCaptureSource for ScreenCaptureKitCapture {
    fn set_active(&mut self, active: bool) -> Result<(), Box<dyn Error>> {
        if unsafe { ascry_sck_set_active(self.handle.as_ptr(), i32::from(active)) } == 0 {
            return Err("ScreenCaptureKit could not update visibility cadence".into());
        }
        Ok(())
    }
    fn wait_for_change(
        &mut self,
        generation: u64,
        timeout: std::time::Duration,
    ) -> Result<(), Box<dyn Error>> {
        let timeout_ms = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
        if unsafe { ascry_sck_wait_change(self.handle.as_ptr(), generation, timeout_ms) } == 0 {
            return Err("ScreenCaptureKit stopped while awaiting a change".into());
        }
        Ok(())
    }
    fn capture_pixel(&mut self) -> Result<MacOsPixelFrame, Box<dyn Error>> {
        let mut pixel = std::ptr::null_mut();
        let mut generation = 0_u64;
        let mut width = 0_u32;
        let mut height = 0_u32;
        let status = unsafe {
            ascry_sck_retain_pixel(
                self.handle.as_ptr(),
                &raw mut pixel,
                &raw mut width,
                &raw mut height,
                &raw mut generation,
            )
        };
        if status == 0 {
            return Err("ScreenCaptureKit stopped or did not deliver a native frame".into());
        }
        let pixel = NonNull::new(pixel).ok_or("ScreenCaptureKit returned no pixel buffer")?;
        Ok(MacOsPixelFrame {
            generation,
            width: u16::try_from(width)?,
            height: u16::try_from(height)?,
            pixel,
        })
    }
}

impl CaptureSource for ScreenCaptureKitCapture {
    fn capture(&mut self) -> Result<Frame, Box<dyn Error>> {
        let initial_length = self
            .previous_size
            .and_then(|(width, height)| usize::from(width).checked_mul(usize::from(height)))
            .and_then(|pixels| pixels.checked_mul(3))
            .unwrap_or(1);
        let mut rgb = vec![0_u8; initial_length];
        for _ in 0..3 {
            let mut width = 0_u32;
            let mut height = 0_u32;
            let result = unsafe {
                ascry_sck_copy(
                    self.handle.as_ptr(),
                    rgb.as_mut_ptr(),
                    rgb.len(),
                    &raw mut width,
                    &raw mut height,
                )
            };
            let width = u16::try_from(width)?;
            let height = u16::try_from(height)?;
            let length = usize::from(width)
                .checked_mul(usize::from(height))
                .and_then(|pixels| pixels.checked_mul(3))
                .ok_or("captured display is too large")?;
            match result {
                0 => {
                    rgb.truncate(length);
                    self.previous_size = Some((width, height));
                    return Ok(Frame { width, height, rgb });
                }
                1 => rgb.resize(length, 0),
                _ => return Err("ScreenCaptureKit stopped or did not deliver a frame".into()),
            }
        }
        Err("ScreenCaptureKit display size changed while copying a frame".into())
    }

    fn backend_name(&self) -> &'static str {
        "screen-capture-kit"
    }
}

impl Drop for ScreenCaptureKitCapture {
    fn drop(&mut self) {
        unsafe { ascry_sck_close(self.handle.as_ptr()) };
    }
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "requires macOS Screen Recording permission and a visible display"]
    fn repeated_open_capture_close() {
        for _ in 0..10 {
            let mut source = super::open()
                .unwrap()
                .expect("ScreenCaptureKit is available");
            let frame = source.capture().unwrap();
            assert_eq!(
                frame.rgb.len(),
                usize::from(frame.width) * usize::from(frame.height) * 3
            );
        }
    }
}
