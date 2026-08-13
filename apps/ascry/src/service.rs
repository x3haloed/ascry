use std::error::Error;
#[cfg(any(target_os = "linux", target_os = "macos", test))]
use std::fs::{self, OpenOptions};
#[cfg(any(target_os = "linux", target_os = "macos", test))]
use std::io::Write as _;
use std::path::Path;
#[cfg(any(target_os = "linux", target_os = "macos", test))]
use std::path::PathBuf;

pub fn install(config_path: &Path) -> Result<(), Box<dyn Error>> {
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = config_path;
        return Err("unattended host installation is not implemented on this platform".into());
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let config_path = config_path.canonicalize()?;
        let _config = super::host_config::load(&config_path)?;
        let home = std::env::var_os("HOME").ok_or("HOME is not available")?;
        let home = PathBuf::from(home);
        let source_binary = std::env::current_exe()?.canonicalize()?;

        #[cfg(target_os = "linux")]
        let (binary_path, service_path, service_contents, activation) = {
            let binary = home.join(".local/bin/ascry");
            let service = home.join(".config/systemd/user/ascry-host.service");
            let contents = render_systemd(&binary, &config_path)?;
            (
                binary,
                service,
                contents,
                "Run: systemctl --user daemon-reload && systemctl --user enable --now ascry-host.service",
            )
        };

        #[cfg(target_os = "macos")]
        let (binary_path, service_path, service_contents, activation) = {
            let binary = home.join("Library/Application Support/Ascry/ascry");
            let service = home.join("Library/LaunchAgents/com.ascry.host.plist");
            let contents = render_launchd(&binary, &config_path)?;
            (
                binary,
                service,
                contents,
                "Log out and back in, or run: launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/com.ascry.host.plist",
            )
        };

        if binary_path.exists() || service_path.exists() {
            return Err(
                "an Ascry host installation already exists; no files were overwritten".into(),
            );
        }
        if let Some(parent) = binary_path.parent() {
            fs::create_dir_all(parent)?;
        }
        if let Some(parent) = service_path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(source_binary, &binary_path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&binary_path, fs::Permissions::from_mode(0o755))?;
        }
        let mut service_options = OpenOptions::new();
        service_options.write(true).create_new(true);
        let mut service_file = service_options.open(&service_path)?;
        service_file.write_all(service_contents.as_bytes())?;
        service_file.flush()?;
        println!("installed_binary: {}", binary_path.display());
        println!("installed_service: {}", service_path.display());
        println!("{activation}");
        Ok(())
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", test))]
fn path_text(path: &Path) -> Result<&str, Box<dyn Error>> {
    path.to_str()
        .ok_or_else(|| "service paths must be valid UTF-8".into())
}

#[cfg(any(target_os = "linux", test))]
fn render_systemd(binary: &Path, config: &Path) -> Result<String, Box<dyn Error>> {
    let binary = systemd_quote(path_text(binary)?)?;
    let config = systemd_quote(path_text(config)?)?;
    Ok(format!(
        "[Unit]\nDescription=Ascry personal remote desktop host\nAfter=graphical-session.target\n\n[Service]\nType=simple\nExecStart={binary} serve-config {config}\nRestart=on-failure\nRestartSec=3\n\n[Install]\nWantedBy=default.target\n"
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

#[cfg(any(target_os = "macos", test))]
fn render_launchd(binary: &Path, config: &Path) -> Result<String, Box<dyn Error>> {
    let binary = xml_escape(path_text(binary)?)?;
    let config = xml_escape(path_text(config)?)?;
    Ok(format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict>\n  <key>Label</key><string>com.ascry.host</string>\n  <key>ProgramArguments</key>\n  <array>\n    <string>{binary}</string>\n    <string>serve-config</string>\n    <string>{config}</string>\n  </array>\n  <key>RunAtLoad</key><true/>\n  <key>KeepAlive</key><true/>\n  <key>ProcessType</key><string>Interactive</string>\n</dict>\n</plist>\n"
    ))
}

#[cfg(any(target_os = "macos", test))]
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

#[cfg(test)]
mod tests {
    #[cfg(target_os = "macos")]
    use std::io::Write as _;
    use std::path::Path;
    #[cfg(target_os = "macos")]
    use std::process::{Command, Stdio};

    use super::{render_launchd, render_systemd};

    #[test]
    fn service_definitions_quote_paths_without_shells() {
        let binary = Path::new("/Users/Owner Name/Ascry & tools/ascry");
        let config = Path::new("/Users/Owner Name/.config/ascry/host.conf");
        let systemd = render_systemd(binary, config).unwrap();
        assert!(systemd.contains("ExecStart=\"/Users/Owner Name/Ascry & tools/ascry\""));
        let launchd = render_launchd(binary, config).unwrap();
        assert!(launchd.contains("Ascry &amp; tools/ascry"));
        assert!(!launchd.contains("/bin/sh"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn launchd_definition_is_a_valid_property_list() {
        let plist = render_launchd(
            Path::new("/Applications/Ascry/ascry"),
            Path::new("/Users/owner/.config/ascry/host.conf"),
        )
        .unwrap();
        let mut child = Command::new("plutil")
            .args(["-lint", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(plist.as_bytes())
            .unwrap();
        assert!(child.wait().unwrap().success());
    }
}
