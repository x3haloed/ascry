use std::error::Error;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows", test))]
use std::fs::{self, OpenOptions};
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows", test))]
use std::io::Write as _;
use std::path::Path;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows", test))]
use std::path::PathBuf;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
use std::process::Command;

pub fn upgrade_installed(restart_host: bool) -> Result<(), Box<dyn Error>> {
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = restart_host;
        return Err("installed application upgrades are not implemented on this platform".into());
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    {
        let source = std::env::current_exe()?.canonicalize()?;
        let destination = installed_binary_path()?;
        if !destination.exists() {
            return Err(format!(
                "Ascry is not installed at {}; run install-host or install-client first",
                destination.display()
            )
            .into());
        }
        if source == destination.canonicalize()? {
            return Err(
                "run upgrade-installed from the new Ascry binary, not the installed copy".into(),
            );
        }
        if restart_host {
            validate_installed_host()?;
        }
        let changed = if fs::read(&source)? == fs::read(&destination)? {
            false
        } else {
            let staged = staged_update_path(&destination)?;
            fs::copy(&source, &staged)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                fs::set_permissions(&staged, fs::Permissions::from_mode(0o755))?;
            }
            let probe = Command::new(&staged).arg("platform-probe").output();
            match probe {
                Ok(output) if output.status.success() => {}
                Ok(output) => {
                    let _ = fs::remove_file(&staged);
                    return Err(format!(
                        "staged Ascry probe failed with {}: {}",
                        output.status,
                        String::from_utf8_lossy(&output.stderr).trim()
                    )
                    .into());
                }
                Err(error) => {
                    let _ = fs::remove_file(&staged);
                    return Err(format!("could not run staged Ascry binary: {error}").into());
                }
            }
            #[cfg(target_os = "windows")]
            let windows_host_stopped = if restart_host {
                stop_windows_host();
                std::thread::sleep(std::time::Duration::from_millis(500));
                true
            } else {
                false
            };
            if let Err(error) = replace_atomically(&staged, &destination) {
                let _ = fs::remove_file(&staged);
                #[cfg(target_os = "windows")]
                if windows_host_stopped {
                    let _ = start_windows_host();
                }
                return Err(error);
            }
            true
        };
        println!("installed_binary: {}", destination.display());
        println!("binary_updated: {changed}");
        if restart_host {
            restart_installed_host()?;
            println!("host_restarted: true");
        } else {
            println!("host_restarted: false");
        }
        Ok(())
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn installed_binary_path() -> Result<PathBuf, Box<dyn Error>> {
    #[cfg(target_os = "linux")]
    {
        let home = PathBuf::from(std::env::var_os("HOME").ok_or("HOME is not available")?);
        Ok(home.join(".local/bin/ascry"))
    }
    #[cfg(target_os = "macos")]
    {
        let home = PathBuf::from(std::env::var_os("HOME").ok_or("HOME is not available")?);
        Ok(home.join("Library/Application Support/Ascry/ascry"))
    }
    #[cfg(target_os = "windows")]
    {
        let local_app_data =
            PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA is not available")?);
        Ok(local_app_data.join("Ascry").join("ascry.exe"))
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn staged_update_path(destination: &Path) -> Result<PathBuf, Box<dyn Error>> {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    #[cfg(target_os = "windows")]
    let file_name = format!(".ascry-update-{}-{nonce}.exe", std::process::id());
    #[cfg(not(target_os = "windows"))]
    let file_name = format!(".ascry-update-{}-{nonce}", std::process::id());
    Ok(destination
        .parent()
        .ok_or("installed binary has no parent directory")?
        .join(file_name))
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows", test))]
#[cfg_attr(
    target_os = "windows",
    allow(unsafe_code, reason = "audited atomic Win32 file replacement boundary")
)]
fn replace_atomically(staged: &Path, destination: &Path) -> Result<(), Box<dyn Error>> {
    #[cfg(not(target_os = "windows"))]
    {
        fs::rename(staged, destination)?;
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::ffi::OsStrExt as _;
        use windows::Win32::Storage::FileSystem::{
            MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
        };
        use windows::core::PCWSTR;

        let staged: Vec<_> = staged.as_os_str().encode_wide().chain(Some(0)).collect();
        let destination: Vec<_> = destination
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect();
        let mut last_error = None;
        for attempt in 0..20 {
            let result = unsafe {
                MoveFileExW(
                    PCWSTR(staged.as_ptr()),
                    PCWSTR(destination.as_ptr()),
                    MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
                )
            };
            match result {
                Ok(()) => return Ok(()),
                Err(error) => {
                    last_error = Some(error);
                    if attempt == 19 {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
        }
        Err(last_error
            .expect("the replacement loop attempted at least once")
            .into())
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn validate_installed_host() -> Result<(), Box<dyn Error>> {
    #[cfg(target_os = "linux")]
    run_checked(
        Command::new("systemctl").args(["--user", "status", "ascry-host.service"]),
        "find a running systemd user host; run install-host and activate the service first",
    )?;
    #[cfg(target_os = "macos")]
    {
        let _ = running_macos_host_agent()?;
    }
    #[cfg(target_os = "windows")]
    run_checked(
        Command::new("schtasks").args(["/Query", "/TN", "AscryHost"]),
        "find the AscryHost scheduled task; run install-host and register the task first",
    )?;
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn restart_installed_host() -> Result<(), Box<dyn Error>> {
    #[cfg(target_os = "linux")]
    run_checked(
        Command::new("systemctl").args(["--user", "restart", "ascry-host.service"]),
        "restart the systemd user host",
    )?;
    #[cfg(target_os = "macos")]
    {
        let home = PathBuf::from(std::env::var_os("HOME").ok_or("HOME is not available")?);
        let app = home.join("Applications/Ascry Host.app");
        if app
            .join("Contents/Library/LaunchAgents/dev.ascry.preview.host.agent.plist")
            .exists()
        {
            let uid = Command::new("id").arg("-u").output()?;
            if !uid.status.success() {
                return Err("could not determine the current macOS user id".into());
            }
            let target = format!(
                "gui/{}/dev.ascry.preview.host.agent",
                String::from_utf8(uid.stdout)?.trim()
            );
            run_checked(
                Command::new("launchctl").args(["kickstart", "-k", &target]),
                "restart the supervised macOS host agent",
            )?;
        } else {
            if let Ok(pid) = running_macos_host_agent() {
                run_checked(
                    Command::new("kill").args(["-TERM", &pid.to_string()]),
                    "stop the running macOS host agent",
                )?;
            }
            run_checked(
                Command::new("/usr/bin/open").arg("-n").arg(&app),
                "start the macOS host agent",
            )?;
        }
    }
    #[cfg(target_os = "windows")]
    {
        stop_windows_host();
        start_windows_host()?;
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn running_macos_host_agent() -> Result<u32, Box<dyn Error>> {
    let home = PathBuf::from(std::env::var_os("HOME").ok_or("HOME is not available")?);
    let root = home.join("Library/Application Support/Ascry");
    let pid: u32 = fs::read_to_string(root.join("host-agent.pid"))?
        .trim()
        .parse()?;
    let executable = home.join("Applications/Ascry Host.app/Contents/MacOS/ascry-host");
    let output = Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "command="])
        .output()?;
    if !output.status.success()
        || String::from_utf8(output.stdout)?.trim() != executable.as_os_str()
    {
        return Err("the recorded macOS host agent is not running".into());
    }
    Ok(pid)
}

pub fn prepare_host(config_path: &Path) -> Result<(), Box<dyn Error>> {
    #[cfg(target_os = "linux")]
    {
        let home = PathBuf::from(std::env::var_os("HOME").ok_or("HOME is not available")?);
        let binary = home.join(".local/bin/ascry");
        let service = home.join(".config/systemd/user/ascry-host.service");
        if !binary.exists() || !service.exists() {
            install(config_path)?;
        }
        run_checked(
            Command::new("systemctl").args(["--user", "daemon-reload"]),
            "reload systemd user services",
        )?;
        run_checked(
            Command::new("systemctl").args(["--user", "enable", "--now", "ascry-host.service"]),
            "enable and start the systemd user host",
        )?;
    }
    #[cfg(target_os = "macos")]
    {
        install(config_path)?;
    }
    #[cfg(target_os = "windows")]
    {
        let local_app_data =
            PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA is not available")?);
        let app_data =
            PathBuf::from(std::env::var_os("APPDATA").ok_or("APPDATA is not available")?);
        let binary = local_app_data.join("Ascry").join("ascry.exe");
        let service = app_data.join("Ascry").join("AscryHost.xml");
        if !binary.exists() || !service.exists() {
            install(config_path)?;
        }
        if !Command::new("schtasks")
            .args(["/Query", "/TN", "AscryHost"])
            .status()?
            .success()
        {
            run_checked(
                Command::new("schtasks")
                    .args(["/Create", "/TN", "AscryHost", "/XML"])
                    .arg(&service),
                "register the AscryHost scheduled task",
            )?;
        }
    }
    restart_installed_host()
}

#[cfg(target_os = "macos")]
pub fn launch_macos_host_setup() -> Result<(), Box<dyn Error>> {
    let executable = std::env::current_exe()?.canonicalize()?;
    if executable.file_name().and_then(|name| name.to_str()) == Some("ascry-host") {
        return Ok(());
    }
    let app = macos_app_bundle(&executable)?;
    let bundled_host = app.join("Contents/Resources/Ascry Host.app");
    if !bundled_host.exists() {
        return Err("this Ascry build does not contain the macOS host agent".into());
    }
    let home = PathBuf::from(std::env::var_os("HOME").ok_or("HOME is not available")?);
    let installed_host = home.join("Applications/Ascry Host.app");
    if !installed_host.exists() {
        if let Some(parent) = installed_host.parent() {
            fs::create_dir_all(parent)?;
        }
        run_checked(
            Command::new("/usr/bin/ditto")
                .arg(&bundled_host)
                .arg(&installed_host),
            "install the stable macOS host agent",
        )?;
    }
    run_checked(
        Command::new("/usr/bin/open")
            .arg("-n")
            .arg(&installed_host)
            .args(["--args", "gui"]),
        "open Ascry Host permission setup",
    )?;
    Ok(())
}

pub fn reload_host_authorization() -> Result<(), Box<dyn Error>> {
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    return restart_installed_host();
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    Err("host restart is not implemented on this platform".into())
}

#[cfg(target_os = "windows")]
fn stop_windows_host() {
    let _ = Command::new("schtasks")
        .args(["/End", "/TN", "AscryHost"])
        .output();
}

#[cfg(target_os = "windows")]
fn start_windows_host() -> Result<(), Box<dyn Error>> {
    run_checked(
        Command::new("schtasks").args(["/Run", "/TN", "AscryHost"]),
        "start the Task Scheduler host",
    )
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn run_checked(command: &mut Command, operation: &str) -> Result<(), Box<dyn Error>> {
    let output = command.output()?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "could not {operation}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )
        .into())
    }
}

pub fn install_client(config_path: &Path, name: &str) -> Result<(), Box<dyn Error>> {
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = (config_path, name);
        return Err("client installation is not implemented on this platform".into());
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    {
        validate_launcher_name(name)?;
        let config_path = config_path.canonicalize()?;
        let _config = super::client_config::load(&config_path)?;
        let source_binary = std::env::current_exe()?.canonicalize()?;

        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let home = PathBuf::from(std::env::var_os("HOME").ok_or("HOME is not available")?);

        #[cfg(target_os = "linux")]
        let (binary_path, launcher_path, launcher_contents) = {
            let binary = home.join(".local/bin/ascry");
            let launcher = home
                .join(".local/share/applications")
                .join(format!("ascry-{}.desktop", launcher_slug(name)));
            let contents = render_desktop_launcher(&binary, &config_path, name)?;
            (binary, launcher, contents)
        };

        #[cfg(target_os = "macos")]
        let (binary_path, launcher_path, launcher_contents) = {
            let binary = home.join("Library/Application Support/Ascry/ascry");
            let launcher = home
                .join("Applications")
                .join(format!("Ascry {name}.command"));
            let contents = render_command_launcher(&binary, &config_path)?;
            (binary, launcher, contents)
        };

        #[cfg(target_os = "windows")]
        let (binary_path, launcher_path, launcher_contents) = {
            let local_app_data = PathBuf::from(
                std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA is not available")?,
            );
            let user_profile = PathBuf::from(
                std::env::var_os("USERPROFILE").ok_or("USERPROFILE is not available")?,
            );
            let binary = local_app_data.join("Ascry").join("ascry.exe");
            let launcher = user_profile
                .join("Desktop")
                .join(format!("Ascry {name}.cmd"));
            let contents = render_cmd_launcher(&binary, &config_path)?;
            (binary, launcher, contents)
        };

        if launcher_path.exists() {
            return Err(format!(
                "an Ascry client launcher already exists at {}; no files were overwritten",
                launcher_path.display()
            )
            .into());
        }
        install_or_reuse_binary(&source_binary, &binary_path)?;
        write_new_file(&launcher_path, launcher_contents.as_bytes())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&launcher_path, fs::Permissions::from_mode(0o755))?;
        }
        println!("installed_binary: {}", binary_path.display());
        println!("installed_launcher: {}", launcher_path.display());
        Ok(())
    }
}

pub fn install(config_path: &Path) -> Result<(), Box<dyn Error>> {
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = config_path;
        return Err("unattended host installation is not implemented on this platform".into());
    }

    #[cfg(target_os = "macos")]
    {
        let config_path = config_path.canonicalize()?;
        let _config = super::host_config::load(&config_path)?;
        let binary = std::env::current_exe()?.canonicalize()?;
        let _app = macos_app_bundle(&binary)?;
        if binary.file_name().and_then(|name| name.to_str()) == Some("ascry-host") {
            crate::macos_login::register()?;
        } else {
            let home = PathBuf::from(std::env::var_os("HOME").ok_or("HOME is not available")?);
            let host = home.join("Applications/Ascry Host.app/Contents/MacOS/ascry-host");
            run_checked(
                Command::new(host).arg("register-login-item"),
                "register the installed Ascry Host launch agent",
            )?;
        }
        retire_legacy_macos_launch_agent()?;
        println!("installed_binary: {}", binary.display());
        println!("installed_service: macOS supervised LaunchAgent");
        println!("Ascry Host will start at login and restart after failure");
        Ok(())
    }

    #[cfg(any(target_os = "linux", target_os = "windows"))]
    {
        let config_path = config_path.canonicalize()?;
        let config = super::host_config::load(&config_path)?;
        #[cfg(target_os = "windows")]
        let _ = &config;
        #[cfg(target_os = "linux")]
        let home = std::env::var_os("HOME").ok_or("HOME is not available")?;
        #[cfg(target_os = "linux")]
        let home = PathBuf::from(home);
        let source_binary = std::env::current_exe()?.canonicalize()?;

        #[cfg(target_os = "linux")]
        let (binary_path, service_path, service_contents, activation) = {
            let binary = home.join(".local/bin/ascry");
            let service = home.join(".config/systemd/user/ascry-host.service");
            let contents = render_systemd(&binary, &config_path, config.display.as_deref())?;
            (
                binary,
                service,
                contents,
                "Run: systemctl --user daemon-reload && systemctl --user enable --now ascry-host.service".to_owned(),
            )
        };

        #[cfg(target_os = "windows")]
        let (binary_path, service_path, service_contents, activation) = {
            let local_app_data = PathBuf::from(
                std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA is not available")?,
            );
            let app_data =
                PathBuf::from(std::env::var_os("APPDATA").ok_or("APPDATA is not available")?);
            let username = std::env::var("USERNAME").map_err(|_| "USERNAME is not available")?;
            let principal = match std::env::var("COMPUTERNAME") {
                Ok(computer) if !computer.is_empty() => format!(r"{computer}\{username}"),
                _ => username,
            };
            let binary = local_app_data.join("Ascry").join("ascry.exe");
            let service = app_data.join("Ascry").join("AscryHost.xml");
            let contents = render_task_scheduler(&binary, &config_path, &principal)?;
            let activation = format!(
                "Run: schtasks /Create /TN AscryHost /XML \"{}\"",
                service.display()
            );
            (binary, service, contents, activation)
        };

        install_or_update_host_binary(&source_binary, &binary_path)?;
        write_or_update_file(&service_path, service_contents.as_bytes())?;
        println!("installed_binary: {}", binary_path.display());
        println!("installed_service: {}", service_path.display());
        println!("{activation}");
        Ok(())
    }
}

#[cfg(target_os = "macos")]
fn retire_legacy_macos_launch_agent() -> Result<(), Box<dyn Error>> {
    let uid = Command::new("id").arg("-u").output()?;
    if !uid.status.success() {
        return Err("could not determine the current macOS user id".into());
    }
    let uid = String::from_utf8(uid.stdout)?;
    let target = format!("gui/{}/com.ascry.host", uid.trim());
    let _ = Command::new("launchctl")
        .args(["bootout", &target])
        .output();
    let home = PathBuf::from(std::env::var_os("HOME").ok_or("HOME is not available")?);
    let legacy = home.join("Library/LaunchAgents/com.ascry.host.plist");
    if legacy.exists() {
        fs::remove_file(legacy)?;
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "windows", test))]
fn install_or_update_host_binary(source: &Path, destination: &Path) -> Result<(), Box<dyn Error>> {
    if !destination.exists() {
        return install_or_reuse_binary(source, destination);
    }
    if fs::read(source)? == fs::read(destination)? {
        return Ok(());
    }
    let staged = staged_update_path(destination)?;
    fs::copy(source, &staged)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o755))?;
    }
    if let Err(error) = replace_atomically(&staged, destination) {
        let _ = fs::remove_file(staged);
        return Err(error);
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn install_or_reuse_binary(source: &Path, destination: &Path) -> Result<(), Box<dyn Error>> {
    if destination.exists() {
        if fs::read(source)? == fs::read(destination)? {
            return Ok(());
        }
        return Err(format!(
            "a different Ascry binary is already installed at {}; no file was overwritten",
            destination.display()
        )
        .into());
    }
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::copy(source, destination)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(destination, fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn write_new_file(path: &Path, contents: &[u8]) -> Result<(), Box<dyn Error>> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    let mut file = options.open(path)?;
    file.write_all(contents)?;
    file.flush()?;
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
fn write_or_update_file(path: &Path, contents: &[u8]) -> Result<(), Box<dyn Error>> {
    if !path.exists() {
        return write_new_file(path, contents);
    }
    if fs::read(path)? == contents {
        return Ok(());
    }
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let staged = path.with_file_name(format!(
        ".{}.update-{}-{nonce}",
        path.file_name()
            .and_then(|name| name.to_str())
            .ok_or("service definition has no UTF-8 file name")?,
        std::process::id()
    ));
    write_new_file(&staged, contents)?;
    if let Err(error) = replace_atomically(&staged, path) {
        let _ = fs::remove_file(staged);
        return Err(error);
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows", test))]
fn validate_launcher_name(name: &str) -> Result<(), Box<dyn Error>> {
    if name.is_empty()
        || name.len() > 64
        || !name
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || " -_".contains(character))
    {
        return Err("launcher name must be 1-64 ASCII letters, digits, spaces, '-' or '_'".into());
    }
    Ok(())
}

#[cfg(any(target_os = "linux", test))]
fn launcher_slug(name: &str) -> String {
    name.chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect()
}

#[cfg(any(target_os = "linux", test))]
fn render_desktop_launcher(
    binary: &Path,
    config: &Path,
    name: &str,
) -> Result<String, Box<dyn Error>> {
    validate_launcher_name(name)?;
    Ok(format!(
        "[Desktop Entry]\nType=Application\nName=Ascry {name}\nComment=Connect to {name} with Ascry\nExec={} connect {}\nTerminal=false\nCategories=Network;RemoteAccess;\n",
        desktop_quote(path_text(binary)?)?,
        desktop_quote(path_text(config)?)?,
    ))
}

#[cfg(any(target_os = "linux", test))]
fn desktop_quote(value: &str) -> Result<String, Box<dyn Error>> {
    if value.contains(['\n', '\r', '\0']) {
        return Err("desktop launcher paths cannot contain control characters".into());
    }
    let escaped = value
        .replace('\\', "\\\\")
        .replace('`', "\\`")
        .replace('$', "\\$")
        .replace('"', "\\\"");
    Ok(format!("\"{escaped}\""))
}

#[cfg(any(target_os = "macos", test))]
fn render_command_launcher(binary: &Path, config: &Path) -> Result<String, Box<dyn Error>> {
    Ok(format!(
        "#!/bin/sh\nexec {} connect {}\n",
        shell_quote(path_text(binary)?)?,
        shell_quote(path_text(config)?)?,
    ))
}

#[cfg(any(target_os = "macos", test))]
fn shell_quote(value: &str) -> Result<String, Box<dyn Error>> {
    if value.contains(['\n', '\r', '\0']) {
        return Err("launcher paths cannot contain control characters".into());
    }
    Ok(format!("'{}'", value.replace('\'', "'\\''")))
}

#[cfg(any(target_os = "windows", test))]
fn render_cmd_launcher(binary: &Path, config: &Path) -> Result<String, Box<dyn Error>> {
    let binary = windows_task_path(binary)?;
    let config = windows_task_path(config)?;
    if [binary, config]
        .iter()
        .any(|value| value.contains(['\n', '\r', '"', '%']))
    {
        return Err("Windows launcher paths cannot contain newlines, quotes, or '%'".into());
    }
    Ok(format!(
        "@echo off\r\nstart \"\" \"{binary}\" connect \"{config}\"\r\n"
    ))
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows", test))]
fn path_text(path: &Path) -> Result<&str, Box<dyn Error>> {
    path.to_str()
        .ok_or_else(|| "service paths must be valid UTF-8".into())
}

#[cfg(any(target_os = "linux", test))]
fn render_systemd(
    binary: &Path,
    config: &Path,
    display: Option<&str>,
) -> Result<String, Box<dyn Error>> {
    let environment = match display {
        Some(display) => format!(
            "Environment={}\n",
            systemd_quote(&format!("DISPLAY={display}"))?
        ),
        None => String::new(),
    };
    let binary = systemd_quote(path_text(binary)?)?;
    let config = systemd_quote(path_text(config)?)?;
    Ok(format!(
        "[Unit]\nDescription=Ascry personal remote desktop host\nAfter=graphical-session.target\n\n[Service]\nType=simple\n{environment}ExecStart={binary} serve-config {config}\nRestart=on-failure\nRestartSec=3\n\n[Install]\nWantedBy=default.target\n"
    ))
}

#[cfg(any(target_os = "linux", test))]
fn systemd_quote(value: &str) -> Result<String, Box<dyn Error>> {
    if value.contains(['\n', '\r', '\0']) {
        return Err("service paths cannot contain control characters".into());
    }
    Ok(format!(
        "\"{}\"",
        value.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}

#[cfg(target_os = "macos")]
fn macos_app_bundle(binary: &Path) -> Result<&Path, Box<dyn Error>> {
    let macos = binary.parent().ok_or("macOS executable has no parent")?;
    let contents = macos
        .parent()
        .ok_or("macOS executable is not inside Contents")?;
    let app = contents
        .parent()
        .ok_or("macOS executable is not inside an app bundle")?;
    if macos.file_name().and_then(|name| name.to_str()) != Some("MacOS")
        || contents.file_name().and_then(|name| name.to_str()) != Some("Contents")
        || app.extension().and_then(|extension| extension.to_str()) != Some("app")
    {
        return Err("on macOS, install-host must be run from an Ascry .app bundle".into());
    }
    Ok(app)
}

#[cfg(any(target_os = "windows", test))]
fn xml_escape(value: &str) -> Result<String, Box<dyn Error>> {
    if value.contains(['\0']) {
        return Err("service paths cannot contain NUL".into());
    }
    Ok(value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;"))
}

#[cfg(any(target_os = "windows", test))]
fn render_task_scheduler(
    binary: &Path,
    config: &Path,
    principal: &str,
) -> Result<String, Box<dyn Error>> {
    let binary = xml_escape(windows_task_path(binary)?)?;
    let principal = xml_escape(principal)?;
    let config = windows_task_path(config)?;
    if config.contains(['\n', '\r', '"']) {
        return Err("the Windows host config path cannot contain newlines or quotes".into());
    }
    let arguments = xml_escape(&format!("serve-config \"{config}\""))?;
    Ok(format!(
        "<?xml version=\"1.0\"?>\n<Task version=\"1.4\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\n  <Triggers><RegistrationTrigger><Repetition><Interval>PT1M</Interval><StopAtDurationEnd>false</StopAtDurationEnd></Repetition><Enabled>true</Enabled></RegistrationTrigger><LogonTrigger><Repetition><Interval>PT1M</Interval><StopAtDurationEnd>false</StopAtDurationEnd></Repetition><Enabled>true</Enabled></LogonTrigger></Triggers>\n  <Principals><Principal id=\"Author\"><UserId>{principal}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal></Principals>\n  <Settings>\n    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>\n    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\n    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>\n    <AllowHardTerminate>true</AllowHardTerminate>\n    <StartWhenAvailable>true</StartWhenAvailable>\n    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>\n    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>\n    <RestartOnFailure><Interval>PT1M</Interval><Count>999</Count></RestartOnFailure>\n  </Settings>\n  <Actions Context=\"Author\"><Exec><Command>{binary}</Command><Arguments>{arguments}</Arguments></Exec></Actions>\n</Task>\n"
    ))
}

#[cfg(any(target_os = "windows", test))]
fn windows_task_path(path: &Path) -> Result<&str, Box<dyn Error>> {
    let path = path_text(path)?;
    Ok(path.strip_prefix(r"\\?\").unwrap_or(path))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use super::{
        install_or_update_host_binary, launcher_slug, render_cmd_launcher, render_command_launcher,
        render_desktop_launcher, render_systemd, render_task_scheduler, replace_atomically,
        validate_launcher_name,
    };

    #[test]
    fn partial_host_install_replaces_a_stale_binary() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "ascry-partial-install-test-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(&directory).unwrap();
        let source = directory.join("new-ascry");
        let destination = directory.join("installed-ascry");
        fs::write(&source, b"new complete binary").unwrap();
        fs::write(&destination, b"stale binary").unwrap();

        install_or_update_host_binary(&source, &destination).unwrap();

        assert_eq!(fs::read(&destination).unwrap(), b"new complete binary");
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn atomic_replacement_moves_a_complete_staged_file_over_the_destination() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "ascry-atomic-replace-test-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(&directory).unwrap();
        let destination = directory.join("ascry-installed");
        let staged = directory.join("ascry-staged");
        fs::write(&destination, b"old complete binary").unwrap();
        fs::write(&staged, b"new complete binary").unwrap();
        replace_atomically(&staged, &destination).unwrap();
        assert_eq!(fs::read(&destination).unwrap(), b"new complete binary");
        assert!(!staged.exists());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn client_launchers_quote_profile_paths_without_shell_interpolation() {
        let binary = Path::new("/Users/Owner Name/Applications/Ascry/ascry");
        let config = Path::new("/Users/Owner Name/Ascry profiles/Home's PC/client.conf");

        let command = render_command_launcher(binary, config).unwrap();
        assert!(command.starts_with("#!/bin/sh\nexec "));
        assert!(command.contains("Home'\\''s PC/client.conf'"));

        let desktop = render_desktop_launcher(binary, config, "Home PC").unwrap();
        assert!(desktop.contains("Name=Ascry Home PC"));
        assert!(desktop.contains("Exec=\"/Users/Owner Name/Applications/Ascry/ascry\""));
        assert!(desktop.contains("Terminal=false"));

        let windows = render_cmd_launcher(
            Path::new(r"C:\Users\Owner Name\AppData\Local\Ascry\ascry.exe"),
            Path::new(r"C:\Users\Owner Name\Ascry profiles\Home PC\client.conf"),
        )
        .unwrap();
        assert!(windows.starts_with("@echo off\r\nstart \"\" "));
        assert!(windows.contains(" connect \"C:\\Users\\Owner Name"));
    }

    #[test]
    fn launcher_names_and_dangerous_windows_paths_are_rejected() {
        assert!(validate_launcher_name("Home PC_2").is_ok());
        assert_eq!(launcher_slug("Home PC_2"), "home-pc-2");
        assert!(validate_launcher_name("").is_err());
        assert!(validate_launcher_name("../../other").is_err());
        assert!(validate_launcher_name("Home\nPC").is_err());
        assert!(
            render_cmd_launcher(
                Path::new(r"C:\Users\%USERNAME%\ascry.exe"),
                Path::new(r"C:\Ascry\client.conf"),
            )
            .is_err()
        );
    }

    #[test]
    fn service_definitions_quote_paths_without_shells() {
        let binary = Path::new("/Users/Owner Name/Ascry & tools.app/Contents/MacOS/ascry");
        let config = Path::new("/Users/Owner Name/.config/ascry/host.conf");
        let systemd = render_systemd(binary, config, Some(":7")).unwrap();
        assert!(systemd.contains("Environment=\"DISPLAY=:7\"\n"));
        assert!(
            systemd
                .contains("ExecStart=\"/Users/Owner Name/Ascry & tools.app/Contents/MacOS/ascry\"")
        );
    }

    #[test]
    fn windows_task_runs_in_the_interactive_session_without_elevation() {
        let task = render_task_scheduler(
            Path::new(r"C:\Users\Owner Name\AppData\Local\Ascry\ascry.exe"),
            Path::new(r"\\?\C:\Users\Owner Name\Ascry & private\host.conf"),
            r"DESKTOP-ONE\Owner Name",
        )
        .unwrap();
        assert!(task.starts_with("<?xml version=\"1.0\"?>"));
        assert!(!task.contains(r"\\?\"));
        assert!(task.contains(r"<UserId>DESKTOP-ONE\Owner Name</UserId>"));
        assert!(task.contains("<LogonType>InteractiveToken</LogonType>"));
        assert!(task.contains("<RunLevel>LeastPrivilege</RunLevel>"));
        assert!(task.contains("<Repetition><Interval>PT1M</Interval>"));
        assert!(task.contains("<RegistrationTrigger>"));
        assert!(task.contains("<MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>"));
        assert!(task.contains(
            "serve-config &quot;C:\\Users\\Owner Name\\Ascry &amp; private\\host.conf&quot;"
        ));
        assert!(!task.contains("<UserId>SYSTEM</UserId>"));
        assert!(!task.contains("<Password>"));
    }
}
