#![allow(unsafe_code, reason = "audited Direct3D desktop-duplication boundary")]

use std::error::Error;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{E_ACCESSDENIED, ERROR_ACCESS_DENIED, HMODULE};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
    D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext,
    ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_MODE_ROTATION_IDENTITY;
use windows::Win32::Graphics::Dxgi::{
    DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_INVALID_CALL, DXGI_ERROR_NOT_CURRENTLY_AVAILABLE,
    DXGI_ERROR_SESSION_DISCONNECTED, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
    IDXGIDevice, IDXGIOutput1, IDXGIOutputDuplication, IDXGIResource,
};
use windows::core::{HRESULT, Interface as _};

use super::desktop::DesktopTracker;
use crate::{CaptureSource, Frame};

const DESKTOP_POLL_INTERVAL: Duration = Duration::from_millis(100);
const DESKTOP_SWITCH_GRACE: Duration = Duration::from_secs(3);
const REOPEN_BACKOFF: Duration = Duration::from_millis(50);

struct DxgiSession {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    duplication: Option<IDXGIOutputDuplication>,
    staging: ID3D11Texture2D,
    latest: ID3D11Texture2D,
    width: u16,
    height: u16,
    device_generation: u64,
    has_frame: bool,
    last_rgb: Option<Vec<u8>>,
}

