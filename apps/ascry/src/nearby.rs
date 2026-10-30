use std::error::Error;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs as _, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use mdns_sd::{DaemonEvent, ServiceDaemon, ServiceEvent, ServiceInfo};

const SERVICE_TYPE: &str = "_ascry-pair._tcp.local.";
const MAGIC: [u8; 4] = *b"ASND";
const VERSION: u8 = 1;
const DISCOVER: u8 = 1;
const OFFER: u8 = 2;
const NONCE_BYTES: usize = 16;
const HEADER_BYTES: usize = 4 + 1 + 1 + NONCE_BYTES;
const MAX_DEVICE_NAME_BYTES: usize = 63;

#[derive(Debug, Eq, PartialEq)]
pub struct NearbyComputer {
    pub name: String,
    pub pairing_address: SocketAddr,
}

pub struct Advertiser {
    mdns: ServiceDaemon,
    udp_stop: Arc<AtomicBool>,
    udp_thread: Option<JoinHandle<()>>,
}

impl Advertiser {
    pub fn start(
        udp_bind_address: &str,
        device_name: &str,
        pairing_port: u16,
    ) -> Result<Self, Box<dyn Error>> {
        validate_device_name(device_name)?;
        if pairing_port == 0 {
            return Err("nearby pairing port must be nonzero".into());
        }

        let mdns = ServiceDaemon::new()?;
        let uniqueness = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos();
        let instance_name = format!("ascry-{}-{uniqueness:x}", std::process::id());
        let service = ServiceInfo::new(
            SERVICE_TYPE,
            &instance_name,
            &format!("ascry-pair-{}.local.", std::process::id()),
            (),
            pairing_port,
            &[("v", "1"), ("name", device_name)][..],
        )?
        .enable_addr_auto();
        mdns.register(service)?;

        let socket = UdpSocket::bind(udp_bind_address)?;
        socket.set_read_timeout(Some(Duration::from_millis(100)))?;
        let udp_stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&udp_stop);
        let name = device_name.to_owned();
        let udp_thread = std::thread::Builder::new()
            .name("ascry-nearby-udp-advertiser".into())
            .spawn(move || advertise_udp(&socket, &name, pairing_port, &thread_stop))?;
        Ok(Self {
            mdns,
            udp_stop,
            udp_thread: Some(udp_thread),
        })
    }
}

impl Drop for Advertiser {
    fn drop(&mut self) {
        self.udp_stop.store(true, Ordering::Release);
        if let Some(thread) = self.udp_thread.take() {
            let _ = thread.join();
        }
        let _ = self.mdns.shutdown();
    }
}

pub fn discover(wait: Duration) -> Result<Vec<NearbyComputer>, Box<dyn Error>> {
    validate_wait(wait)?;
    let mdns = ServiceDaemon::new()?;
    let monitor = mdns.monitor()?;
    let receiver = mdns.browse(SERVICE_TYPE)?;
    let deadline = Instant::now() + wait;
    let mut found = Vec::new();
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        let Ok(event) = receiver.recv_timeout(remaining) else {
            break;
        };
        if let ServiceEvent::ServiceResolved(service) = event
            && service.get_property_val_str("v") == Some("1")
            && let Some(name) = service.get_property_val_str("name")
            && validate_device_name(name).is_ok()
            && let Some(address) = service.get_addresses_v4().into_iter().min()
        {
            let computer = NearbyComputer {
                name: name.to_owned(),
                pairing_address: SocketAddr::new(IpAddr::V4(address), service.get_port()),
            };
            if !found.iter().any(|existing: &NearbyComputer| {
                existing.pairing_address == computer.pairing_address
            }) {
                found.push(computer);
            }
        }
    }
    let _ = mdns.stop_browse(SERVICE_TYPE);
    let _ = mdns.shutdown();
    if found.is_empty() {
        while let Ok(event) = monitor.try_recv() {
            if let DaemonEvent::Error(error) = event {
                return Err(format!("mDNS discovery daemon failed: {error}").into());
            }
        }
    }
    found.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(found)
}

/// Search multicast DNS and broadcast concurrently; either can work when the
/// network filters the other. Discovery never authorizes a device.
pub fn discover_all(wait: Duration) -> Result<Vec<NearbyComputer>, Box<dyn Error>> {
    std::thread::scope(|scope| {
        let broadcast = scope.spawn(|| {
            discover_udp("255.255.255.255:4950", wait).map_err(|error| error.to_string())
        });
        let multicast = discover(wait).map_err(|error| error.to_string());
        let broadcast = broadcast.join().map_err(|_| "broadcast search stopped")?;
        merge_discovery(multicast, broadcast)
    })
}

