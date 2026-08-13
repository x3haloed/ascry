use std::error::Error;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};

pub struct ClientConfig {
    pub identity_path: PathBuf,
    pub expected_host: [u8; 32],
    pub address: String,
    pub ssh_tunnel: Option<SshTunnelConfig>,
    pub reconnect_seconds: u64,
}

pub struct SshTunnelConfig {
    pub target: String,
    pub destination: String,
    pub identity_path: Option<PathBuf>,
}

pub fn load(path: &Path) -> Result<ClientConfig, Box<dyn Error>> {
    let contents = fs::read_to_string(path)?;
    parse(&contents, path.parent().unwrap_or_else(|| Path::new(".")))
}

pub fn create(
    path: &Path,
    expected_host: &[u8; 32],
    address: &str,
) -> Result<ascry_session::StaticIdentity, Box<dyn Error>> {
    create_profile(path, expected_host, address, "")
}

pub fn create_with_identity(
    path: &Path,
    expected_host: &[u8; 32],
    address: &str,
    identity: &ascry_session::StaticIdentity,
) -> Result<(), Box<dyn Error>> {
    create_profile_with_identity(path, expected_host, address, "", identity)
}

pub fn create_ssh(
    path: &Path,
    expected_host: &[u8; 32],
    local_address: &str,
    target: &str,
    destination: &str,
    ssh_identity: Option<&Path>,
) -> Result<ascry_session::StaticIdentity, Box<dyn Error>> {
    validate_ssh_target(target)?;
    validate_address(destination)?;
    let identity_line = match ssh_identity {
        Some(path) => {
            let value = path
                .to_str()
                .ok_or("SSH identity path must be valid UTF-8")?;
            if value.contains(['\0', '\r', '\n']) {
                return Err("SSH identity path cannot contain control characters".into());
            }
            format!("ssh_identity = {value}\n")
        }
        None => String::new(),
    };
    let tunnel = format!("ssh_target = {target}\nssh_destination = {destination}\n{identity_line}");
    create_profile(path, expected_host, local_address, &tunnel)
}

fn create_profile(
    path: &Path,
    expected_host: &[u8; 32],
    address: &str,
    extra: &str,
) -> Result<ascry_session::StaticIdentity, Box<dyn Error>> {
    let identity = ascry_session::generate_identity()?;
    create_profile_with_identity(path, expected_host, address, extra, &identity)?;
    Ok(identity)
}

fn create_profile_with_identity(
    path: &Path,
    expected_host: &[u8; 32],
    address: &str,
    extra: &str,
    identity: &ascry_session::StaticIdentity,
) -> Result<(), Box<dyn Error>> {
    if path.exists() {
        return Err(format!("client profile already exists: {}", path.display()).into());
    }
    validate_address(address)?;
    let directory = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(directory)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(directory, fs::Permissions::from_mode(0o700))?;
    }
    let identity_path = directory.join("client.key");
    if identity_path.exists() {
        return Err(format!(
            "client identity already exists: {}",
            identity_path.display()
        )
        .into());
    }
    let contents = format!(
        "# Ascry personal client profile\nidentity = client.key\nhost_key = {}\naddress = {address}\nreconnect_seconds = 60\n{extra}",
        super::identity::encode_key(expected_host),
    );
    parse(&contents, directory)?;
    super::identity::save_new(&identity_path, identity)?;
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
    Ok(())
}

