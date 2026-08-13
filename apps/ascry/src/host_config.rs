use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

pub struct HostConfig {
    pub identity_path: PathBuf,
    pub authorized_client: [u8; 32],
    pub bind_address: String,
    pub target_fps: u32,
    pub display: Option<String>,
}

pub fn load(path: &Path) -> Result<HostConfig, Box<dyn Error>> {
    let contents = fs::read_to_string(path)?;
    parse(&contents, path.parent().unwrap_or_else(|| Path::new(".")))
}

fn parse(contents: &str, base: &Path) -> Result<HostConfig, Box<dyn Error>> {
    let mut identity_path = None;
    let mut authorized_client = None;
    let mut bind_address = "127.0.0.1:4949".to_owned();
    let mut target_fps = 30;
    let mut display = None;
    for (index, raw_line) in contents.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = line
            .split_once('=')
            .ok_or_else(|| format!("host config line {} is missing '='", index + 1))?;
        let (key, value) = (key.trim(), value.trim());
        if value.is_empty() {
            return Err(format!("host config line {} has an empty value", index + 1).into());
        }
        match key {
            "identity" => {
                let candidate = PathBuf::from(value);
                identity_path = Some(if candidate.is_absolute() {
                    candidate
                } else {
                    base.join(candidate)
                });
            }
            "authorized_client" => authorized_client = Some(super::identity::parse_public(value)?),
            "bind" => value.clone_into(&mut bind_address),
            "target_fps" => target_fps = value.parse()?,
            "display" => display = Some(value.to_owned()),
            _ => return Err(format!("unknown host config key '{key}'").into()),
        }
    }
    if target_fps == 0 {
        return Err("target_fps must be greater than zero".into());
    }
    Ok(HostConfig {
        identity_path: identity_path.ok_or("host config requires identity")?,
        authorized_client: authorized_client.ok_or("host config requires authorized_client")?,
        bind_address,
        target_fps,
        display,
    })
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::parse;

    #[test]
    fn parses_service_configuration_and_relative_identity() {
        let key = "11".repeat(32);
        let config = parse(
            &format!(
                "identity = host.key\nauthorized_client = {key}\nbind = 0.0.0.0:4949\ntarget_fps = 60\ndisplay = :0\n"
            ),
            Path::new("/etc/ascry"),
        )
        .unwrap();
        assert_eq!(config.identity_path, Path::new("/etc/ascry/host.key"));
        assert_eq!(config.bind_address, "0.0.0.0:4949");
        assert_eq!(config.target_fps, 60);
        assert_eq!(config.display.as_deref(), Some(":0"));
    }

    #[test]
    fn rejects_unknown_keys_and_missing_authorization() {
        assert!(parse("identity=host.key\nunknown=true", Path::new(".")).is_err());
        assert!(parse("identity=host.key", Path::new(".")).is_err());
    }
}