fn merge_discovery(
    multicast: Result<Vec<NearbyComputer>, String>,
    broadcast: Result<Vec<NearbyComputer>, String>,
) -> Result<Vec<NearbyComputer>, Box<dyn Error>> {
    match (multicast, broadcast) {
        (Err(multicast), Err(broadcast)) => {
            Err(format!("Nearby search failed: {multicast}; {broadcast}").into())
        }
        (multicast, broadcast) => {
            let mut found = multicast.unwrap_or_default();
            for computer in broadcast.unwrap_or_default() {
                if !found
                    .iter()
                    .any(|existing| existing.pairing_address == computer.pairing_address)
                {
                    found.push(computer);
                }
            }
            found.sort_by(|left, right| left.name.cmp(&right.name));
            Ok(found)
        }
    }
}

pub fn discover_udp(
    destination: &str,
    wait: Duration,
) -> Result<Vec<NearbyComputer>, Box<dyn Error>> {
    validate_wait(wait)?;
    let destination = destination
        .to_socket_addrs()?
        .next()
        .ok_or("nearby discovery destination did not resolve")?;
    let socket = match destination {
        SocketAddr::V4(_) => UdpSocket::bind("0.0.0.0:0")?,
        SocketAddr::V6(_) => UdpSocket::bind("[::]:0")?,
    };
    if destination.is_ipv4() {
        socket.set_broadcast(true)?;
    }
    socket.set_read_timeout(Some(Duration::from_millis(100)))?;
    let identity = ascry_session::generate_identity()?;
    let mut nonce = [0_u8; NONCE_BYTES];
    nonce.copy_from_slice(&identity.private_key()[..NONCE_BYTES]);
    socket.send_to(&discovery_request(&nonce), destination)?;

    let deadline = Instant::now() + wait;
    let mut buffer = [0_u8; 512];
    let mut found = Vec::new();
    while Instant::now() < deadline {
        match socket.recv_from(&mut buffer) {
            Ok((length, source)) => {
                if let Ok(computer) = read_offer(&buffer[..length], &nonce, source.ip())
                    && !found.iter().any(|existing: &NearbyComputer| {
                        existing.pairing_address == computer.pairing_address
                    })
                {
                    found.push(computer);
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(error) => return Err(error.into()),
        }
    }
    found.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(found)
}

fn validate_wait(wait: Duration) -> Result<(), Box<dyn Error>> {
    if wait.is_zero() || wait > Duration::from_secs(10) {
        Err("nearby discovery wait must be between 1 millisecond and 10 seconds".into())
    } else {
        Ok(())
    }
}

fn advertise_udp(socket: &UdpSocket, device_name: &str, pairing_port: u16, stop: &AtomicBool) {
    let mut buffer = [0_u8; 512];
    while !stop.load(Ordering::Acquire) {
        match socket.recv_from(&mut buffer) {
            Ok((length, source)) => {
                if let Ok(nonce) = read_discovery_request(&buffer[..length]) {
                    let _ = socket.send_to(&offer(&nonce, pairing_port, device_name), source);
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => break,
        }
    }
}

fn discovery_request(nonce: &[u8; NONCE_BYTES]) -> [u8; HEADER_BYTES] {
    let mut message = [0_u8; HEADER_BYTES];
    message[..4].copy_from_slice(&MAGIC);
    message[4] = VERSION;
    message[5] = DISCOVER;
    message[6..].copy_from_slice(nonce);
    message
}

fn read_discovery_request(message: &[u8]) -> Result<[u8; NONCE_BYTES], Box<dyn Error>> {
    if message.len() != HEADER_BYTES
        || message[..4] != MAGIC
        || message[4] != VERSION
        || message[5] != DISCOVER
    {
        return Err("invalid nearby discovery request".into());
    }
    let mut nonce = [0_u8; NONCE_BYTES];
    nonce.copy_from_slice(&message[6..]);
    Ok(nonce)
}

fn offer(nonce: &[u8; NONCE_BYTES], pairing_port: u16, device_name: &str) -> Vec<u8> {
    let name = device_name.as_bytes();
    let mut message = Vec::with_capacity(HEADER_BYTES + 3 + name.len());
    message.extend_from_slice(&MAGIC);
    message.extend_from_slice(&[VERSION, OFFER]);
    message.extend_from_slice(nonce);
    message.extend_from_slice(&pairing_port.to_be_bytes());
    message.push(u8::try_from(name.len()).expect("validated nearby device name length"));
    message.extend_from_slice(name);
    message
}

fn read_offer(
    message: &[u8],
    expected_nonce: &[u8; NONCE_BYTES],
    source_ip: IpAddr,
) -> Result<NearbyComputer, Box<dyn Error>> {
    if message.len() < HEADER_BYTES + 3
        || message[..4] != MAGIC
        || message[4] != VERSION
        || message[5] != OFFER
        || message[6..HEADER_BYTES] != expected_nonce[..]
    {
        return Err("invalid nearby discovery offer".into());
    }
    let pairing_port = u16::from_be_bytes([message[HEADER_BYTES], message[HEADER_BYTES + 1]]);
    if pairing_port == 0 {
        return Err("nearby discovery offer has a zero pairing port".into());
    }
    let name_length = usize::from(message[HEADER_BYTES + 2]);
    if message.len() != HEADER_BYTES + 3 + name_length {
        return Err("nearby discovery offer has an invalid device name length".into());
    }
    let name = std::str::from_utf8(&message[HEADER_BYTES + 3..])?;
    validate_device_name(name)?;
    Ok(NearbyComputer {
        name: name.to_owned(),
        pairing_address: SocketAddr::new(source_ip, pairing_port),
    })
}

fn validate_device_name(name: &str) -> Result<(), Box<dyn Error>> {
    if name.is_empty() || name.len() > MAX_DEVICE_NAME_BYTES || name.chars().any(char::is_control) {
        return Err("nearby device name must be 1 to 63 UTF-8 bytes without controls".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr, UdpSocket};
    use std::time::Duration;

    use super::{
        Advertiser, discover_udp, discovery_request, offer, read_discovery_request, read_offer,
    };

    #[test]
    fn combined_discovery_deduplicates_and_survives_one_failed_transport() {
        let computer = || super::NearbyComputer {
            name: "Review host".into(),
            pairing_address: "192.0.2.1:4950".parse().unwrap(),
        };
        assert_eq!(
            super::merge_discovery(Ok(vec![computer()]), Ok(vec![computer()])).unwrap(),
            vec![computer()]
        );
        assert_eq!(
            super::merge_discovery(Err("mDNS unavailable".into()), Ok(vec![computer()])).unwrap(),
            vec![computer()]
        );
        assert_eq!(
            super::merge_discovery(Ok(vec![computer()]), Err("broadcast unavailable".into()))
                .unwrap(),
            vec![computer()]
        );
        let error = super::merge_discovery(
            Err("mDNS unavailable".into()),
            Err("broadcast unavailable".into()),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("mDNS unavailable") && error.contains("broadcast unavailable"));
    }

    #[test]
    fn discovery_messages_round_trip_and_bind_address_to_packet_source() {
        let nonce = [0x31; 16];
        assert_eq!(
            read_discovery_request(&discovery_request(&nonce)).unwrap(),
            nonce
        );
        let source = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 7));
        let computer = read_offer(&offer(&nonce, 4950, "Living Room PC"), &nonce, source).unwrap();
        assert_eq!(computer.name, "Living Room PC");
        assert_eq!(computer.pairing_address.to_string(), "192.0.2.7:4950");
        assert!(read_offer(&offer(&[0x44; 16], 4950, "PC"), &nonce, source).is_err());
        assert!(read_offer(&offer(&nonce, 0, "PC"), &nonce, source).is_err());
    }

    #[test]
    fn loopback_udp_discovery_finds_only_an_active_pairing_advertiser() {
        let reservation = UdpSocket::bind("127.0.0.1:0").unwrap();
        let address = reservation.local_addr().unwrap();
        drop(reservation);
        let advertiser = Advertiser::start(&address.to_string(), "Test Linux", 61234).unwrap();
        let found = discover_udp(&address.to_string(), Duration::from_millis(250)).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "Test Linux");
        assert_eq!(found[0].pairing_address.to_string(), "127.0.0.1:61234");
        drop(advertiser);
    }
}
