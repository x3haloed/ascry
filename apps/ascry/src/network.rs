use std::error::Error;
use std::io;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs as _};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::thread;
use std::time::Duration;

const CONNECT_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(3);

pub struct SshTunnel {
    supervisor: Child,
    keepalive: Option<ChildStdin>,
}

impl SshTunnel {
    pub fn start(
        local_address: &str,
        target: &str,
        destination: &str,
        identity_path: Option<&Path>,
    ) -> Result<Self, Box<dyn Error>> {
        validate_tunnel_listener(local_address)?;
        validate_ssh_target(target)?;
        let mut command = Command::new(std::env::current_exe()?);
        command
            .arg("ssh-tunnel-watch")
            .arg(local_address)
            .arg(target)
            .arg(destination);
        if let Some(identity_path) = identity_path {
            command.arg(identity_path);
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt as _;
            command.creation_flags(0x0800_0000);
        }
        let mut supervisor = command.spawn()?;
        let keepalive = supervisor
            .stdin
            .take()
            .ok_or("could not open SSH supervisor keepalive")?;
        thread::sleep(Duration::from_secs(1));
        if let Some(status) = supervisor.try_wait()? {
            return Err(format!("SSH tunnel exited before connection with status {status}").into());
        }
        Ok(Self {
            supervisor,
            keepalive: Some(keepalive),
        })
    }
}

impl Drop for SshTunnel {
    fn drop(&mut self) {
        drop(self.keepalive.take());
        let _ = self.supervisor.wait();
    }
}

pub fn watch_ssh_tunnel(
    local_address: &str,
    target: &str,
    destination: &str,
    identity_path: Option<&Path>,
) -> Result<(), Box<dyn Error>> {
    use std::io::Read as _;

    validate_tunnel_listener(local_address)?;
    validate_ssh_target(target)?;
    let forwarding = format!("{local_address}:{destination}");
    let mut command = Command::new("ssh");
    command.args([
        "-N",
        "-o",
        "BatchMode=yes",
        "-o",
        "ExitOnForwardFailure=yes",
    ]);
    if let Some(identity_path) = identity_path {
        command.arg("-i").arg(identity_path);
    }
    command
        .arg("-L")
        .arg(forwarding)
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt as _;
        command.creation_flags(0x0800_0000);
    }
    let mut ssh = command.spawn()?;
    thread::sleep(Duration::from_millis(500));
    if let Some(status) = ssh.try_wait()? {
        return Err(format!("SSH tunnel exited during startup with status {status}").into());
    }
    let mut keepalive = Vec::new();
    let read_result = std::io::stdin().read_to_end(&mut keepalive);
    let _ = ssh.kill();
    let _ = ssh.wait();
    read_result?;
    Ok(())
}

fn validate_tunnel_listener(local_address: &str) -> Result<(), Box<dyn Error>> {
    let local: Vec<_> = local_address.to_socket_addrs()?.collect();
    if local.is_empty() || local.iter().any(|address| !address.ip().is_loopback()) {
        return Err("an SSH tunnel must listen only on a loopback address".into());
    }
    Ok(())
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

/// Connects to the first reachable resolved endpoint using bounded attempts.
///
/// IPv4 candidates are attempted before IPv6 candidates because mixed home and
/// VPN DNS commonly advertises globally scoped IPv6 addresses that are not
/// reachable from the current client network. Host identity is authenticated
/// separately by the secure session, so address ordering does not affect trust.
pub fn connect(address: &str) -> Result<TcpStream, Box<dyn Error>> {
    let mut addresses: Vec<_> = address.to_socket_addrs()?.collect();
    if addresses.is_empty() {
        return Err(format!("endpoint did not resolve: {address}").into());
    }
    addresses.sort_by_key(SocketAddr::is_ipv6);
    connect_resolved(&addresses, CONNECT_ATTEMPT_TIMEOUT)
        .map_err(|error| format!("could not reach {address}: {error}").into())
}

fn connect_resolved(addresses: &[SocketAddr], timeout: Duration) -> io::Result<TcpStream> {
    let mut last_error = None;
    for address in addresses {
        match TcpStream::connect_timeout(address, timeout) {
            Ok(stream) => return Ok(stream),
            Err(error) => last_error = Some((*address, error)),
        }
    }
    match last_error {
        Some((address, error)) => Err(io::Error::new(
            error.kind(),
            format!("all resolved addresses failed; last attempt {address}: {error}"),
        )),
        None => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "no resolved addresses were provided",
        )),
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, SocketAddr, TcpListener};
    use std::time::Duration;

    use super::{connect_resolved, validate_ssh_target, validate_tunnel_listener};

    #[test]
    fn falls_back_after_an_unreachable_resolved_address() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let reachable = listener.local_addr().unwrap();
        let unavailable = unused_loopback_address();
        let connected =
            connect_resolved(&[unavailable, reachable], Duration::from_millis(100)).unwrap();
        assert_eq!(connected.peer_addr().unwrap(), reachable);
    }

    #[test]
    fn reports_the_last_failed_address() {
        let unavailable = unused_loopback_address();
        let error = connect_resolved(&[unavailable], Duration::from_millis(100)).unwrap_err();
        assert!(error.to_string().contains(&unavailable.to_string()));
    }

    #[test]
    fn ssh_tunnels_are_restricted_to_loopback_listeners() {
        assert!(validate_tunnel_listener("127.0.0.1:4950").is_ok());
        assert!(validate_tunnel_listener("[::1]:4950").is_ok());
        assert!(validate_tunnel_listener("0.0.0.0:4950").is_err());
        assert!(validate_ssh_target("owner@host").is_ok());
        assert!(validate_ssh_target("-oProxyCommand=bad").is_err());
    }

    fn unused_loopback_address() -> SocketAddr {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        address
    }
}
