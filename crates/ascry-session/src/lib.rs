//! Mutually identified, encrypted Ascry sessions over reliable byte streams.

use std::error::Error;
use std::fmt;
use std::io::{self, Read, Write};

use snow::{Builder, TransportState, params::NoiseParams};
use subtle::{Choice, ConstantTimeEq as _};
use zeroize::{Zeroize, ZeroizeOnDrop};

const NOISE_PATTERN: &str = "Noise_XX_25519_ChaChaPoly_BLAKE2s";
const PAIRING_NOISE_PATTERN: &str = "Noise_XXpsk3_25519_ChaChaPoly_BLAKE2s";
const NOISE_BUFFER_LENGTH: usize = 65_535;
const TRANSPORT_CHUNK_LENGTH: usize = 60_000;
const MESSAGE_MAGIC: [u8; 4] = *b"ASRM";
pub const MAX_MESSAGE_LENGTH: usize = 64 * 1024 * 1024;

/// A long-lived X25519 identity used to recognize an Ascry endpoint.
#[derive(Clone, Eq, PartialEq, Zeroize, ZeroizeOnDrop)]
pub struct StaticIdentity {
    private: [u8; 32],
    public: [u8; 32],
}

impl StaticIdentity {
    /// Restores an identity from its persisted private key.
    #[must_use]
    pub fn from_private_key(private: [u8; 32]) -> Self {
        let secret = x25519_dalek::StaticSecret::from(private);
        let public = x25519_dalek::PublicKey::from(&secret).to_bytes();
        Self { private, public }
    }

    #[must_use]
    pub const fn private_key(&self) -> &[u8; 32] {
        &self.private
    }

    #[must_use]
    pub const fn public_key(&self) -> &[u8; 32] {
        &self.public
    }
}

impl fmt::Debug for StaticIdentity {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("StaticIdentity")
            .field("public", &self.public)
            .field("private", &"[REDACTED]")
            .finish()
    }
}

/// Errors produced while establishing or using an encrypted session.
#[derive(Debug)]
pub enum SessionError {
    Io(io::Error),
    Noise(snow::Error),
    InvalidIdentity(&'static str),
    InvalidRecord(&'static str),
    MessageTooLarge(usize),
}

impl fmt::Display for SessionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "session I/O failed: {error}"),
            Self::Noise(error) => write!(formatter, "session cryptography failed: {error}"),
            Self::InvalidIdentity(message) | Self::InvalidRecord(message) => {
                formatter.write_str(message)
            }
            Self::MessageTooLarge(length) => {
                write!(formatter, "session message is too large: {length} bytes")
            }
        }
    }
}

