use std::error::Error;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::Path;

use ascry_session::StaticIdentity;

pub fn create(path: &Path) -> Result<StaticIdentity, Box<dyn Error>> {
    let identity = ascry_session::generate_identity()?;
    save_new(path, &identity)?;
    Ok(identity)
}

pub fn save_new(path: &Path, identity: &StaticIdentity) -> Result<(), Box<dyn Error>> {
    let encoded = encode_key(identity.private_key());
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(encoded.as_bytes())?;
    file.write_all(b"\n")?;
    file.flush()?;
    Ok(())
}

pub fn load(path: &Path) -> Result<StaticIdentity, Box<dyn Error>> {
    let encoded = fs::read_to_string(path)?;
    let private = decode_key(encoded.trim())?;
    Ok(StaticIdentity::from_private_key(private))
}

pub fn parse_public(encoded: &str) -> Result<[u8; 32], Box<dyn Error>> {
    decode_key(encoded)
}

#[must_use]
pub fn encode_key(key: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(64);
    for byte in key {
        encoded.push(char::from(HEX[usize::from(byte >> 4)]));
        encoded.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    encoded
}

fn decode_key(encoded: &str) -> Result<[u8; 32], Box<dyn Error>> {
    if encoded.len() != 64 {
        return Err("identity keys must contain exactly 64 hexadecimal characters".into());
    }
    let mut key = [0_u8; 32];
    for (index, pair) in encoded.as_bytes().chunks_exact(2).enumerate() {
        key[index] = hex_nibble(pair[0])? << 4 | hex_nibble(pair[1])?;
    }
    Ok(key)
}

fn hex_nibble(byte: u8) -> Result<u8, Box<dyn Error>> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err("identity key contains a non-hexadecimal character".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::{decode_key, encode_key};

    #[test]
    fn key_encoding_round_trips() {
        let key = [0xa5; 32];
        assert_eq!(decode_key(&encode_key(&key)).unwrap(), key);
    }

    #[test]
    fn malformed_keys_are_rejected() {
        assert!(decode_key("abcd").is_err());
        assert!(decode_key(&"z".repeat(64)).is_err());
    }
}
