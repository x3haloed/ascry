use std::error::Error;
use std::io;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs as _};
use std::time::Duration;

const CONNECT_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(3);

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

    use super::connect_resolved;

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

    fn unused_loopback_address() -> SocketAddr {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        address
    }
}