impl Error for SessionError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Noise(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for SessionError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<snow::Error> for SessionError {
    fn from(error: snow::Error) -> Self {
        Self::Noise(error)
    }
}

/// Generates a new static endpoint identity using the Noise crypto provider.
///
/// # Errors
///
/// Returns an error if secure randomness or key generation fails.
pub fn generate_identity() -> Result<StaticIdentity, SessionError> {
    let keypair = noise_builder()?.generate_keypair()?;
    Ok(StaticIdentity {
        private: key_array(&keypair.private)?,
        public: key_array(&keypair.public)?,
    })
}

/// An encrypted, mutually identified channel.
pub struct SecureChannel<S> {
    stream: S,
    transport: TransportState,
    remote_static: [u8; 32],
}

impl<S: Read + Write> SecureChannel<S> {
    /// Establishes the initiating side of a Noise XX session.
    ///
    /// # Errors
    ///
    /// Returns an error for I/O, cryptographic, or identity failures.
    pub fn connect(stream: S, identity: &StaticIdentity) -> Result<Self, SessionError> {
        establish(stream, identity, true)
    }

    /// Establishes the responding side of a Noise XX session.
    ///
    /// # Errors
    ///
    /// Returns an error for I/O, cryptographic, or identity failures.
    pub fn accept(stream: S, identity: &StaticIdentity) -> Result<Self, SessionError> {
        establish(stream, identity, false)
    }

    /// Establishes an initiating Noise XX session authenticated by a one-time PSK.
    ///
    /// # Errors
    ///
    /// Returns an error for I/O, cryptographic, identity, or PSK failure.
    pub fn connect_pairing(
        stream: S,
        identity: &StaticIdentity,
        psk: &[u8; 32],
    ) -> Result<Self, SessionError> {
        establish_pairing(stream, identity, psk, true)
    }

    /// Establishes a responding Noise XX session authenticated by a one-time PSK.
    ///
    /// # Errors
    ///
    /// Returns an error for I/O, cryptographic, identity, or PSK failure.
    pub fn accept_pairing(
        stream: S,
        identity: &StaticIdentity,
        psk: &[u8; 32],
    ) -> Result<Self, SessionError> {
        establish_pairing(stream, identity, psk, false)
    }

    #[must_use]
    pub const fn remote_static_key(&self) -> &[u8; 32] {
        &self.remote_static
    }

    /// Requires the peer to match a previously authorized static key.
    ///
    /// # Errors
    ///
    /// Returns an error when the connected peer is not the expected endpoint.
    pub fn require_remote(&self, expected: &[u8; 32]) -> Result<(), SessionError> {
        if self.remote_static == *expected {
            Ok(())
        } else {
            Err(SessionError::InvalidIdentity(
                "the remote endpoint is not authorized",
            ))
        }
    }

    /// Requires the peer to match one member of an authorization set.
    ///
    /// # Errors
    ///
    /// Returns an error when the set is empty or the connected peer is not a
    /// member. Every comparison is evaluated to avoid leaking the matching
    /// entry through early-exit timing.
    pub fn require_remote_any(&self, authorized: &[[u8; 32]]) -> Result<(), SessionError> {
        let mut matched = Choice::from(0);
        for candidate in authorized {
            matched |= self.remote_static.ct_eq(candidate);
        }
        if bool::from(matched) {
            Ok(())
        } else {
            Err(SessionError::InvalidIdentity(
                "the remote endpoint is not authorized",
            ))
        }
    }

    /// Sends one application message as bounded encrypted Noise records.
    ///
    /// # Errors
    ///
    /// Returns an error for oversized messages, encryption failure, or I/O.
    pub fn send(&mut self, message: &[u8]) -> Result<(), SessionError> {
        if message.len() > MAX_MESSAGE_LENGTH {
            return Err(SessionError::MessageTooLarge(message.len()));
        }
        let mut header = [0_u8; 8];
        header[..4].copy_from_slice(&MESSAGE_MAGIC);
        let message_length = u32::try_from(message.len())
            .map_err(|_| SessionError::MessageTooLarge(message.len()))?;
        header[4..].copy_from_slice(&message_length.to_be_bytes());
        self.write_encrypted_record(&header)?;
        for chunk in message.chunks(TRANSPORT_CHUNK_LENGTH) {
            self.write_encrypted_record(chunk)?;
        }
        self.stream.flush()?;
        Ok(())
    }

    /// Receives one complete application message.
    ///
    /// # Errors
    ///
    /// Returns an error for malformed or oversized records, decryption
    /// failure, or I/O.
    pub fn receive(&mut self) -> Result<Vec<u8>, SessionError> {
        let header = self.read_encrypted_record()?;
        if header.len() != 8 || header[..4] != MESSAGE_MAGIC {
            return Err(SessionError::InvalidRecord(
                "invalid session message header",
            ));
        }
        let length = usize::try_from(u32::from_be_bytes([
            header[4], header[5], header[6], header[7],
        ]))
        .map_err(|_| SessionError::InvalidRecord("unsupported message length"))?;
        if length > MAX_MESSAGE_LENGTH {
            return Err(SessionError::MessageTooLarge(length));
        }
        let mut message = Vec::with_capacity(length);
        while message.len() < length {
            let chunk = self.read_encrypted_record()?;
            let remaining = length - message.len();
            if chunk.len() > remaining {
                return Err(SessionError::InvalidRecord(
                    "encrypted record exceeds declared message length",
                ));
            }
            message.extend_from_slice(&chunk);
        }
        Ok(message)
    }

    fn write_encrypted_record(&mut self, plaintext: &[u8]) -> Result<(), SessionError> {
        let mut ciphertext = vec![0_u8; plaintext.len() + 16];
        let length = self.transport.write_message(plaintext, &mut ciphertext)?;
        write_wire_record(&mut self.stream, &ciphertext[..length])?;
        Ok(())
    }

    fn read_encrypted_record(&mut self) -> Result<Vec<u8>, SessionError> {
        let ciphertext = read_wire_record(&mut self.stream)?;
        let mut plaintext = vec![0_u8; ciphertext.len()];
        let length = self.transport.read_message(&ciphertext, &mut plaintext)?;
        plaintext.truncate(length);
        Ok(plaintext)
    }
}

fn establish<S: Read + Write>(
    stream: S,
    identity: &StaticIdentity,
    initiator: bool,
) -> Result<SecureChannel<S>, SessionError> {
    let builder = noise_builder()?.local_private_key(identity.private_key())?;
    establish_with_builder(stream, builder, initiator)
}

fn establish_with_builder<S: Read + Write>(
    mut stream: S,
    builder: Builder<'_>,
    initiator: bool,
) -> Result<SecureChannel<S>, SessionError> {
    let mut handshake = if initiator {
        builder.build_initiator()?
    } else {
        builder.build_responder()?
    };
    let mut buffer = vec![0_u8; NOISE_BUFFER_LENGTH];
    if initiator {
        let length = handshake.write_message(&[], &mut buffer)?;
        write_wire_record(&mut stream, &buffer[..length])?;
        let message = read_wire_record(&mut stream)?;
        handshake.read_message(&message, &mut buffer)?;
        let length = handshake.write_message(&[], &mut buffer)?;
        write_wire_record(&mut stream, &buffer[..length])?;
        stream.flush()?;
    } else {
        let message = read_wire_record(&mut stream)?;
        handshake.read_message(&message, &mut buffer)?;
        let length = handshake.write_message(&[], &mut buffer)?;
        write_wire_record(&mut stream, &buffer[..length])?;
        stream.flush()?;
        let message = read_wire_record(&mut stream)?;
        handshake.read_message(&message, &mut buffer)?;
    }
    let remote_static = key_array(handshake.get_remote_static().ok_or(
        SessionError::InvalidIdentity("peer did not provide a static key"),
    )?)?;
    let transport = handshake.into_transport_mode()?;
    Ok(SecureChannel {
        stream,
        transport,
        remote_static,
    })
}

fn establish_pairing<S: Read + Write>(
    stream: S,
    identity: &StaticIdentity,
    psk: &[u8; 32],
    initiator: bool,
) -> Result<SecureChannel<S>, SessionError> {
    let parameters: NoiseParams = PAIRING_NOISE_PATTERN.parse()?;
    let builder = Builder::new(parameters)
        .local_private_key(identity.private_key())?
        .psk(3, psk)?;
    establish_with_builder(stream, builder, initiator)
}

fn noise_builder() -> Result<Builder<'static>, SessionError> {
    let parameters: NoiseParams = NOISE_PATTERN.parse()?;
    Ok(Builder::new(parameters))
}

