#![allow(unsafe_code, reason = "audited Direct3D desktop-duplication boundary")]

use std::error::Error;

use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
    D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext,
    ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_MODE_ROTATION_IDENTITY;
use windows::Win32::Graphics::Dxgi::{
    DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, IDXGIDevice, IDXGIOutput1,
    IDXGIOutputDuplication, IDXGIResource,
};
use windows::core::Interface as _;

use crate::{CaptureSource, Frame};

pub(super) struct DxgiCapture {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    duplication: IDXGIOutputDuplication,
    staging: ID3D11Texture2D,
    latest: ID3D11Texture2D,
    width: u16,
    height: u16,
    has_frame: bool,
    last_rgb: Option<Vec<u8>>,
}

impl DxgiCapture {
    pub(super) fn open() -> Result<Self, Box<dyn Error>> {
        unsafe {
            let mut device = None;
            let mut context = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&raw mut device),
                None,
                Some(&raw mut context),
            )?;
            let device = device.ok_or("D3D11 did not return a device")?;
            let context = context.ok_or("D3D11 did not return an immediate context")?;
            let dxgi_device: IDXGIDevice = device.cast()?;
            let adapter = dxgi_device.GetAdapter()?;
            let output = adapter.EnumOutputs(0)?;
            let output: IDXGIOutput1 = output.cast()?;
            let duplication = output.DuplicateOutput(&device)?;
            let duplicate_desc = duplication.GetDesc();
            if duplicate_desc.Rotation != DXGI_MODE_ROTATION_IDENTITY {
                return Err("rotated Desktop Duplication outputs are not implemented".into());
            }
            let width = u16::try_from(duplicate_desc.ModeDesc.Width)?;
            let height = u16::try_from(duplicate_desc.ModeDesc.Height)?;
            if width == 0 || height == 0 {
                return Err("Desktop Duplication reported an empty output".into());
            }
            let texture_desc = D3D11_TEXTURE2D_DESC {
                Width: u32::from(width),
                Height: u32::from(height),
                MipLevels: 1,
                ArraySize: 1,
                Format: duplicate_desc.ModeDesc.Format,
                SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut staging = None;
            device.CreateTexture2D(&raw const texture_desc, None, Some(&raw mut staging))?;
            let latest_desc = D3D11_TEXTURE2D_DESC {
                Usage: D3D11_USAGE_DEFAULT,
                // A zero-bind default texture can be consumed by a D3D11 video-processor input
                // view while remaining a valid Desktop Duplication copy destination.
                BindFlags: 0,
                CPUAccessFlags: 0,
                ..texture_desc
            };
            let mut latest = None;
            device.CreateTexture2D(&raw const latest_desc, None, Some(&raw mut latest))?;
            Ok(Self {
                device,
                context,
                duplication,
                staging: staging.ok_or("D3D11 did not create a staging texture")?,
                latest: latest.ok_or("D3D11 did not create a retained capture texture")?,
                width,
                height,
                has_frame: false,
                last_rgb: None,
            })
        }
    }

    fn acquire(&mut self) -> Result<bool, Box<dyn Error>> {
        unsafe {
            let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource: Option<IDXGIResource> = None;
            let timeout_millis = if self.has_frame { 0 } else { 1_000 };
            if let Err(error) = self.duplication.AcquireNextFrame(
                timeout_millis,
                &raw mut frame_info,
                &raw mut resource,
            ) {
                if error.code() == DXGI_ERROR_WAIT_TIMEOUT {
                    return Ok(false);
                }
                return Err(error.into());
            }
            let result = self.copy_acquired(resource);
            let release = self.duplication.ReleaseFrame();
            result.and_then(|()| {
                release?;
                self.has_frame = true;
                Ok(true)
            })
        }
    }

    unsafe fn copy_acquired(&self, resource: Option<IDXGIResource>) -> Result<(), Box<dyn Error>> {
        let resource = resource.ok_or("Desktop Duplication returned no frame resource")?;
        let texture: ID3D11Texture2D = resource.cast()?;
        unsafe { self.context.CopyResource(&self.staging, &texture) };
        unsafe { self.context.CopyResource(&self.latest, &texture) };
        Ok(())
    }

    fn read_staging(&self) -> Result<Vec<u8>, Box<dyn Error>> {
        unsafe {
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&raw mut mapped))?;
            let rgb = copy_bgra_rows(
                mapped.pData.cast(),
                usize::try_from(mapped.RowPitch)?,
                self.width,
                self.height,
            );
            self.context.Unmap(&self.staging, 0);
            Ok(rgb)
        }
    }
}

impl CaptureSource for DxgiCapture {
    fn capture(&mut self) -> Result<Frame, Box<dyn Error>> {
        if self.acquire()? {
            self.last_rgb = Some(self.read_staging()?);
        }
        let rgb = self
            .last_rgb
            .clone()
            .ok_or("Desktop Duplication timed out before its first frame")?;
        Ok(Frame {
            width: self.width,
            height: self.height,
            rgb,
        })
    }

    fn backend_name(&self) -> &'static str {
        "windows-dxgi-desktop-duplication"
    }
}

impl crate::D3d11CaptureSource for DxgiCapture {
    fn capture_d3d11(&mut self) -> Result<crate::D3d11CaptureFrame, Box<dyn Error>> {
        let changed = self.acquire()?;
        if !self.has_frame {
            return Err("Desktop Duplication timed out before its first frame".into());
        }
        Ok(crate::D3d11CaptureFrame {
            device: self.device.clone(),
            texture: self.latest.clone(),
            width: self.width,
            height: self.height,
            changed,
        })
    }

    fn backend_name(&self) -> &'static str {
        "windows-dxgi-desktop-duplication-d3d11"
    }
}

fn copy_bgra_rows(source: *const u8, row_pitch: usize, width: u16, height: u16) -> Vec<u8> {
    let mut rgb = Vec::with_capacity(usize::from(width) * usize::from(height) * 3);
    for y in 0..usize::from(height) {
        let row = unsafe {
            std::slice::from_raw_parts(source.add(y * row_pitch), usize::from(width) * 4)
        };
        for pixel in row.chunks_exact(4) {
            rgb.extend_from_slice(&[pixel[2], pixel[1], pixel[0]]);
        }
    }
    rgb
}

#[cfg(test)]
mod tests {
    use super::copy_bgra_rows;

    #[test]
    fn copies_pitched_bgra_rows_to_rgb() {
        let source = [3, 2, 1, 0, 30, 20, 10, 0, 99, 99, 99, 99];
        assert_eq!(
            copy_bgra_rows(source.as_ptr(), 12, 2, 1),
            [1, 2, 3, 10, 20, 30]
        );
    }
}