fn parse(contents: &str, base: &Path) -> Result<ClientConfig, Box<dyn Error>> {
    let mut identity_path = None;
    let mut expected_host = None;
    let mut address = None;
    let mut ssh_target = None;
    let mut ssh_destination = None;
    let mut ssh_identity_path = None;
    let mut reconnect_seconds = None;
    for (index, raw_line) in contents.lines().enumerate() {
        let line = raw_line.strip_prefix('\u{feff}').unwrap_or(raw_line).trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = line
            .split_once('=')
            .ok_or_else(|| format!("client profile line {} is missing '='", index + 1))?;
        let (key, value) = (key.trim(), value.trim());
        if value.is_empty() {
            return Err(format!("client profile line {} has an empty value", index + 1).into());
        }
        match key {
            "identity" => {
                if identity_path.is_some() {
                    return Err("client profile contains duplicate identity".into());
                }
                let candidate = PathBuf::from(value);
                identity_path = Some(if candidate.is_absolute() {
                    candidate
                } else {
                    base.join(candidate)
                });
            }
            "host_key" => {
                if expected_host.is_some() {
                    return Err("client profile contains duplicate host_key".into());
                }
                expected_host = Some(super::identity::parse_public(value)?);
            }
            "address" => {
                if address.is_some() {
                    return Err("client profile contains duplicate address".into());
                }
                validate_address(value)?;
                address = Some(value.to_owned());
            }
            "ssh_target" => {
                if ssh_target.is_some() {
                    return Err("client profile contains duplicate ssh_target".into());
                }
                validate_ssh_target(value)?;
                ssh_target = Some(value.to_owned());
            }
            "ssh_destination" => {
                if ssh_destination.is_some() {
                    return Err("client profile contains duplicate ssh_destination".into());
                }
                validate_address(value)?;
                ssh_destination = Some(value.to_owned());
            }
            "ssh_identity" => {
                if ssh_identity_path.is_some() {
                    return Err("client profile contains duplicate ssh_identity".into());
                }
                let candidate = PathBuf::from(value);
                ssh_identity_path = Some(if candidate.is_absolute() {
                    candidate
                } else {
                    base.join(candidate)
                });
            }
            "reconnect_seconds" => {
                if reconnect_seconds.is_some() {
                    return Err("client profile contains duplicate reconnect_seconds".into());
                }
                let seconds: u64 = value.parse()?;
                if seconds > 3_600 {
                    return Err("reconnect_seconds cannot exceed 3600".into());
                }
                reconnect_seconds = Some(seconds);
            }
            _ => return Err(format!("unknown client profile key '{key}'").into()),
        }
    }
    let ssh_tunnel = match (ssh_target, ssh_destination) {
        (Some(target), Some(destination)) => Some(SshTunnelConfig {
            target,
            destination,
            identity_path: ssh_identity_path,
        }),
        (None, None) if ssh_identity_path.is_none() => None,
        _ => {
            return Err("SSH tunneling requires ssh_target and ssh_destination together".into());
        }
    };
    Ok(ClientConfig {
        identity_path: identity_path.ok_or("client profile requires identity")?,
        expected_host: expected_host.ok_or("client profile requires host_key")?,
        address: address.ok_or("client profile requires address")?,
        ssh_tunnel,
        reconnect_seconds: reconnect_seconds.unwrap_or(60),
    })
}

fn validate_ssh_target(target: &str) -> Result<(), Box<dyn Error>> {
    if target.is_empty()
        || target.starts_with('-')
        || target.contains(char::is_whitespace)
        || target.contains(['\0', '\r', '\n'])
    {
        return Err("SSH target must be a non-option host or user@host without whitespace".into());
    }
    Ok(())
}

