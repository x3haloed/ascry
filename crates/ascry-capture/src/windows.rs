#![allow(unsafe_code, reason = "audited Win32 GDI ownership boundary")]

use std::error::Error;
use std::ffi::c_void;

use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, HBITMAP, HDC, HGDIOBJ, ReleaseDC, SRCCOPY,
    SelectObject,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

use crate::{CaptureSource, Frame};

mod desktop;
mod dxgi;

struct ScreenDc(HDC);

impl Drop for ScreenDc {
    fn drop(&mut self) {
        unsafe {
            let _ = ReleaseDC(None, self.0);
        }
    }
}

struct MemoryDc(HDC);

impl Drop for MemoryDc {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteDC(self.0);
        }
    }
}

struct SelectedBitmap {
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
}

struct GdiSurface {
    _selected: SelectedBitmap,
    memory: MemoryDc,
    screen: ScreenDc,
    bits: *mut u8,
    origin_x: i32,
    origin_y: i32,
    width: i32,
    height: i32,
    frame_width: u16,
    frame_height: u16,
}

struct GdiCapture {
    desktop: desktop::DesktopTracker,
    surface: GdiSurface,
}

impl Drop for SelectedBitmap {
    fn drop(&mut self) {
        unsafe {
            let _ = SelectObject(self.dc, self.previous);
            let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
        }
    }
}

pub(super) fn open(display: Option<&str>) -> Result<Box<dyn CaptureSource>, Box<dyn Error>> {
    if display.is_some() {
        return Err("named displays are not implemented by the Windows capture backend".into());
    }
    if let Ok(capture) = dxgi::DxgiCapture::open() {
        return Ok(Box::new(capture));
    }
    open_gdi()
}

pub(super) fn open_d3d11() -> Result<Box<dyn crate::D3d11CaptureSource>, Box<dyn Error>> {
    Ok(Box::new(dxgi::DxgiCapture::open()?))
}

fn open_gdi() -> Result<Box<dyn CaptureSource>, Box<dyn Error>> {
    let mut desktop = desktop::DesktopTracker::new();
    let _ = desktop.sync_input_desktop();
    let surface = open_gdi_surface()?;
    Ok(Box::new(GdiCapture { desktop, surface }))
}

fn open_gdi_surface() -> Result<GdiSurface, Box<dyn Error>> {
    unsafe {
        let origin_x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let origin_y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let width = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let height = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        if width <= 0 || height <= 0 {
            return Err("Windows reported an empty virtual desktop".into());
        }
        let frame_width = u16::try_from(width)?;
        let frame_height = u16::try_from(height)?;
        let screen = ScreenDc(GetDC(None));
        if screen.0.0.is_null() {
            return Err("GetDC failed for the Windows desktop".into());
        }
        let memory = MemoryDc(CreateCompatibleDC(Some(screen.0)));
        if memory.0.0.is_null() {
            return Err("CreateCompatibleDC failed for the Windows desktop".into());
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: u32::try_from(std::mem::size_of::<BITMAPINFOHEADER>())?,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..BITMAPINFOHEADER::default()
            },
            ..BITMAPINFO::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let bitmap = CreateDIBSection(
            Some(screen.0),
            &raw const info,
            DIB_RGB_COLORS,
            &raw mut bits,
            None,
            0,
        )?;
        if bits.is_null() {
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
            return Err("CreateDIBSection returned no pixel storage".into());
        }
        let previous = SelectObject(memory.0, HGDIOBJ(bitmap.0));
        if previous.0.is_null() {
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
            return Err("SelectObject failed for the Windows capture bitmap".into());
        }
        let selected = SelectedBitmap {
            dc: memory.0,
            bitmap,
            previous,
        };
        Ok(GdiSurface {
            _selected: selected,
            memory,
            screen,
            bits: bits.cast(),
            origin_x,
            origin_y,
            width,
            height,
            frame_width,
            frame_height,
        })
    }
}

impl CaptureSource for GdiCapture {
    fn capture(&mut self) -> Result<Frame, Box<dyn Error>> {
        let switched = matches!(self.desktop.sync_input_desktop(), Ok(true));
        let metrics_changed = unsafe {
            GetSystemMetrics(SM_XVIRTUALSCREEN) != self.surface.origin_x
                || GetSystemMetrics(SM_YVIRTUALSCREEN) != self.surface.origin_y
                || GetSystemMetrics(SM_CXVIRTUALSCREEN) != self.surface.width
                || GetSystemMetrics(SM_CYVIRTUALSCREEN) != self.surface.height
        };
        if switched || metrics_changed {
            self.surface = open_gdi_surface()?;
        }
        unsafe {
            BitBlt(
                self.surface.memory.0,
                0,
                0,
                self.surface.width,
                self.surface.height,
                Some(self.surface.screen.0),
                self.surface.origin_x,
                self.surface.origin_y,
                SRCCOPY | CAPTUREBLT,
            )?;
            let pixel_count = usize::from(self.surface.frame_width)
                .checked_mul(usize::from(self.surface.frame_height))
                .ok_or("Windows desktop dimensions overflow")?;
            let bgra = std::slice::from_raw_parts(self.surface.bits, pixel_count * 4);
            let rgb = bgra_to_rgb(bgra);
            Ok(Frame {
                width: self.surface.frame_width,
                height: self.surface.frame_height,
                rgb,
            })
        }
    }

    fn backend_name(&self) -> &'static str {
        "windows-gdi"
    }
}

fn bgra_to_rgb(bgra: &[u8]) -> Vec<u8> {
    let mut rgb = Vec::with_capacity(bgra.len() / 4 * 3);
    for pixel in bgra.chunks_exact(4) {
        rgb.extend_from_slice(&[pixel[2], pixel[1], pixel[0]]);
    }
    rgb
}

#[cfg(test)]
mod tests {
    use super::bgra_to_rgb;

    #[test]
    fn converts_windows_bgra_pixels_to_wire_rgb() {
        assert_eq!(
            bgra_to_rgb(&[3, 2, 1, 255, 30, 20, 10, 0]),
            [1, 2, 3, 10, 20, 30]
        );
    }
}
