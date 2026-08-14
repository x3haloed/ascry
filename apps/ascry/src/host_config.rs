use std::error::Error;
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};

use ascry_protocol::MediaMode;

pub struct HostConfig {
    pub identity_path: PathBuf,
    pub log_path: Option<PathBuf>,
    pub authorized_clients: Vec<AuthorizedClient>,
    pub bind_address: String,
    pub target_fps: u32,
    pub display: Option<String>,
    pub media_mode: MediaMode,
    pub startup_capture_conversion_frames: Option<u16>,
}

pub struct AuthorizedClient {
    pub name: String,
    pub key: [u8; 32],
}

pub fn load(path: &Path) -> Result<HostConfig, Box<dyn Error>> {
    let contents = fs::read_to_string(path)?;
    parse(&contents, path.parent().unwrap_or_else(|| Path::new(".")))
}

pub fn create(
    path: &Path,
    client_name: &str,
    client_key: &[u8; 32],
) -> Result<ascry_session::StaticIdentity, Box<dyn Error>> {
    if path.exists() {
        return Err(format!("host configuration already exists: {}", path.display()).into());
    }
    let directory = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(directory)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(directory, fs::Permissions::from_mode(0o700))?;
    }
    let identity_path = directory.join("host.key");
    if identity_path.exists() {
        return Err(format!("host identity already exists: {}", identity_path.display()).into());
    }
    let key = super::identity::encode_key(client_key);
    let contents = format!(
        "# Ascry personal host configuration\nidentity = host.key\nlog = host.log\nauthorized_client = {client_name} {key}\nbind = 127.0.0.1:4949\ntarget_fps = 30\n{}",
        if cfg!(target_os = "linux") {
            "display = :0\n"
        } else {
            ""
        },
    );
    parse(&contents, directory)?;
    let identity = super::identity::create(&identity_path)?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(contents.as_bytes())?;
    file.flush()?;
    Ok(identity)
}

pub fn create_unpaired(path: &Path) -> Result<ascry_session::StaticIdentity, Box<dyn Error>> {
    if path.exists() {
        return Err(format!("host configuration already exists: {}", path.display()).into());
    }
    let directory = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(directory)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700))?;
    }
    let identity_path = directory.join("host.key");
    if identity_path.exists() {
        return Err(format!("host identity already exists: {}", identity_path.display()).into());
    }
    let contents = format!(
        "# Ascry personal host configuration\nidentity = host.key\nlog = host.log\nbind = 0.0.0.0:4949\ntarget_fps = 30\n{}",
        if cfg!(target_os = "linux") {
            "display = :0\n"
        } else {
            ""
        },
    );
    parse(&contents, directory)?;
    let identity = super::identity::create(&identity_path)?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(contents.as_bytes())?;
    file.flush()?;
    Ok(identity)
}

pub fn authorize_client(
    path: &Path,
    client_name: &str,
    client_key: &[u8; 32],
) -> Result<(), Box<dyn Error>> {
    let current = load(path)?;
    if client_name.is_empty()
        || client_name.contains(['=', '\r', '\n'])
        || client_name.contains(char::is_whitespace)
    {
        return Err("authorized client names must be one non-empty token without '='".into());
    }
    if current
        .authorized_clients
        .iter()
        .any(|client| client.name == client_name || client.key == *client_key)
    {
        return Err("client name or public key is already authorized".into());
    }
    let mut contents = fs::read_to_string(path)?;
    if !contents.ends_with('\n') {
        contents.push('\n');
    }
    writeln!(
        contents,
        "authorized_client = {client_name} {}",
        super::identity::encode_key(client_key)
    )?;
    parse(&contents, path.parent().unwrap_or_else(|| Path::new(".")))?;
    write_replacement(path, &contents)
}

pub fn revoke_client(path: &Path, client_name: &str) -> Result<(), Box<dyn Error>> {
    let contents = fs::read_to_string(path)?;
    let mut removed = 0;
    let mut replacement = String::new();
    for raw_line in contents.lines() {
        let line = raw_line.strip_prefix('\u{feff}').unwrap_or(raw_line).trim();
        let is_target = line
            .split_once('=')
            .filter(|(key, _)| key.trim() == "authorized_client")
            .and_then(|(_, value)| value.trim().split_once(char::is_whitespace))
            .is_some_and(|(name, _)| name == client_name);
        if is_target {
            removed += 1;
        } else {
            writeln!(replacement, "{raw_line}")?;
        }
    }
    if removed == 0 {
        return Err(format!("authorized client '{client_name}' was not found").into());
    }
    parse(
        &replacement,
        path.parent().unwrap_or_else(|| Path::new(".")),
    )?;
    write_replacement(path, &replacement)
}

