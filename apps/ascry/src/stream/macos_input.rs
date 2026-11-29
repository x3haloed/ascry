//! macOS bundle launch helper for opening a separate viewer instance.
#![allow(unsafe_code, reason = "small owned AppKit viewer launch FFI boundary")]

use std::error::Error;
use std::path::Path;

unsafe extern "C" {
    fn ascry_launch_viewer(bundle: *const std::ffi::c_char, profile: *const std::ffi::c_char);
}

/// Launch through `AppKit` so macOS registers the viewer as an application instance.
pub(crate) fn launch_viewer(profile: &Path) -> Result<(), Box<dyn Error>> {
    use std::os::unix::ffi::OsStrExt;
    let executable = std::env::current_exe()?;
    let bundle = executable
        .ancestors()
        .nth(3)
        .filter(|path| path.extension().is_some_and(|ext| ext == "app"))
        .ok_or("viewer launch requires an application bundle")?;
    let bundle = std::ffi::CString::new(bundle.as_os_str().as_bytes())?;
    let profile = std::ffi::CString::new(profile.as_os_str().as_bytes())?;
    unsafe {
        ascry_launch_viewer(bundle.as_ptr(), profile.as_ptr());
    }
    Ok(())
}