impl DxgiSession {
    fn open(device_generation: u64) -> Result<Self, Box<dyn Error>> {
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
                duplication: Some(duplication),
                staging: staging.ok_or("D3D11 did not create a staging texture")?,
                latest: latest.ok_or("D3D11 did not create a retained capture texture")?,
                width,
                height,
                device_generation,
                has_frame: false,
                last_rgb: None,
            })
        }
    }

    fn acquire_once(&mut self, timeout_millis: u32) -> Result<bool, windows::core::Error> {
        let Some(duplication) = &self.duplication else {
            return Err(windows::core::Error::from(DXGI_ERROR_ACCESS_LOST));
        };
        unsafe {
            let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource: Option<IDXGIResource> = None;
            if let Err(error) = duplication.AcquireNextFrame(
                timeout_millis,
                &raw mut frame_info,
                &raw mut resource,
            ) {
                if error.code() == DXGI_ERROR_WAIT_TIMEOUT {
                    return Ok(false);
                }
                return Err(error);
            }
            let copied = self.copy_acquired(resource);
            let release = duplication.ReleaseFrame();
            copied?;
            release?;
            self.has_frame = true;
            Ok(true)
        }
    }

    unsafe fn copy_acquired(
        &self,
        resource: Option<IDXGIResource>,
    ) -> Result<(), windows::core::Error> {
        let Some(resource) = resource else {
            return Err(windows::core::Error::from(DXGI_ERROR_INVALID_CALL));
        };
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

pub(super) struct DxgiCapture {
    desktop: DesktopTracker,
    session: DxgiSession,
    next_generation: u64,
    last_desktop_check: Instant,
    access_lost_since: Option<Instant>,
}

impl DxgiCapture {
    pub(super) fn open() -> Result<Self, Box<dyn Error>> {
        let mut desktop = DesktopTracker::new();
        let mut last_error: Option<Box<dyn Error>> = None;
        for attempt in 0..6 {
            let desktop_error = desktop.sync_input_desktop().err();
            match DxgiSession::open(1) {
                Ok(session) => {
                    return Ok(Self {
                        desktop,
                        session,
                        next_generation: 2,
                        last_desktop_check: Instant::now(),
                        access_lost_since: None,
                    });
                }
                Err(error) => {
                    let combined: Box<dyn Error> = match desktop_error {
                        Some(desk_err) => {
                            format!("{error} (input desktop unavailable: {desk_err})").into()
                        }
                        None => error,
                    };
                    if attempt == 5 || !is_transient_open_error(combined.as_ref()) {
                        last_error = Some(combined);
                        break;
                    }
                    last_error = Some(combined);
                    std::thread::sleep(Duration::from_millis(80));
                }
            }
        }
        Err(annotate_access_error(
            last_error.unwrap_or_else(|| "Desktop Duplication could not be opened".into()),
        ))
    }

    fn acquire(&mut self) -> Result<bool, Box<dyn Error>> {
        if self.session.duplication.is_some()
            && self.last_desktop_check.elapsed() >= DESKTOP_POLL_INTERVAL
        {
            self.last_desktop_check = Instant::now();
            if matches!(self.desktop.sync_input_desktop(), Ok(true)) {
                self.session.duplication = None;
            }
        }

        if self.session.duplication.is_some() {
            let timeout_millis = if self.session.has_frame { 0 } else { 1_000 };
            match self.session.acquire_once(timeout_millis) {
                Ok(changed) => {
                    self.access_lost_since = None;
                    return Ok(changed);
                }
                Err(error) if is_recoverable_duplication_error(error.code()) => {
                    self.session.duplication = None;
                }
                Err(error) => return Err(error.into()),
            }
        }

        match self.reopen_session() {
            Ok(true) => {
                self.access_lost_since = None;
                Ok(true)
            }
            Ok(false) => {
                let since = *self.access_lost_since.get_or_insert_with(Instant::now);
                if self.session.has_frame && since.elapsed() < DESKTOP_SWITCH_GRACE {
                    std::thread::sleep(REOPEN_BACKOFF);
                    return Ok(false);
                }
                Err("Desktop Duplication timed out waiting for the active desktop after a desktop switch".into())
            }
            Err(error) => {
                let since = *self.access_lost_since.get_or_insert_with(Instant::now);
                if self.session.has_frame && since.elapsed() < DESKTOP_SWITCH_GRACE {
                    std::thread::sleep(REOPEN_BACKOFF);
                    return Ok(false);
                }
                Err(annotate_access_error(error))
            }
        }
    }

    fn reopen_session(&mut self) -> Result<bool, Box<dyn Error>> {
        self.last_desktop_check = Instant::now();
        self.desktop.sync_input_desktop()?;
        let generation = self.next_generation;
        let mut next = DxgiSession::open(generation)?;
        if next.acquire_once(500)? {
            self.next_generation = generation.wrapping_add(1).max(1);
            self.session = next;
            Ok(true)
        } else {
            Ok(false)
        }
    }
}

fn is_recoverable_duplication_error(code: HRESULT) -> bool {
    matches!(
        code,
        DXGI_ERROR_ACCESS_LOST
            | DXGI_ERROR_SESSION_DISCONNECTED
            | DXGI_ERROR_INVALID_CALL
            | DXGI_ERROR_NOT_CURRENTLY_AVAILABLE
            | E_ACCESSDENIED
    )
}

fn is_transient_open_error(error: &dyn Error) -> bool {
    let text = error.to_string();
    text.contains("0x887A0026")
        || text.contains("0x887A0022")
        || text.contains("0x887A0028")
        || text.contains("0x80070005")
        || text.contains("Access is denied")
}

fn annotate_access_error(error: Box<dyn Error>) -> Box<dyn Error> {
    let access_denied_hresult = format!(
        "0x{:08X}",
        u32::from_ne_bytes(E_ACCESSDENIED.0.to_ne_bytes())
    );
    let access_denied_win32 = format!("({})", ERROR_ACCESS_DENIED.0);
    let text = error.to_string();
    if text.contains(&access_denied_hresult)
        || text.contains(&access_denied_hresult.to_ascii_lowercase())
        || text.contains(&access_denied_win32)
        || text.contains("Access is denied")
    {
        format!(
            "{text}; viewing Windows credential or UAC secure desktops requires the elevated Ascry console service (run 'ascry install-console-host CONFIG_PATH' as Administrator)"
        )
        .into()
    } else {
        error
    }
}

impl CaptureSource for DxgiCapture {
    fn capture(&mut self) -> Result<Frame, Box<dyn Error>> {
        if self.acquire()? {
            self.session.last_rgb = Some(self.session.read_staging()?);
        }
        let rgb = self
            .session
            .last_rgb
            .clone()
            .ok_or("Desktop Duplication timed out before its first frame")?;
        Ok(Frame {
            width: self.session.width,
            height: self.session.height,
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
        if !self.session.has_frame {
            return Err("Desktop Duplication timed out before its first frame".into());
        }
        Ok(crate::D3d11CaptureFrame {
            device: self.session.device.clone(),
            texture: self.session.latest.clone(),
            width: self.session.width,
            height: self.session.height,
            changed,
            device_generation: self.session.device_generation,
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