fn validate_address(address: &str) -> Result<(), Box<dyn Error>> {
    if address.trim() != address || address.contains(char::is_whitespace) {
        return Err("client address cannot contain whitespace".into());
    }
    let (host, port) = address
        .rsplit_once(':')
        .ok_or("client address must include HOST:PORT")?;
    if host.is_empty() || port.parse::<u16>()? == 0 {
        return Err("client address must include a host and nonzero port".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use super::{create, create_ssh, parse};

    #[test]
    fn parses_relative_identity_dns_and_ipv6_addresses() {
        let key = "11".repeat(32);
        let dns = parse(
            &format!("identity=client.key\nhost_key={key}\naddress=host.example:4949"),
            Path::new("/profiles/office"),
        )
        .unwrap();
        assert_eq!(dns.identity_path, Path::new("/profiles/office/client.key"));
        assert_eq!(dns.address, "host.example:4949");
        assert!(dns.ssh_tunnel.is_none());
        assert_eq!(dns.reconnect_seconds, 60);
        let ipv6 = parse(
            &format!("identity=client.key\nhost_key={key}\naddress=[::1]:4949"),
            Path::new("."),
        )
        .unwrap();
        assert_eq!(ipv6.address, "[::1]:4949");
    }

    #[test]
    fn parses_complete_relative_ssh_tunnel_and_rejects_partial_tunnels() {
        let key = "11".repeat(32);
        let profile = parse(
            &format!(
                "identity=client.key\nhost_key={key}\naddress=127.0.0.1:4950\nssh_target=owner@host\nssh_destination=127.0.0.1:4949\nssh_identity=keys/ssh.key"
            ),
            Path::new("/profiles/linux"),
        )
        .unwrap();
        let tunnel = profile.ssh_tunnel.unwrap();
        assert_eq!(tunnel.target, "owner@host");
        assert_eq!(tunnel.destination, "127.0.0.1:4949");
        assert_eq!(
            tunnel.identity_path.as_deref(),
            Some(Path::new("/profiles/linux/keys/ssh.key"))
        );
        assert!(
            parse(
                &format!("identity=key\nhost_key={key}\naddress=127.0.0.1:4950\nssh_target=host"),
                Path::new("."),
            )
            .is_err()
        );
        assert!(
            parse(
                &format!(
                    "identity=key\nhost_key={key}\naddress=127.0.0.1:4950\nssh_target=-oProxyCommand=bad\nssh_destination=localhost:4949"
                ),
                Path::new("."),
            )
            .is_err()
        );
    }

    #[test]
    fn rejects_unknown_duplicate_and_incomplete_fields() {
        let key = "11".repeat(32);
        assert!(parse("identity=key\nunknown=x", Path::new(".")).is_err());
        assert!(
            parse(
                &format!("identity=one\nidentity=two\nhost_key={key}\naddress=localhost:4949"),
                Path::new("."),
            )
            .is_err()
        );
        assert!(parse(&format!("identity=key\nhost_key={key}"), Path::new(".")).is_err());
        assert!(
            parse(
                &format!("identity=key\nhost_key={key}\naddress=host:4949\nreconnect_seconds=3601"),
                Path::new("."),
            )
            .is_err()
        );
        assert!(
            parse(
                &format!("identity=key\nhost_key={key}\naddress=bad address:4949"),
                Path::new("."),
            )
            .is_err()
        );
    }

    #[test]
    fn creates_reloadable_profile_without_overwriting() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "ascry-client-config-test-{}-{}",
            std::process::id(),
            nonce,
        ));
        let _ = fs::remove_dir_all(&directory);
        let path = directory.join("client.conf");
        let identity = create(&path, &[0x44; 32], "personal-host:4949").unwrap();
        let loaded = super::load(&path).unwrap();
        assert_eq!(loaded.expected_host, [0x44; 32]);
        assert_eq!(loaded.address, "personal-host:4949");
        assert_eq!(
            crate::identity::load(&loaded.identity_path)
                .unwrap()
                .public_key(),
            identity.public_key()
        );
        assert!(create(&path, &[0x55; 32], "other:4949").is_err());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn creates_reloadable_ssh_profile() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "ascry-client-ssh-test-{}-{}",
            std::process::id(),
            nonce,
        ));
        let path = directory.join("client.conf");
        create_ssh(
            &path,
            &[0x66; 32],
            "127.0.0.1:4950",
            "owner@host",
            "127.0.0.1:4949",
            Some(Path::new("ssh.key")),
        )
        .unwrap();
        let loaded = super::load(&path).unwrap();
        let tunnel = loaded.ssh_tunnel.unwrap();
        assert_eq!(tunnel.target, "owner@host");
        assert_eq!(
            tunnel.identity_path.as_deref(),
            Some(directory.join("ssh.key").as_path())
        );
        fs::remove_dir_all(directory).unwrap();
    }
}
