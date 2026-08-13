use std::error::Error;
use std::io;
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs as _};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::thread;
use std::time::Duration;

const CONNECT_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(3);
const THROTTLE_BUFFER_BYTES: usize = 4 * 1024;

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

/// Proxies one opaque TCP connection while limiting host-to-client throughput.
///
/// The listener is restricted to loopback because this is a reproducible
/// diagnostic, not another remotely reachable Ascry service. Encryption and
/// authentication remain end to end between the original peers.
pub fn throttle_once(
    local_address: &str,
    destination: &str,
    downstream_kbps: u32,
    recovery: Option<(u32, Duration)>,
) -> Result<(), Box<dyn Error>> {
    validate_tunnel_listener(local_address)?;
    if !(64..=1_000_000).contains(&downstream_kbps) {
        return Err("throttle rate must be between 64 and 1000000 kbit/s".into());
    }
    if let Some((recovery_kbps, after)) = recovery
        && (!(64..=1_000_000).contains(&recovery_kbps) || after.is_zero())
    {
        return Err("recovery throttle rate or switch time is outside supported bounds".into());
    }
    let listener = TcpListener::bind(local_address)?;
    println!(
        "throttle listening on {local_address} for one connection to {destination} at {downstream_kbps} kbit/s downstream"
    );
    let (mut client, _) = listener.accept()?;
    let mut host = connect(destination)?;
    client.set_nodelay(true)?;
    host.set_nodelay(true)?;

    let mut upstream_client = client.try_clone()?;
    let mut upstream_host = host.try_clone()?;
    let upstream = thread::spawn(move || {
        let result = io::copy(&mut upstream_client, &mut upstream_host);
        let _ = upstream_host.shutdown(Shutdown::Write);
        result
    });
    let downstream_result = copy_at_rate(&mut host, &mut client, downstream_kbps, recovery);
    let _ = client.shutdown(Shutdown::Write);
    if downstream_result.is_err() {
        let _ = client.shutdown(Shutdown::Both);
        let _ = host.shutdown(Shutdown::Both);
    }
    let upstream_result = upstream
        .join()
        .map_err(|_| "throttle upstream worker panicked")?;
    downstream_result?;
    upstream_result?;
    Ok(())
}

#[allow(
    clippy::cast_precision_loss,
    reason = "rate scheduling loses only sub-nanosecond precision at impractical byte counts"
)]
fn copy_at_rate(
    reader: &mut impl io::Read,
    writer: &mut impl io::Write,
    rate_kbps: u32,
    recovery: Option<(u32, Duration)>,
) -> io::Result<u64> {
    let started = std::time::Instant::now();
    let mut segment_started = started;
    let mut segment_bytes = 0_u64;
    let mut active_rate_kbps = rate_kbps;
    let mut recovery = recovery;
    let mut transferred = 0_u64;
    let mut buffer = [0_u8; THROTTLE_BUFFER_BYTES];
    loop {
        let length = reader.read(&mut buffer)?;
        if length == 0 {
            return Ok(transferred);
        }
        if let Some((recovery_kbps, after)) = recovery
            && started.elapsed() >= after
        {
            active_rate_kbps = recovery_kbps;
            segment_started = std::time::Instant::now();
            segment_bytes = 0;
            recovery = None;
            println!("throttle downstream changed to {recovery_kbps} kbit/s");
        }
        writer.write_all(&buffer[..length])?;
        writer.flush()?;
        transferred = transferred.saturating_add(u64::try_from(length).unwrap_or(u64::MAX));
        segment_bytes = segment_bytes.saturating_add(u64::try_from(length).unwrap_or(u64::MAX));
        let scheduled = Duration::from_secs_f64(
            segment_bytes as f64 * 8.0 / (f64::from(active_rate_kbps) * 1_000.0),
        );
        if let Some(remaining) = scheduled.checked_sub(segment_started.elapsed()) {
            thread::sleep(remaining);
        }
    }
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
    use std::io::Cursor;
    use std::net::{Ipv4Addr, SocketAddr, TcpListener};
    use std::time::Duration;

    use super::{connect_resolved, copy_at_rate, validate_ssh_target, validate_tunnel_listener};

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

    #[test]
    fn rate_limited_copy_preserves_bytes() {
        let bytes = vec![0x5a; 8_192];
        let mut output = Vec::new();
        let copied = copy_at_rate(
            &mut Cursor::new(&bytes),
            &mut output,
            1_000_000,
            Some((500_000, Duration::from_nanos(1))),
        )
        .unwrap();
        assert_eq!(copied, bytes.len() as u64);
        assert_eq!(output, bytes);
    }

    fn unused_loopback_address() -> SocketAddr {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        address
    }
}
