#![allow(
    unsafe_code,
    reason = "audited macOS process inspection and Service Management boundaries"
)]

use std::error::Error;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::Path;
use std::process::Command;

use objc2::msg_send;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2_foundation::{NSError, NSString};

#[link(name = "ServiceManagement", kind = "framework")]
unsafe extern "C" {}

#[link(name = "proc")]
unsafe extern "C" {
    fn proc_pidpath(pid: i32, buffer: *mut std::ffi::c_void, size: u32) -> i32;
}

/// Query the executable vnode, not argv[0], which launchd may make relative.
pub fn process_executable(pid: u32) -> Result<std::path::PathBuf, Box<dyn Error>> {
    use std::os::unix::ffi::OsStringExt as _;

    let pid = i32::try_from(pid)?;
    if pid <= 0 {
        return Err("host process ID must be positive".into());
    }
    // PROC_PIDPATHINFO_MAXSIZE from the macOS SDK (4 * MAXPATHLEN).
    let mut buffer = [0_u8; 4096];
    // SAFETY: the writable buffer remains live for the synchronous call and
    // its supplied size is exactly its allocation size.
    let length = unsafe { proc_pidpath(pid, buffer.as_mut_ptr().cast(), 4096) };
    if length <= 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let length = usize::try_from(length)?;
    let path = buffer
        .get(..length)
        .ok_or("invalid process executable length")?;
    Ok(std::ffi::OsString::from_vec(path.to_vec()).into())
}

pub fn register() -> Result<(), Box<dyn Error>> {
    if !supports_managed_agent()? {
        return register_legacy_agent();
    }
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
    if !supports_managed_agent()? {
        return Ok(if legacy_agent_running()? {
            "enabled"
        } else {
            "not_registered"
        });
    }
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
    if !supports_managed_agent()? {
        return unregister_legacy_agent();
    }
    let (_, service) = host_agent_service()?;
    let status: isize = unsafe { msg_send![service, status] };
    if status == 0 {
        return Ok(());
    }
    let result: Result<(), Retained<NSError>> =
        unsafe { msg_send![service, unregisterAndReturnError: _] };
    result.map_err(|error| error.localizedDescription().to_string().into())
}

const HOST_AGENT_LABEL: &str = "dev.ascry.preview.host.agent";

fn supports_managed_agent() -> Result<bool, Box<dyn Error>> {
    let output = Command::new("/usr/bin/sw_vers")
        .arg("-productVersion")
        .output()?;
    if !output.status.success() {
        return Err("could not determine macOS version".into());
    }
    let version = String::from_utf8(output.stdout)?;
    let major: u32 = version
        .trim()
        .split('.')
        .next()
        .ok_or("macOS version is empty")?
        .parse()?;
    Ok(major >= 13)
}

fn legacy_agent_path() -> Result<std::path::PathBuf, Box<dyn Error>> {
    let home = std::env::var_os("HOME").ok_or("HOME is not available")?;
    Ok(Path::new(&home)
        .join("Library/LaunchAgents")
        .join(format!("{HOST_AGENT_LABEL}.plist")))
}

fn legacy_agent_target() -> Result<String, Box<dyn Error>> {
    let output = Command::new("id").arg("-u").output()?;
    if !output.status.success() {
        return Err("could not determine macOS user id".into());
    }
    Ok(format!(
        "gui/{}/{}",
        String::from_utf8(output.stdout)?.trim(),
        HOST_AGENT_LABEL
    ))
}

fn legacy_agent_running() -> Result<bool, Box<dyn Error>> {
    Ok(Command::new("launchctl")
        .args(["print", &legacy_agent_target()?])
        .output()?
        .status
        .success())
}

fn register_legacy_agent() -> Result<(), Box<dyn Error>> {
    let path = legacy_agent_path()?;
    let executable = std::env::current_exe()?.canonicalize()?;
    let contents = render_legacy_agent(&executable)?;
    fs::create_dir_all(path.parent().ok_or("launch agent has no directory")?)?;
    if path.exists() {
        if fs::symlink_metadata(&path)?.file_type().is_symlink()
            || fs::read_to_string(&path)? != contents
        {
            return Err(format!("existing launch agent at {} differs", path.display()).into());
        }
    } else {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        file.write_all(contents.as_bytes())?;
        file.sync_all()?;
    }
    if !legacy_agent_running()? {
        let output = Command::new("launchctl")
            .args(["bootstrap", &legacy_agent_target()?])
            .arg(&path)
            .output()?;
        if !output.status.success() {
            return Err(format!(
                "could not bootstrap Ascry Host: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )
            .into());
        }
    }
    Ok(())
}

fn unregister_legacy_agent() -> Result<(), Box<dyn Error>> {
    let path = legacy_agent_path()?;
    if path.exists() {
        let executable = std::env::current_exe()?.canonicalize()?;
        let expected = render_legacy_agent(&executable)?;
        if fs::symlink_metadata(&path)?.file_type().is_symlink()
            || fs::read_to_string(&path)? != expected
        {
            return Err(format!("existing launch agent at {} differs", path.display()).into());
        }
    }
    if legacy_agent_running()? {
        let output = Command::new("launchctl")
            .args(["bootout", &legacy_agent_target()?])
            .output()?;
        if !output.status.success() {
            return Err(format!(
                "could not stop Ascry Host launch agent: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )
            .into());
        }
    }
    if path.exists() {
        fs::remove_file(path)?;
    }
    Ok(())
}

fn render_legacy_agent(executable: &Path) -> Result<String, Box<dyn Error>> {
    let path = executable
        .to_str()
        .ok_or("host executable path is not UTF-8")?;
    if path.chars().any(char::is_control) {
        return Err("host executable path contains a control character".into());
    }
    let path = path
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;");
    Ok(format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict><key>Label</key><string>{HOST_AGENT_LABEL}</string><key>ProgramArguments</key><array><string>{path}</string></array><key>RunAtLoad</key><true/><key>KeepAlive</key><true/></dict></plist>\n"
    ))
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

#[cfg(test)]
mod tests {
    use super::render_legacy_agent;
    use std::path::Path;

    #[test]
    fn process_executable_ignores_a_relative_argv_zero() {
        use std::os::unix::process::CommandExt as _;
        let mut child = std::process::Command::new("/bin/sleep")
            .arg0("Contents/MacOS/ascry-host")
            .arg("30")
            .spawn()
            .unwrap();
        let actual = super::process_executable(child.id());
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(actual.unwrap(), Path::new("/bin/sleep"));
        assert!(super::process_executable(0).is_err());
        assert!(super::process_executable(u32::MAX).is_err());
    }

    #[test]
    fn legacy_agent_quotes_its_executable_and_rejects_controls() {
        let plist =
            render_legacy_agent(Path::new("/Users/a&b/<host>'\"/ascry-host")).expect("valid path");
        assert!(plist.contains("/Users/a&amp;b/&lt;host&gt;&apos;&quot;/ascry-host"));
        assert!(render_legacy_agent(Path::new("/tmp/ascry\nhost")).is_err());
    }
}
