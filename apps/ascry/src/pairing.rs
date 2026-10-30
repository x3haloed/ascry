use std::error::Error;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::time::{Duration, Instant};

use ascry_session::SecureChannel;

const INVITATION_PREFIX: &str = "ascry-pair-v1";
const REQUEST_MAGIC: [u8; 4] = *b"ASPR";
const VERSION: u8 = 1;
const REQUEST_TYPE: u8 = 1;
const ACK_TYPE: u8 = 2;
const DETAILS_TYPE: u8 = 3;
const REJECT_TYPE: u8 = 4;
const MODE_MAGIC: [u8; 4] = *b"ASPM";
const INVITATION_MODE: u8 = 1;
const NEARBY_MODE: u8 = 2;
const INVITATION_LIFETIME: Duration = Duration::from_secs(5 * 60);

struct Invitation {
    pairing_address: String,
    host_address: String,
    host_key: [u8; 32],
    secret: [u8; 32],
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct ApprovalRequest {
    pub device_name: String,
    pub peer: SocketAddr,
    pub verification_phrase: String,
}

pub fn host(
    config_path: &Path,
    pairing_address: &str,
    host_address: &str,
    device_name: &str,
) -> Result<(), Box<dyn Error>> {
    host_with_approval(
        config_path,
        pairing_address,
        host_address,
        device_name,
        |request| {
            println!(
                "pairing_request: allow '{}' from {}?",
                request.device_name, request.peer
            );
            println!("pairing_verification: {}", request.verification_phrase);
            println!("pairing_action: compare the words on both computers, then type 'allow'");
            let mut decision = String::new();
            std::io::stdin().read_line(&mut decision).is_ok() && decision.trim() == "allow"
        },
    )
}

pub fn host_with_approval<F>(
    config_path: &Path,
    pairing_address: &str,
    host_address: &str,
    device_name: &str,
    approve: F,
) -> Result<(), Box<dyn Error>>
where
    F: FnOnce(ApprovalRequest) -> bool,
{
    // Older installed hosts cache their allowlist. Refresh them before the
    // client sees success until running hosts can advertise live-reload support.
    host_with_refresh(
        config_path,
        pairing_address,
        host_address,
        device_name,
        approve,
        crate::service::reload_host_authorization,
    )
}

fn host_with_refresh<F, R>(
    config_path: &Path,
    pairing_address: &str,
    host_address: &str,
    device_name: &str,
    approve: F,
    refresh: R,
) -> Result<(), Box<dyn Error>>
where
    F: FnOnce(ApprovalRequest) -> bool,
    R: FnOnce() -> Result<(), Box<dyn Error>>,
{
    validate_address(pairing_address)?;
    validate_address(host_address)?;
    let config = crate::host_config::load(config_path)?;
    let identity = crate::identity::load(&config.identity_path)?;
    let secret_identity = ascry_session::generate_identity()?;
    let secret = *secret_identity.private_key();
    let invitation = Invitation {
        pairing_address: pairing_address.to_owned(),
        host_address: host_address.to_owned(),
        host_key: *identity.public_key(),
        secret,
    };
    let listener = TcpListener::bind(pairing_address)?;
    let _advertiser = crate::nearby::Advertiser::start(
        pairing_address,
        device_name,
        listener.local_addr()?.port(),
    )?;
    println!("pairing_invitation: {}", encode_invitation(&invitation));
    println!("pairing_nearby: advertising '{device_name}' while this invitation is active");
    println!("pairing_status: waiting up to five minutes for one device");
    listener.set_nonblocking(true)?;
    let (stream, peer) = accept_before(&listener, Instant::now() + INVITATION_LIFETIME)?;
    stream.set_nodelay(true)?;
    let nearby_host_address = reachable_host_address(host_address, stream.local_addr()?);
    match read_mode(&stream)? {
        INVITATION_MODE => {
            let channel = SecureChannel::accept_pairing(stream, &identity, &secret)?;
            authorize(config_path, channel, peer, None, |_| true, refresh)
        }
        NEARBY_MODE => {
            let channel = SecureChannel::accept(stream, &identity)?;
            authorize(
                config_path,
                channel,
                peer,
                Some(&nearby_host_address),
                approve,
                refresh,
            )
        }
        _ => Err("unsupported pairing mode".into()),
    }
}

fn reachable_host_address(configured: &str, accepted_on: SocketAddr) -> String {
    let Some((host, port)) = configured.rsplit_once(':') else {
        return configured.to_owned();
    };
    if matches!(host, "0.0.0.0" | "[::]" | "::") {
        SocketAddr::new(accepted_on.ip(), port.parse().unwrap_or(4949)).to_string()
    } else {
        configured.to_owned()
    }
}

fn authorize(
    config_path: &Path,
    mut channel: SecureChannel<TcpStream>,
    peer: SocketAddr,
    nearby_host_address: Option<&str>,
    approve: impl FnOnce(ApprovalRequest) -> bool,
    refresh: impl FnOnce() -> Result<(), Box<dyn Error>>,
) -> Result<(), Box<dyn Error>> {
    let request = channel.receive()?;
    let name = read_request(&request)?;
    if let Some(host_address) = nearby_host_address {
        channel.send(&details(host_address)?)?;
        let request = ApprovalRequest {
            device_name: name.clone(),
            peer,
            verification_phrase: verification_phrase(channel.handshake_hash()),
        };
        if !approve(request) {
            channel.send(&rejection())?;
            return Err("nearby pairing was not allowed".into());
        }
    }
    crate::host_config::authorize_client(config_path, &name, channel.remote_static_key())?;
    if let Err(error) = refresh() {
        if let Err(rollback) = crate::host_config::revoke_client(config_path, &name) {
            return Err(format!(
                "host refresh failed: {error}; could not remove the incomplete pairing for '{name}': {rollback}"
            ).into());
        }
        return Err(format!(
            "host refresh failed; pairing was rolled back and can be retried: {error}"
        )
        .into());
    }
    channel.send(&acknowledgement())?;
    println!("pairing_status: authorized '{name}' from {peer}");
    println!("pairing_status: installed host authorization refreshed");
    Ok(())
}

fn accept_before(
    listener: &TcpListener,
    deadline: Instant,
) -> Result<(TcpStream, SocketAddr), Box<dyn Error>> {
    loop {
        match listener.accept() {
            Ok((stream, peer)) => {
                // Windows propagates the listener's nonblocking mode to accepted sockets.
                // Noise uses blocking Read/Write, so normalize this platform difference.
                stream.set_nonblocking(false)?;
                return Ok((stream, peer));
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                if Instant::now() >= deadline {
                    return Err("pairing invitation expired before use".into());
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(error) => return Err(error.into()),
        }
    }
}

pub fn client(config_path: &Path, device_name: &str, encoded: &str) -> Result<(), Box<dyn Error>> {
    if config_path.exists() {
        return Err(format!("client profile already exists: {}", config_path.display()).into());
    }
    let invitation = parse_invitation(encoded)?;
    let identity = ascry_session::generate_identity()?;
    let stream = crate::network::connect(&invitation.pairing_address)?;
    stream.set_nodelay(true)?;
    write_mode(&stream, INVITATION_MODE)?;
    let mut channel = SecureChannel::connect_pairing(stream, &identity, &invitation.secret)?;
    channel.require_remote(&invitation.host_key)?;
    channel.send(&request(device_name)?)?;
    read_acknowledgement(&channel.receive()?)?;
    crate::client_config::create_with_identity(
        config_path,
        &invitation.host_key,
        &invitation.host_address,
        &identity,
    )?;
    println!("pairing_status: paired profile {}", config_path.display());
    println!(
        "client_public_key: {}",
        crate::identity::encode_key(identity.public_key())
    );
    Ok(())
}

pub fn client_nearby(
    config_path: &Path,
    device_name: &str,
    pairing_address: &str,
) -> Result<(), Box<dyn Error>> {
    client_nearby_with_verification(config_path, device_name, pairing_address, |phrase| {
        println!("pairing_verification: {phrase}");
        println!("pairing_status: waiting for approval on the other computer");
    })
}

pub fn client_nearby_with_verification<F>(
    config_path: &Path,
    device_name: &str,
    pairing_address: &str,
    verified: F,
) -> Result<(), Box<dyn Error>>
where
    F: FnOnce(String),
{
    client_nearby_with_timeouts(
        config_path,
        device_name,
        pairing_address,
        verified,
        Duration::from_secs(10),
        INVITATION_LIFETIME,
    )
}

fn client_nearby_with_timeouts<F>(
    config_path: &Path,
    device_name: &str,
    pairing_address: &str,
    verified: F,
    handshake_timeout: Duration,
    approval_timeout: Duration,
) -> Result<(), Box<dyn Error>>
where
    F: FnOnce(String),
{
    if config_path.exists() {
        return Err(format!("client profile already exists: {}", config_path.display()).into());
    }
    validate_address(pairing_address)?;
    let identity = ascry_session::generate_identity()?;
    let stream = crate::network::connect(pairing_address).map_err(|error| {
        format!("Could not reach pairing at {pairing_address}. Sign in on the other computer, open Ascry, and choose Add a computer, then Allow access to this computer. {error}")
    })?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(handshake_timeout))?;
    stream.set_write_timeout(Some(handshake_timeout))?;
    write_mode(&stream, NEARBY_MODE)?;
    let approval_socket = stream.try_clone()?;
    let mut channel = SecureChannel::connect(stream, &identity)?;
    channel.send(&request(device_name)?)?;
    let host_address = read_details(&channel.receive()?)?;
    verified(verification_phrase(channel.handshake_hash()));
    approval_socket.set_read_timeout(Some(approval_timeout))?;
    read_acknowledgement(&channel.receive()?)?;
    crate::client_config::create_with_identity(
        config_path,
        channel.remote_static_key(),
        &host_address,
        &identity,
    )?;
    println!("pairing_status: paired profile {}", config_path.display());
    println!(
        "client_public_key: {}",
        crate::identity::encode_key(identity.public_key())
    );
    Ok(())
}

fn encode_invitation(invitation: &Invitation) -> String {
    format!(
        "{INVITATION_PREFIX}|{}|{}|{}|{}",
        invitation.pairing_address,
        invitation.host_address,
        crate::identity::encode_key(&invitation.host_key),
        crate::identity::encode_key(&invitation.secret)
    )
}

fn parse_invitation(encoded: &str) -> Result<Invitation, Box<dyn Error>> {
    let fields: Vec<_> = encoded.split('|').collect();
    if fields.len() != 5 || fields[0] != INVITATION_PREFIX {
        return Err("invalid Ascry pairing invitation".into());
    }
    validate_address(fields[1])?;
    validate_address(fields[2])?;
    Ok(Invitation {
        pairing_address: fields[1].to_owned(),
        host_address: fields[2].to_owned(),
        host_key: crate::identity::parse_public(fields[3])?,
        secret: crate::identity::parse_public(fields[4])?,
    })
}

fn request(name: &str) -> Result<Vec<u8>, Box<dyn Error>> {
    if name.is_empty()
        || name.len() > 63
        || name.contains(['=', '\r', '\n'])
        || name.contains(char::is_whitespace)
    {
        return Err("device name must be one token of 1 to 63 bytes without '='".into());
    }
    let mut message = Vec::with_capacity(7 + name.len());
    message.extend_from_slice(&REQUEST_MAGIC);
    message.extend_from_slice(&[VERSION, REQUEST_TYPE, u8::try_from(name.len())?]);
    message.extend_from_slice(name.as_bytes());
    Ok(message)
}

fn read_request(message: &[u8]) -> Result<String, Box<dyn Error>> {
    if message.len() < 7
        || message[..4] != REQUEST_MAGIC
        || message[4] != VERSION
        || message[5] != REQUEST_TYPE
        || usize::from(message[6]) != message.len() - 7
    {
        return Err("invalid pairing request".into());
    }
    let name = std::str::from_utf8(&message[7..])?;
    request(name)?;
    Ok(name.to_owned())
}

fn acknowledgement() -> [u8; 7] {
    [b'A', b'S', b'P', b'R', VERSION, ACK_TYPE, 0]
}

fn rejection() -> [u8; 7] {
    [b'A', b'S', b'P', b'R', VERSION, REJECT_TYPE, 0]
}

fn read_acknowledgement(message: &[u8]) -> Result<(), Box<dyn Error>> {
    if message == acknowledgement() {
        Ok(())
    } else if message == rejection() {
        Err("the other computer did not allow pairing".into())
    } else {
        Err("host did not acknowledge pairing".into())
    }
}

fn details(address: &str) -> Result<Vec<u8>, Box<dyn Error>> {
    validate_address(address)?;
    let bytes = address.as_bytes();
    let length = u16::try_from(bytes.len())?;
    let mut message = Vec::with_capacity(8 + bytes.len());
    message.extend_from_slice(&REQUEST_MAGIC);
    message.extend_from_slice(&[VERSION, DETAILS_TYPE]);
    message.extend_from_slice(&length.to_be_bytes());
    message.extend_from_slice(bytes);
    Ok(message)
}

fn read_details(message: &[u8]) -> Result<String, Box<dyn Error>> {
    if message.len() < 8
        || message[..4] != REQUEST_MAGIC
        || message[4] != VERSION
        || message[5] != DETAILS_TYPE
        || usize::from(u16::from_be_bytes([message[6], message[7]])) != message.len() - 8
    {
        return Err("invalid nearby pairing details".into());
    }
    let address = std::str::from_utf8(&message[8..])?;
    validate_address(address)?;
    Ok(address.to_owned())
}

fn write_mode(mut stream: &TcpStream, mode: u8) -> Result<(), Box<dyn Error>> {
    use std::io::Write as _;
    stream.write_all(&[
        MODE_MAGIC[0],
        MODE_MAGIC[1],
        MODE_MAGIC[2],
        MODE_MAGIC[3],
        mode,
    ])?;
    stream.flush()?;
    Ok(())
}

fn read_mode(mut stream: &TcpStream) -> Result<u8, Box<dyn Error>> {
    use std::io::Read as _;
    let mut message = [0_u8; 5];
    stream.read_exact(&mut message)?;
    if message[..4] != MODE_MAGIC {
        return Err("invalid pairing mode preamble".into());
    }
    Ok(message[4])
}

fn verification_phrase(hash: &[u8; 32]) -> String {
    const WORDS: [&str; 128] = [
        "amber", "apple", "arch", "atlas", "birch", "bloom", "brook", "cedar", "cliff", "cloud",
        "coral", "cove", "dawn", "delta", "dune", "ember", "fern", "field", "flint", "forest",
        "frost", "garden", "glade", "harbor", "hazel", "hill", "island", "jade", "lake", "leaf",
        "maple", "meadow", "mesa", "mist", "moon", "moss", "north", "ocean", "olive", "orchard",
        "pearl", "pine", "plain", "pond", "rain", "reef", "ridge", "river", "rose", "sand",
        "shore", "sky", "snow", "south", "stone", "sunset", "thistle", "timber", "vale", "violet",
        "willow", "wind", "wood", "zephyr", "acorn", "alpine", "anchor", "aspen", "autumn",
        "badger", "bay", "beach", "berry", "bird", "breeze", "bridge", "canyon", "cherry", "comet",
        "creek", "crystal", "eagle", "earth", "elm", "falcon", "feather", "flame", "fox", "galaxy",
        "grove", "hawk", "heather", "horizon", "iris", "juniper", "lagoon", "lark", "lavender",
        "lemon", "lily", "lotus", "marine", "morning", "oak", "opal", "orbit", "pebble", "plume",
        "prairie", "quartz", "raven", "robin", "sage", "shell", "silver", "sparrow", "spring",
        "star", "storm", "summit", "thunder", "tide", "trail", "tulip", "valley", "wave", "west",
        "wing",
    ];
    let indexes = [
        usize::from(hash[0] & 0x7f),
        usize::from((hash[0] >> 7) | ((hash[1] & 0x3f) << 1)),
        usize::from((hash[1] >> 6) | ((hash[2] & 0x1f) << 2)),
    ];
    indexes.map(|index| WORDS[index]).join(" · ")
}

fn validate_address(address: &str) -> Result<(), Box<dyn Error>> {
    if address.contains(['|', '\0']) || address.contains(char::is_whitespace) {
        return Err("pairing addresses cannot contain whitespace or separators".into());
    }
    let (_, port) = address
        .rsplit_once(':')
        .ok_or("address must include HOST:PORT")?;
    if port.parse::<u16>()? == 0 {
        return Err("address port must be nonzero".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};
    use std::net::{TcpListener, TcpStream};
    use std::thread;
    use std::time::{Duration, Instant};

    use super::{
        Invitation, NEARBY_MODE, accept_before, acknowledgement, client_nearby, details,
        encode_invitation, parse_invitation, read_details, read_mode, read_request, rejection,
        request, verification_phrase,
    };

    #[test]
    fn pairing_waits_for_legacy_refresh_and_failed_refresh_can_be_retried() {
        let directory =
            std::env::temp_dir().join(format!("ascry-refresh-test-{}", std::process::id()));
        let config = directory.join("host.conf");
        let identity = crate::host_config::create_unpaired(&config).unwrap();
        let expected_host = *identity.public_key();
        let profile = directory.join("client/client.conf");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server_config = config.clone();
        let server = thread::spawn(move || {
            let mut cached_keys = Vec::new(); // the pre-pairing legacy allowlist
            for succeeds in [false, true] {
                let (socket, peer) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                assert_eq!(read_mode(&socket).unwrap(), NEARBY_MODE);
                let channel = ascry_session::SecureChannel::accept(socket, &identity).unwrap();
                let result = super::authorize(
                    &server_config,
                    channel,
                    peer,
                    Some("127.0.0.1:4949"),
                    |_| true,
                    || {
                        let updated = crate::host_config::load(&server_config)?;
                        assert_eq!(updated.authorized_clients.len(), 1);
                        if !succeeds {
                            return Err("test supervisor unavailable".into());
                        }
                        cached_keys = updated
                            .authorized_clients
                            .iter()
                            .map(|client| client.key)
                            .collect();
                        Ok(())
                    },
                );
                assert_eq!(result.is_ok(), succeeds);
            }
            cached_keys
        });
        assert!(client_nearby(&profile, "review-client", &address.to_string()).is_err());
        assert!(!profile.exists());
        assert!(
            crate::host_config::load(&config)
                .unwrap()
                .authorized_clients
                .is_empty()
        );
        client_nearby(&profile, "review-client", &address.to_string()).unwrap();
        let paired = crate::client_config::load(&profile).unwrap();
        assert_eq!(paired.expected_host, expected_host);
        let key = *crate::identity::load(&paired.identity_path)
            .unwrap()
            .public_key();
        assert_eq!(server.join().unwrap(), vec![key]);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn stalled_handshake_times_out_without_creating_a_profile() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (finished, wait) = std::sync::mpsc::channel();
        let server = thread::spawn(move || {
            let (_socket, _) = listener.accept().unwrap();
            let _ = wait.recv_timeout(Duration::from_secs(3));
        });
        let profile = std::env::temp_dir().join(format!(
            "ascry-stalled-pairing-{}/client.conf",
            std::process::id()
        ));
        let start = Instant::now();
        let result = super::client_nearby_with_timeouts(
            &profile,
            "test-mac",
            &address.to_string(),
            |_| {},
            Duration::from_millis(200),
            Duration::from_secs(2),
        );
        let elapsed = start.elapsed();
        let _ = finished.send(());
        server.join().unwrap();
        assert!(result.is_err());
        assert!(!profile.exists());
        assert!(elapsed < Duration::from_secs(2));
    }

    #[test]
    fn approval_uses_its_own_deadline_after_the_handshake() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            assert_eq!(read_mode(&socket).unwrap(), NEARBY_MODE);
            let identity = ascry_session::generate_identity().unwrap();
            let mut channel = ascry_session::SecureChannel::accept(socket, &identity).unwrap();
            channel.receive().unwrap();
            channel.send(&details("127.0.0.1:4949").unwrap()).unwrap();
            thread::sleep(Duration::from_millis(500));
            channel.send(&acknowledgement()).unwrap();
        });
        let directory =
            std::env::temp_dir().join(format!("ascry-approval-deadline-{}", std::process::id()));
        let profile = directory.join("client.conf");
        let result = super::client_nearby_with_timeouts(
            &profile,
            "test-mac",
            &address.to_string(),
            |_| {},
            Duration::from_millis(200),
            Duration::from_secs(2),
        );
        server.join().unwrap();
        result.unwrap();
        assert!(profile.exists());
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn invitation_and_request_round_trip_without_private_identity_material() {
        let invitation = Invitation {
            pairing_address: "host.example:4950".into(),
            host_address: "host.example:4949".into(),
            host_key: [0x11; 32],
            secret: [0x22; 32],
        };
        let parsed = parse_invitation(&encode_invitation(&invitation)).unwrap();
        assert_eq!(parsed.host_key, invitation.host_key);
        assert_eq!(parsed.secret, invitation.secret);
        assert_eq!(
            read_request(&request("travel-laptop").unwrap()).unwrap(),
            "travel-laptop"
        );
        assert!(request("bad name").is_err());
        assert!(parse_invitation("ascry-pair-v1|missing").is_err());
        assert_eq!(
            read_details(&details("home.example:4949").unwrap()).unwrap(),
            "home.example:4949"
        );
        assert_eq!(verification_phrase(&[0_u8; 32]), "amber · amber · amber");
        assert_eq!(
            super::reachable_host_address("0.0.0.0:4949", "192.168.1.4:4950".parse().unwrap()),
            "192.168.1.4:4949"
        );
        assert_eq!(
            super::reachable_host_address("home.example:4949", "192.168.1.4:4950".parse().unwrap()),
            "home.example:4949"
        );
    }

    #[test]
    fn accepted_pairing_socket_is_blocking_on_every_platform() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) =
                accept_before(&listener, Instant::now() + Duration::from_secs(2)).unwrap();
            let mut byte = [0];
            stream.read_exact(&mut byte).unwrap();
            stream.write_all(&byte).unwrap();
        });
        let mut client = TcpStream::connect(address).unwrap();
        client.write_all(&[0x5a]).unwrap();
        let mut byte = [0];
        client.read_exact(&mut byte).unwrap();
        assert_eq!(byte, [0x5a]);
        server.join().unwrap();
    }

    #[test]
    fn nearby_client_persists_trust_only_after_encrypted_approval() {
        let directory = std::env::temp_dir().join(format!(
            "ascry-nearby-persistence-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let rejected_profile = directory.join("rejected/client.conf");
        let accepted_profile = directory.join("accepted/client.conf");
        let host_identity = ascry_session::generate_identity().unwrap();
        let expected_host = *host_identity.public_key();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            for decision in [rejection(), acknowledgement()] {
                let (stream, _) = listener.accept().unwrap();
                assert_eq!(read_mode(&stream).unwrap(), NEARBY_MODE);
                let mut channel =
                    ascry_session::SecureChannel::accept(stream, &host_identity).unwrap();
                assert_eq!(
                    read_request(&channel.receive().unwrap()).unwrap(),
                    "test-mac"
                );
                channel.send(&details("127.0.0.1:4949").unwrap()).unwrap();
                channel.send(&decision).unwrap();
            }
        });

        assert!(client_nearby(&rejected_profile, "test-mac", &address.to_string()).is_err());
        assert!(!rejected_profile.exists());
        client_nearby(&accepted_profile, "test-mac", &address.to_string()).unwrap();
        let profile = crate::client_config::load(&accepted_profile).unwrap();
        assert_eq!(profile.expected_host, expected_host);
        assert_eq!(profile.address, "127.0.0.1:4949");
        server.join().unwrap();
        std::fs::remove_dir_all(directory).unwrap();
    }
}