fn key_array(key: &[u8]) -> Result<[u8; 32], SessionError> {
    key.try_into()
        .map_err(|_| SessionError::InvalidIdentity("Noise identity key is not 32 bytes"))
}

fn write_wire_record(mut stream: impl Write, message: &[u8]) -> Result<(), SessionError> {
    let length = u16::try_from(message.len())
        .map_err(|_| SessionError::InvalidRecord("Noise record exceeds wire limit"))?;
    stream.write_all(&length.to_be_bytes())?;
    stream.write_all(message)?;
    Ok(())
}

fn read_wire_record(mut stream: impl Read) -> Result<Vec<u8>, SessionError> {
    let mut length = [0_u8; 2];
    stream.read_exact(&mut length)?;
    let mut message = vec![0_u8; usize::from(u16::from_be_bytes(length))];
    stream.read_exact(&mut message)?;
    Ok(message)
}

#[cfg(test)]
mod tests {
    use std::net::{TcpListener, TcpStream};
    use std::thread;

    use super::{SecureChannel, StaticIdentity, generate_identity};

    #[test]
    fn identity_restores_from_its_private_key() {
        let generated = generate_identity().unwrap();
        let restored = StaticIdentity::from_private_key(*generated.private_key());
        assert_eq!(restored.public_key(), generated.public_key());
    }

