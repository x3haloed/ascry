#![allow(
    unsafe_code,
    reason = "narrow IOKit power-management FFI for authenticated remote viewing"
)]

use std::error::Error;

use core_foundation::base::TCFType as _;
use core_foundation::string::CFString;

const REMOTE_USER: u32 = 1;
const ASSERTION_ON: u32 = 255;

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOPMAssertionDeclareUserActivity(
        name: core_foundation::string::CFStringRef,
        user_type: u32,
        assertion: *mut u32,
    ) -> i32;
    fn IOPMAssertionCreateWithName(
        assertion_type: core_foundation::string::CFStringRef,
        level: u32,
        name: core_foundation::string::CFStringRef,
        assertion: *mut u32,
    ) -> i32;
    fn IOPMAssertionRelease(assertion: u32) -> i32;
}

/// Wake a sleeping display for an authorized viewer and keep it available only
/// while that viewer remains connected. macOS locks and login still apply.
pub struct RemoteDisplayWake {
    activity: u32,
    prevent_sleep: u32,
}

impl RemoteDisplayWake {
    pub fn acquire() -> Result<Self, Box<dyn Error>> {
        let name = CFString::new("Ascry authenticated remote viewing");
        let mut activity = 0;
        let result = unsafe {
            IOPMAssertionDeclareUserActivity(
                name.as_concrete_TypeRef(),
                REMOTE_USER,
                &raw mut activity,
            )
        };
        if result != 0 {
            return Err(
                format!("macOS could not wake the remote display (IOKit {result:#x})").into(),
            );
        }

        let assertion_type = CFString::new("PreventUserIdleDisplaySleep");
        let mut prevent_sleep = 0;
        let result = unsafe {
            IOPMAssertionCreateWithName(
                assertion_type.as_concrete_TypeRef(),
                ASSERTION_ON,
                name.as_concrete_TypeRef(),
                &raw mut prevent_sleep,
            )
        };
        if result != 0 {
            unsafe { IOPMAssertionRelease(activity) };
            return Err(format!(
                "macOS could not keep the remote display awake (IOKit {result:#x})"
            )
            .into());
        }
        Ok(Self {
            activity,
            prevent_sleep,
        })
    }
}

impl Drop for RemoteDisplayWake {
    fn drop(&mut self) {
        unsafe {
            IOPMAssertionRelease(self.prevent_sleep);
            IOPMAssertionRelease(self.activity);
        }
    }
}
