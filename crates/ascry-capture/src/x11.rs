use std::error::Error;

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{ConnectionExt as _, ImageFormat, Visualtype};
use x11rb::rust_connection::RustConnection;

use crate::{CaptureSource, Frame};

struct X11Capture {
    connection: RustConnection,
    root: u32,
    width: u16,
    height: u16,
    bits_per_pixel: u8,
    little_endian: bool,
    red_mask: u32,
    green_mask: u32,
    blue_mask: u32,
}

pub(super) fn open(display: Option<&str>) -> Result<Box<dyn CaptureSource>, Box<dyn Error>> {
    let (connection, screen_index) = x11rb::connect(display)?;
    let setup = connection.setup();
    let screen = &setup.roots[screen_index];
    let visual = find_visual(screen.root_visual, screen)?;
    let bits_per_pixel = setup
        .pixmap_formats
        .iter()
        .find(|format| format.depth == screen.root_depth)
        .ok_or("X11 server did not describe the root pixmap format")?
        .bits_per_pixel;

    let capture = X11Capture {
        root: screen.root,
        width: screen.width_in_pixels,
        height: screen.height_in_pixels,
        bits_per_pixel,
        little_endian: setup.image_byte_order == x11rb::protocol::xproto::ImageOrder::LSB_FIRST,
        red_mask: visual.red_mask,
        green_mask: visual.green_mask,
        blue_mask: visual.blue_mask,
        connection,
    };
    Ok(Box::new(capture))
}

impl CaptureSource for X11Capture {
    fn capture(&mut self) -> Result<Frame, Box<dyn Error>> {
        let reply = self
            .connection
            .get_image(
                ImageFormat::Z_PIXMAP,
                self.root,
                0,
                0,
                self.width,
                self.height,
                u32::MAX,
            )?
            .reply()?;

        let rgb = convert_to_rgb(
            &reply.data,
            self.bits_per_pixel,
            self.little_endian,
            self.red_mask,
            self.green_mask,
            self.blue_mask,
        )?;

        Ok(Frame {
            width: self.width,
            height: self.height,
            rgb,
        })
    }

    fn backend_name(&self) -> &'static str {
        "x11-get-image"
    }
}

fn find_visual(
    visual_id: u32,
    screen: &x11rb::protocol::xproto::Screen,
) -> Result<&Visualtype, Box<dyn Error>> {
    screen
        .allowed_depths
        .iter()
        .flat_map(|depth| &depth.visuals)
        .find(|visual| visual.visual_id == visual_id)
        .ok_or_else(|| "X11 root visual was not present in the server setup".into())
}

fn convert_to_rgb(
    source: &[u8],
    bits_per_pixel: u8,
    little_endian: bool,
    red_mask: u32,
    green_mask: u32,
    blue_mask: u32,
) -> Result<Vec<u8>, Box<dyn Error>> {
    let bytes_per_pixel = usize::from(bits_per_pixel.div_ceil(8));
    if !(2..=4).contains(&bytes_per_pixel) || source.len() % bytes_per_pixel != 0 {
        return Err(
            format!("unsupported X11 pixel layout: {bits_per_pixel} bits per pixel").into(),
        );
    }

    let mut rgb = Vec::with_capacity(source.len() / bytes_per_pixel * 3);
    for bytes in source.chunks_exact(bytes_per_pixel) {
        let mut packed = [0_u8; 4];
        if little_endian {
            packed[..bytes_per_pixel].copy_from_slice(bytes);
            append_channels(
                u32::from_le_bytes(packed),
                &mut rgb,
                red_mask,
                green_mask,
                blue_mask,
            );
        } else {
            packed[4 - bytes_per_pixel..].copy_from_slice(bytes);
            append_channels(
                u32::from_be_bytes(packed),
                &mut rgb,
                red_mask,
                green_mask,
                blue_mask,
            );
        }
    }
    Ok(rgb)
}

fn append_channels(pixel: u32, output: &mut Vec<u8>, red: u32, green: u32, blue: u32) {
    output.push(channel(pixel, red));
    output.push(channel(pixel, green));
    output.push(channel(pixel, blue));
}

fn channel(pixel: u32, mask: u32) -> u8 {
    let shift = mask.trailing_zeros();
    let maximum = mask >> shift;
    let value = (pixel & mask) >> shift;
    u8::try_from((value * 255 + maximum / 2) / maximum)
        .expect("a normalized color channel is at most 255")
}

#[cfg(test)]
mod tests {
    use super::convert_to_rgb;

    #[test]
    fn converts_common_little_endian_xrgb_pixels() {
        let source = [0x33, 0x22, 0x11, 0, 0xcc, 0xbb, 0xaa, 0];
        let rgb = convert_to_rgb(&source, 32, true, 0x00ff_0000, 0x0000_ff00, 0x0000_00ff).unwrap();
        assert_eq!(rgb, [0x11, 0x22, 0x33, 0xaa, 0xbb, 0xcc]);
    }

    #[test]
    fn expands_rgb565_channels() {
        let source = [0x00, 0xf8, 0xe0, 0x07, 0x1f, 0x00];
        let rgb = convert_to_rgb(&source, 16, true, 0xf800, 0x07e0, 0x001f).unwrap();
        assert_eq!(rgb, [255, 0, 0, 0, 255, 0, 0, 0, 255]);
    }
}