    #[test]
    fn mutually_identified_channel_round_trips_large_messages() {
        let server_identity = generate_identity().unwrap();
        let client_identity = generate_identity().unwrap();
        let expected_server = *server_identity.public_key();
        let expected_client = *client_identity.public_key();
        let unrelated_client = *generate_identity().unwrap().public_key();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let expected_payload = vec![0x5a; 200_000];
        let server_payload = expected_payload.clone();

        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut channel = SecureChannel::accept(stream, &server_identity).unwrap();
            channel
                .require_remote_any(&[unrelated_client, expected_client])
                .unwrap();
            assert_eq!(channel.receive().unwrap(), server_payload);
            channel.send(b"accepted").unwrap();
        });

        let stream = TcpStream::connect(address).unwrap();
        let mut channel = SecureChannel::connect(stream, &client_identity).unwrap();
        channel.require_remote(&expected_server).unwrap();
        channel.send(&expected_payload).unwrap();
        assert_eq!(channel.receive().unwrap(), b"accepted");
        server.join().unwrap();
    }

    #[test]
    fn rejects_an_unexpected_remote_identity() {
        let server_identity = generate_identity().unwrap();
        let client_identity = generate_identity().unwrap();
        let unrelated_identity = generate_identity().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();

        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            SecureChannel::accept(stream, &server_identity).unwrap()
        });
        let stream = TcpStream::connect(address).unwrap();
        let channel = SecureChannel::connect(stream, &client_identity).unwrap();
        assert!(
            channel
                .require_remote(unrelated_identity.public_key())
                .is_err()
        );
        assert!(channel.require_remote_any(&[]).is_err());
        assert!(
            channel
                .require_remote_any(&[*unrelated_identity.public_key()])
                .is_err()
        );
        drop(channel);
        server.join().unwrap();
    }

    #[test]
    fn pairing_psk_authenticates_and_rejects_the_wrong_invitation() {
        let server_identity = generate_identity().unwrap();
        let client_identity = generate_identity().unwrap();
        let expected_server = *server_identity.public_key();
        let psk = [0x55; 32];
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut channel =
                SecureChannel::accept_pairing(stream, &server_identity, &psk).unwrap();
            assert_eq!(channel.receive().unwrap(), b"pair me");
        });
        let stream = TcpStream::connect(address).unwrap();
        let mut channel = SecureChannel::connect_pairing(stream, &client_identity, &psk).unwrap();
        channel.require_remote(&expected_server).unwrap();
        channel.send(b"pair me").unwrap();
        server.join().unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server_identity = generate_identity().unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            SecureChannel::accept_pairing(stream, &server_identity, &[0x11; 32]).is_err()
        });
        let stream = TcpStream::connect(address).unwrap();
        let mut channel =
            SecureChannel::connect_pairing(stream, &client_identity, &[0x22; 32]).unwrap();
        assert!(channel.receive().is_err());
        assert!(server.join().unwrap());
    }
}
