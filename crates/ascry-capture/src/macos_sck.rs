#![allow(
    unsafe_code,
    reason = "audited ScreenCaptureKit Objective-C bridge boundary"
)]

use std::error::Error;
use std::ffi::{CStr, c_char, c_void};
use std::ptr::NonNull;

use core_graphics::display::CGDisplay;

use crate::{CaptureSource, Frame};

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
    fn ascry_sck_close(handle: *mut c_void);
}

struct ScreenCaptureKitCapture {
    handle: NonNull<c_void>,
    previous_size: Option<(u16, u16)>,
}

pub(super) fn open() -> Result<Option<Box<dyn CaptureSource>>, Box<dyn Error>> {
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
    Ok(Some(Box::new(ScreenCaptureKitCapture {
        handle,
        previous_size: None,
    })))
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
