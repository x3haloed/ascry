#![allow(unsafe_code, reason = "audited Win32 input-desktop switching boundary")]

use std::error::Error;
use std::ffi::c_void;

use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, DESKTOP_ACCESS_FLAGS, DESKTOP_CONTROL_FLAGS, GetUserObjectInformationW, HDESK,
    OpenInputDesktop, SetThreadDesktop, UOI_NAME,
};
use windows::Win32::System::SystemServices::MAXIMUM_ALLOWED;

/// Follows the active Win32 input desktop (e.g. `Default` <-> `Winlogon`) on the calling thread.
///
/// The calling thread must not own any Win32 windows or hooks; otherwise `SetThreadDesktop`
/// returns `ERROR_BUSY`.
pub(super) struct DesktopTracker {
    owned_desktop: Option<HDESK>,
    current_name: Option<String>,
}

impl DesktopTracker {
    pub(super) const fn new() -> Self {
        Self {
            owned_desktop: None,
            current_name: None,
        }
    }

    /// Attaches the calling thread to the currently active input desktop when it changes.
    ///
    /// Returns `Ok(true)` when the thread switched to a different desktop name, `Ok(false)` when
    /// it was already attached to the active input desktop.
    pub(super) fn sync_input_desktop(&mut self) -> Result<bool, Box<dyn Error>> {
        unsafe {
            let input_desktop = OpenInputDesktop(
                DESKTOP_CONTROL_FLAGS(0),
                false,
                DESKTOP_ACCESS_FLAGS(MAXIMUM_ALLOWED),
            )?;
            let name = match read_desktop_name(input_desktop) {
                Ok(name) => name,
                Err(error) => {
                    let _ = CloseDesktop(input_desktop);
                    return Err(error);
                }
            };
            if self.current_name.as_deref() == Some(name.as_str()) {
                let _ = CloseDesktop(input_desktop);
                return Ok(false);
            }
            if let Err(error) = SetThreadDesktop(input_desktop) {
                let _ = CloseDesktop(input_desktop);
                return Err(error.into());
            }
            let switched = self.current_name.is_some();
            if let Some(previous) = self.owned_desktop.replace(input_desktop) {
                let _ = CloseDesktop(previous);
            }
            self.current_name = Some(name);
            Ok(switched)
        }
    }
}

impl Drop for DesktopTracker {
    fn drop(&mut self) {
        if let Some(desktop) = self.owned_desktop.take() {
            unsafe {
                let _ = CloseDesktop(desktop);
            }
        }
    }
}

unsafe fn read_desktop_name(desktop: HDESK) -> Result<String, Box<dyn Error>> {
    let mut buffer = [0_u16; 256];
    let mut needed = 0_u32;
    let byte_len = u32::try_from(std::mem::size_of_val(&buffer))?;
    unsafe {
        GetUserObjectInformationW(
            HANDLE(desktop.0),
            UOI_NAME,
            Some(buffer.as_mut_ptr().cast::<c_void>()),
            byte_len,
            Some(&raw mut needed),
        )?;
    }
    let units = usize::try_from(needed)? / std::mem::size_of::<u16>();
    let end = buffer[..units.min(buffer.len())]
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or_else(|| units.min(buffer.len()));
    Ok(String::from_utf16_lossy(&buffer[..end]))
}