fn write_replacement(path: &Path, contents: &str) -> Result<(), Box<dyn Error>> {
    let temporary = path.with_extension(format!(
        "pairing-{}-{}.tmp",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let result = (|| -> Result<(), Box<dyn Error>> {
        let mut file = options.open(&temporary)?;
        file.write_all(contents.as_bytes())?;
        file.flush()?;
        replace_config(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

#[cfg_attr(
    target_os = "windows",
    allow(
        unsafe_code,
        reason = "audited atomic Win32 config replacement boundary"
    )
)]
fn replace_config(source: &Path, destination: &Path) -> Result<(), Box<dyn Error>> {
    #[cfg(not(target_os = "windows"))]
    fs::rename(source, destination)?;
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::ffi::OsStrExt as _;
        use windows::Win32::Storage::FileSystem::{
            MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
        };
        use windows::core::PCWSTR;
        let source: Vec<_> = source.as_os_str().encode_wide().chain(Some(0)).collect();
        let destination: Vec<_> = destination
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect();
        unsafe {
            MoveFileExW(
                PCWSTR(source.as_ptr()),
                PCWSTR(destination.as_ptr()),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )?;
        }
    }
    Ok(())
}

fn parse(contents: &str, base: &Path) -> Result<HostConfig, Box<dyn Error>> {
    let mut identity_path = None;
    let mut log_path = None;
    let mut authorized_clients: Vec<AuthorizedClient> = Vec::new();
    let mut bind_address = "127.0.0.1:4949".to_owned();
    let mut target_fps = 30;
    let mut display = None;
    let mut media_mode = MediaMode::AdaptiveQoi;
    let mut startup_capture_conversion_frames = None;
    for (index, raw_line) in contents.lines().enumerate() {
        let line = raw_line.strip_prefix('\u{feff}').unwrap_or(raw_line).trim();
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
            "log" => {
                let candidate = PathBuf::from(value);
                log_path = Some(if candidate.is_absolute() {
                    candidate
                } else {
                    base.join(candidate)
                });
            }
            "authorized_client" => {
                let (name, key) = value
                    .split_once(char::is_whitespace)
                    .ok_or("authorized_client requires a device name followed by its public key")?;
                let name = name.trim();
                let key = key.trim();
                if name.is_empty() || name.contains('=') {
                    return Err(
                        "authorized client names must be non-empty and cannot contain '='".into(),
                    );
                }
                if authorized_clients.iter().any(|client| client.name == name) {
                    return Err(format!("duplicate authorized client name '{name}'").into());
                }
                let key = super::identity::parse_public(key)?;
                if authorized_clients.iter().any(|client| client.key == key) {
                    return Err("duplicate authorized client public key".into());
                }
                authorized_clients.push(AuthorizedClient {
                    name: name.to_owned(),
                    key,
                });
            }
            "bind" => value.clone_into(&mut bind_address),
            "target_fps" => target_fps = value.parse()?,
            "display" => display = Some(value.to_owned()),
            "media" => {
                media_mode = match value {
                    "adaptive-qoi" => MediaMode::AdaptiveQoi,
                    "h264" => MediaMode::H264,
                    _ => return Err("host media must be adaptive-qoi or h264".into()),
                };
            }
            "startup_capture_conversion_frames" => {
                let frames: u16 = value.parse()?;
                if frames == 0 || frames > 10_000 {
                    return Err(
                        "startup_capture_conversion_frames must be between 1 and 10000".into(),
                    );
                }
                startup_capture_conversion_frames = Some(frames);
            }
            _ => return Err(format!("unknown host config key '{key}'").into()),
        }
    }
    if target_fps == 0 {
        return Err("target_fps must be greater than zero".into());
    }
    Ok(HostConfig {
        identity_path: identity_path.ok_or("host config requires identity")?,
        log_path,
        authorized_clients,
        bind_address,
        target_fps,
        display,
        media_mode,
        startup_capture_conversion_frames,
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use super::{create, create_unpaired, parse};

    #[test]
    fn parses_service_configuration_and_relative_identity() {
        let key = "11".repeat(32);
        let config = parse(
            &format!(
                "identity = host.key\nlog = logs/host.log\nauthorized_client = macbook {key}\nauthorized_client = travel-laptop {}\nbind = 0.0.0.0:4949\ntarget_fps = 60\ndisplay = :0\nmedia = h264\nstartup_capture_conversion_frames = 120\n",
                "22".repeat(32),
            ),
            Path::new("/etc/ascry"),
        )
        .unwrap();
        assert_eq!(config.identity_path, Path::new("/etc/ascry/host.key"));
        assert_eq!(
            config.log_path.as_deref(),
            Some(Path::new("/etc/ascry/logs/host.log"))
        );
        assert_eq!(config.bind_address, "0.0.0.0:4949");
        assert_eq!(config.target_fps, 60);
        assert_eq!(config.display.as_deref(), Some(":0"));
        assert_eq!(config.authorized_clients.len(), 2);
        assert_eq!(config.authorized_clients[0].name, "macbook");
        assert_eq!(config.media_mode, ascry_protocol::MediaMode::H264);
        assert_eq!(config.startup_capture_conversion_frames, Some(120));
    }

    #[test]
    fn rejects_unknown_keys_and_accepts_deny_all_authorization() {
        assert!(parse("identity=host.key\nunknown=true", Path::new(".")).is_err());
        assert!(
            parse("identity=host.key", Path::new("."))
                .unwrap()
                .authorized_clients
                .is_empty()
        );
    }

    #[test]
    fn accepts_a_utf8_byte_order_mark_written_by_windows_tools() {
        let key = "11".repeat(32);
        let config = parse(
            &format!("\u{feff}identity=host.key\nauthorized_client=owner {key}"),
            Path::new("."),
        )
        .unwrap();
        assert_eq!(config.authorized_clients[0].name, "owner");
    }

    #[test]
    fn rejects_duplicate_client_names_and_keys() {
        let key = "11".repeat(32);
        assert!(
            parse(
                &format!(
                    "identity=host.key\nauthorized_client=one {key}\nauthorized_client=one {}",
                    "22".repeat(32)
                ),
                Path::new("."),
            )
            .is_err()
        );
        assert!(
            parse(
                &format!(
                    "identity=host.key\nauthorized_client=one {key}\nauthorized_client=two {key}"
                ),
                Path::new("."),
            )
            .is_err()
        );
    }

    #[test]
    fn creates_a_reloadable_non_overwriting_host() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "ascry-host-config-test-{}-{}",
            std::process::id(),
            nonce,
        ));
        let _ = fs::remove_dir_all(&directory);
        let path = directory.join("host.conf");
        let identity = create(&path, "owner-laptop", &[0x33; 32]).unwrap();
        let loaded = super::load(&path).unwrap();
        assert_eq!(loaded.authorized_clients[0].name, "owner-laptop");
        assert_eq!(loaded.authorized_clients[0].key, [0x33; 32]);
        assert_eq!(
            crate::identity::load(&loaded.identity_path)
                .unwrap()
                .public_key(),
            identity.public_key()
        );
        assert!(create(&path, "other", &[0x44; 32]).is_err());
        super::authorize_client(&path, "travel-laptop", &[0x44; 32]).unwrap();
        let loaded = super::load(&path).unwrap();
        assert_eq!(loaded.authorized_clients.len(), 2);
        assert_eq!(loaded.authorized_clients[1].name, "travel-laptop");
        assert!(super::authorize_client(&path, "travel-laptop", &[0x55; 32]).is_err());
        assert!(super::authorize_client(&path, "other", &[0x44; 32]).is_err());
        super::revoke_client(&path, "travel-laptop").unwrap();
        let loaded = super::load(&path).unwrap();
        assert_eq!(loaded.authorized_clients.len(), 1);
        assert_eq!(loaded.authorized_clients[0].name, "owner-laptop");
        assert!(super::revoke_client(&path, "travel-laptop").is_err());
        super::revoke_client(&path, "owner-laptop").unwrap();
        assert!(super::load(&path).unwrap().authorized_clients.is_empty());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn creates_an_unpaired_deny_all_host_for_guided_setup() {
        let directory =
            std::env::temp_dir().join(format!("ascry-unpaired-host-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        let path = directory.join("host.conf");
        create_unpaired(&path).unwrap();
        let config = super::load(&path).unwrap();
        assert!(config.authorized_clients.is_empty());
        assert_eq!(config.bind_address, "0.0.0.0:4949");
        fs::remove_dir_all(directory).unwrap();
    }
}
