#![allow(unsafe_code, reason = "audited VideoToolbox hardware encoder boundary")]

use std::error::Error;
use std::ffi::c_void;
use std::ptr::NonNull;

use ascry_capture::MacOsPixelFrame;
use ascry_media::EncodedUpdate;
use ascry_protocol::Codec;
use core_graphics::display::CGDisplay;

unsafe extern "C" {
    fn ascry_vt_h264_hardware_probe(width: i32, height: i32, status: *mut i32) -> i32;
    fn ascry_vt_h264_open(
        width: i32,
        height: i32,
        fps: i32,
        bitrate: i32,
        status: *mut i32,
    ) -> *mut c_void;
    fn ascry_vt_h264_set_bitrate(handle: *mut c_void, bitrate: i32) -> i32;
    fn ascry_vt_h264_encode(
        handle: *mut c_void,
        pixel: *mut c_void,
        bytes: *mut *mut u8,
        length: *mut usize,
        status: *mut i32,
    ) -> i32;
    fn ascry_vt_h264_free(bytes: *mut u8);
    fn ascry_vt_h264_close(handle: *mut c_void);
}

pub fn hardware_available() -> bool {
    let Some(mode) = CGDisplay::main().display_mode() else {
        return false;
    };
    let (Ok(width), Ok(height)) = (
        i32::try_from(mode.pixel_width()),
        i32::try_from(mode.pixel_height()),
    ) else {
        return false;
    };
    let mut status = 0;
    unsafe { ascry_vt_h264_hardware_probe(width, height, &raw mut status) != 0 }
}

pub struct HardwareH264Encoder {
    handle: NonNull<c_void>,
    dimensions: (u16, u16),
    bitrate: u32,
    fps: u8,
}

impl HardwareH264Encoder {
    pub fn new(frame: &MacOsPixelFrame, bitrate: u32, fps: u8) -> Result<Self, Box<dyn Error>> {
        if frame.width == 0
            || frame.height == 0
            || frame.width % 2 != 0
            || frame.height % 2 != 0
            || bitrate == 0
            || fps == 0
        {
            return Err("hardware H.264 requires nonzero even dimensions, bitrate, and fps".into());
        }
        let mut status = 0;
        let handle = unsafe {
            ascry_vt_h264_open(
                i32::from(frame.width),
                i32::from(frame.height),
                i32::from(fps),
                i32::try_from(bitrate)?,
                &raw mut status,
            )
        };
        let handle = NonNull::new(handle)
            .ok_or_else(|| format!("VideoToolbox hardware encoder startup failed: {status}"))?;
        Ok(Self {
            handle,
            dimensions: (frame.width, frame.height),
            bitrate,
            fps,
        })
    }

    pub fn set_bitrate(&mut self, bitrate: u32) -> Result<(), Box<dyn Error>> {
        if bitrate != self.bitrate {
            let status =
                unsafe { ascry_vt_h264_set_bitrate(self.handle.as_ptr(), i32::try_from(bitrate)?) };
            if status != 0 {
                return Err(format!("VideoToolbox bitrate update failed: {status}").into());
            }
            self.bitrate = bitrate;
        }
        Ok(())
    }

    pub fn encode(&mut self, frame: &MacOsPixelFrame) -> Result<EncodedUpdate, Box<dyn Error>> {
        if (frame.width, frame.height) != self.dimensions {
            *self = Self::new(frame, self.bitrate, self.fps)?;
        }
        let mut bytes = std::ptr::null_mut();
        let mut length = 0_usize;
        let mut status = 0;
        let completed = unsafe {
            ascry_vt_h264_encode(
                self.handle.as_ptr(),
                frame.pixel_buffer(),
                &raw mut bytes,
                &raw mut length,
                &raw mut status,
            )
        };
        if completed == 0 {
            return Err(format!("VideoToolbox encode failed: {status}").into());
        }
        let bytes = NonNull::new(bytes).ok_or("VideoToolbox returned no H.264 payload")?;
        let payload = unsafe { std::slice::from_raw_parts(bytes.as_ptr(), length) }.to_vec();
        unsafe { ascry_vt_h264_free(bytes.as_ptr()) };
        Ok(EncodedUpdate {
            codec: Codec::H264,
            payload,
        })
    }
}

impl Drop for HardwareH264Encoder {
    fn drop(&mut self) {
        unsafe { ascry_vt_h264_close(self.handle.as_ptr()) };
    }
}
