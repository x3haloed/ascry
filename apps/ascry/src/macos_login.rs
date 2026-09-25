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
use objc2_foundation::{NSError, NSString};

#[link(name = "ServiceManagement", kind = "framework")]
unsafe extern "C" {}

pub fn register() -> Result<(), Box<dyn Error>> {
    let (class, service) = host_agent_service()?;
    let status: isize = unsafe { msg_send![service, status] };
    if status == 2 {
        return Err("Ascry Host background service needs approval in Login Items".into());
    }
    if status != 1 {
        let result: Result<(), Retained<NSError>> =
            unsafe { msg_send![service, registerAndReturnError: _] };
        result.map_err(|error| error.localizedDescription().to_string())?;
    }
    let status: isize = unsafe { msg_send![service, status] };
    if status != 1 {
        return Err(format!("Ascry Host launch agent is not enabled (status {status})").into());
    }
    let old_service: *mut AnyObject = unsafe { msg_send![class, mainAppService] };
    if !old_service.is_null() {
        let old_status: isize = unsafe { msg_send![old_service, status] };
        if old_status == 1 || old_status == 2 {
            let result: Result<(), Retained<NSError>> =
                unsafe { msg_send![old_service, unregisterAndReturnError: _] };
            result.map_err(|error| error.localizedDescription().to_string())?;
        }
    }
    Ok(())
}

pub fn status() -> Result<&'static str, Box<dyn Error>> {
    let (_, service) = host_agent_service()?;
    let status: isize = unsafe { msg_send![service, status] };
    Ok(match status {
        0 => "not_registered",
        1 => "enabled",
        2 => "requires_approval",
        3 => "not_found",
        _ => "unknown",
    })
}

pub fn unregister() -> Result<(), Box<dyn Error>> {
    let (_, service) = host_agent_service()?;
    let status: isize = unsafe { msg_send![service, status] };
    if status == 0 {
        return Ok(());
    }
    let result: Result<(), Retained<NSError>> =
        unsafe { msg_send![service, unregisterAndReturnError: _] };
    result.map_err(|error| error.localizedDescription().to_string().into())
}

fn host_agent_service() -> Result<(&'static AnyClass, *mut AnyObject), Box<dyn Error>> {
    let class = AnyClass::get(c"SMAppService").ok_or("SMAppService requires macOS 13 or newer")?;
    let executable = std::env::current_exe()?;
    let app = executable
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .ok_or("Ascry Host executable is not in an app bundle")?;
    let plist = app.join("Contents/Library/LaunchAgents/dev.ascry.preview.host.agent.plist");
    if !plist.exists() {
        return Err("this Ascry Host app does not contain its supervised launch agent".into());
    }
    let name = NSString::from_str("dev.ascry.preview.host.agent.plist");
    let service: *mut AnyObject = unsafe { msg_send![class, agentServiceWithPlistName: &*name] };
    if service.is_null() {
        return Err("macOS did not provide the Ascry Host launch agent".into());
    }
    Ok((class, service))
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
