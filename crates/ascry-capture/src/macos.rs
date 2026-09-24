use std::error::Error;

use core_graphics::color_space::CGColorSpace;
use core_graphics::context::CGContext;
use core_graphics::display::CGDisplay;
use core_graphics::geometry::{CGPoint, CGRect, CGSize};
use core_graphics::image::{CGImageAlphaInfo, CGImageByteOrderInfo};

use crate::{CaptureSource, Frame};

struct CoreGraphicsCapture;

pub(super) fn open(display: Option<&str>) -> Result<Box<dyn CaptureSource>, Box<dyn Error>> {
    if display.is_some() {
        return Err("named displays are not implemented by the macOS capture backend".into());
    }
    if !permission_granted() {
        return Err(
            "macOS denied display capture; grant Screen & System Audio Recording permission to Ascry"
                .into(),
        );
    }
    if std::env::var_os("ASCRY_MACOS_CAPTURE").as_deref()
        != Some(std::ffi::OsStr::new("core-graphics"))
    {
        match crate::macos_sck::open() {
            Ok(Some(capture)) => return Ok(capture),
            Ok(None) => {}
            Err(error) => eprintln!("ScreenCaptureKit unavailable: {error}; using Core Graphics"),
        }
    }
    Ok(Box::new(CoreGraphicsCapture))
}

pub(super) fn permission_granted() -> bool {
    objc2_core_graphics::CGPreflightScreenCaptureAccess()
}

pub(super) fn request_permission() -> bool {
    objc2_core_graphics::CGRequestScreenCaptureAccess()
}

impl CaptureSource for CoreGraphicsCapture {
    fn capture(&mut self) -> Result<Frame, Box<dyn Error>> {
        capture()
    }

    fn backend_name(&self) -> &'static str {
        "core-graphics"
    }
}

fn capture() -> Result<Frame, Box<dyn Error>> {
    let image = CGDisplay::main().image().ok_or(
        "macOS denied display capture; grant Screen & System Audio Recording permission to Ascry",
    )?;
    let width = image.width();
    let height = image.height();
    let frame_width = u16::try_from(width)?;
    let frame_height = u16::try_from(height)?;
    let bytes_per_row = width.checked_mul(4).ok_or("display row is too wide")?;
    let color_space = CGColorSpace::create_device_rgb();
    let bitmap_info = CGImageAlphaInfo::CGImageAlphaNoneSkipLast as u32
        | CGImageByteOrderInfo::CGImageByteOrder32Big as u32;
    let mut context = CGContext::create_bitmap_context(
        None,
        width,
        height,
        8,
        bytes_per_row,
        &color_space,
        bitmap_info,
    );
    context.draw_image(
        CGRect::new(
            &CGPoint::new(0.0, 0.0),
            &CGSize::new(f64::from(frame_width), f64::from(frame_height)),
        ),
        &image,
    );
    let rgba = context.data();
    let mut rgb = Vec::with_capacity(
        width
            .checked_mul(height)
            .and_then(|value| value.checked_mul(3))
            .ok_or("display is too large")?,
    );
    rgb.extend(rgba.chunks_exact(4).flat_map(|pixel| &pixel[..3]));
    Ok(Frame {
        width: frame_width,
        height: frame_height,
        rgb,
    })
}
