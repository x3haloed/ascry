#![allow(
    unsafe_code,
    reason = "audited Objective-C boundary for Apple's SMAppService API"
)]

use std::error::Error;
use std::path::Path;
use std::process::Command;

use objc2::msg_send;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2_foundation::NSError;

#[link(name = "ServiceManagement", kind = "framework")]
unsafe extern "C" {}

pub fn register() -> Result<(), Box<dyn Error>> {
    let class = AnyClass::get(c"SMAppService").ok_or("SMAppService requires macOS 13 or newer")?;
    let service: *mut AnyObject = unsafe { msg_send![class, mainAppService] };
    if service.is_null() {
        return Err("macOS did not provide the main-app login service".into());
    }
    let result: Result<(), Retained<NSError>> =
        unsafe { msg_send![service, registerAndReturnError: _] };
    result.map_err(|error| error.localizedDescription().to_string().into())
}

pub fn restart_application() -> Result<(), Box<dyn Error>> {
    let executable = std::env::current_exe()?.canonicalize()?;
    let app = executable
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .filter(|path| path.extension().and_then(|extension| extension.to_str()) == Some("app"))
        .ok_or("Ascry is not running from an app bundle")?;
    Command::new("/usr/bin/open")
        .arg("-n")
        .arg(app)
        .args(["--args", "gui"])
        .spawn()?;
    std::process::exit(0);
}
