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
const INVITATION_LIFETIME: Duration = Duration::from_secs(5 * 60);

struct Invitation {
    pairing_address: String,
    host_address: String,
    host_key: [u8; 32],
    secret: [u8; 32],
}

pub fn host(
    config_path: &Path,
    pairing_address: &str,
    host_address: &str,
    device_name: &str,
) -> Result<(), Box<dyn Error>> {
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
    let mut channel = SecureChannel::accept_pairing(stream, &identity, &secret)?;
    let request = channel.receive()?;
    let name = read_request(&request)?;
    crate::host_config::authorize_client(config_path, &name, channel.remote_static_key())?;
    channel.send(&acknowledgement())?;
    println!("pairing_status: authorized '{name}' from {peer}");
    crate::service::reload_host_authorization()?;
    println!("pairing_status: host authorization reloaded");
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

fn read_acknowledgement(message: &[u8]) -> Result<(), Box<dyn Error>> {
    if message == acknowledgement() {
        Ok(())
    } else {
        Err("host did not acknowledge pairing".into())
    }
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
        Invitation, accept_before, encode_invitation, parse_invitation, read_request, request,
    };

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
}
