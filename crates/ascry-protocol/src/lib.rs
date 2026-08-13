//! Wire types for Ascry's versioned prototype frame stream.

use std::io::{self, Read, Write};

const MAGIC: [u8; 4] = *b"ASCR";
const VERSION: u16 = 1;
const HEADER_LENGTH: usize = 32;
const REQUEST_LENGTH: usize = 8;
pub const MAX_PAYLOAD_LENGTH: u32 = 64 * 1024 * 1024;

/// Requests the next current frame from a host.
///
/// Receiver-driven requests provide backpressure: a host cannot queue stale
/// frames while a viewer is busy decoding or rendering.
///
/// # Errors
///
/// Returns an I/O error when the request cannot be written.
pub fn write_frame_request(mut writer: impl Write) -> io::Result<()> {
    let mut bytes = [0_u8; REQUEST_LENGTH];
    bytes[0..4].copy_from_slice(&MAGIC);
    bytes[4..6].copy_from_slice(&VERSION.to_be_bytes());
    bytes[6] = 2; // Frame request.
    writer.write_all(&bytes)
}

/// Reads and validates a request for the next current frame.
///
/// # Errors
///
/// Returns an I/O error for truncated or unsupported input.
pub fn read_frame_request(mut reader: impl Read) -> io::Result<()> {
    let mut bytes = [0_u8; REQUEST_LENGTH];
    reader.read_exact(&mut bytes)?;
    if bytes[0..4] != MAGIC
        || u16::from_be_bytes([bytes[4], bytes[5]]) != VERSION
        || bytes[6] != 2
        || bytes[7] != 0
    {
        return Err(invalid_data("invalid Ascry frame request"));
    }
    Ok(())
}

/// Payload representation used for a video frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Codec {
    QoiRgb = 1,
}

/// Metadata preceding each independently decodable frame.
///
/// A zero `payload_length` means the captured pixels are identical to the
/// preceding frame. The receiver keeps displaying its current pixels.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrameHeader {
    pub sequence: u64,
    pub width: u16,
    pub height: u16,
    pub capture_micros: u32,
    pub encode_micros: u32,
    pub payload_length: u32,
    pub codec: Codec,
}

impl FrameHeader {
    /// Writes this header in the stable network-byte-order wire format.
    ///
    /// # Errors
    ///
    /// Returns an I/O error when the destination cannot accept the header.
    pub fn write_to(self, mut writer: impl Write) -> io::Result<()> {
        let mut bytes = [0_u8; HEADER_LENGTH];
        bytes[0..4].copy_from_slice(&MAGIC);
        bytes[4..6].copy_from_slice(&VERSION.to_be_bytes());
        bytes[6] = 1; // Frame message.
        bytes[7] = self.codec as u8;
        bytes[8..16].copy_from_slice(&self.sequence.to_be_bytes());
        bytes[16..18].copy_from_slice(&self.width.to_be_bytes());
        bytes[18..20].copy_from_slice(&self.height.to_be_bytes());
        bytes[20..24].copy_from_slice(&self.capture_micros.to_be_bytes());
        bytes[24..28].copy_from_slice(&self.encode_micros.to_be_bytes());
        bytes[28..32].copy_from_slice(&self.payload_length.to_be_bytes());
        writer.write_all(&bytes)
    }

    /// Reads and validates one frame header.
    ///
    /// # Errors
    ///
    /// Returns an I/O error for truncated, unsupported, or excessive input.
    pub fn read_from(mut reader: impl Read) -> io::Result<Self> {
        let mut bytes = [0_u8; HEADER_LENGTH];
        reader.read_exact(&mut bytes)?;
        if bytes[0..4] != MAGIC {
            return Err(invalid_data("invalid Ascry stream magic"));
        }
        if u16::from_be_bytes([bytes[4], bytes[5]]) != VERSION {
            return Err(invalid_data("unsupported Ascry stream version"));
        }
        if bytes[6] != 1 {
            return Err(invalid_data("unsupported Ascry message type"));
        }
        let codec = match bytes[7] {
            1 => Codec::QoiRgb,
            _ => return Err(invalid_data("unsupported Ascry frame codec")),
        };
        let payload_length = u32::from_be_bytes([bytes[28], bytes[29], bytes[30], bytes[31]]);
        if payload_length > MAX_PAYLOAD_LENGTH {
            return Err(invalid_data("Ascry frame payload exceeds safety limit"));
        }
        Ok(Self {
            sequence: u64::from_be_bytes([
                bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14],
                bytes[15],
            ]),
            width: u16::from_be_bytes([bytes[16], bytes[17]]),
            height: u16::from_be_bytes([bytes[18], bytes[19]]),
            capture_micros: u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]),
            encode_micros: u32::from_be_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]),
            payload_length,
            codec,
        })
    }
}

fn invalid_data(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::{Codec, FrameHeader, MAX_PAYLOAD_LENGTH, read_frame_request, write_frame_request};

    #[test]
    fn frame_request_round_trips() {
        let mut wire = Vec::new();
        write_frame_request(&mut wire).unwrap();
        read_frame_request(wire.as_slice()).unwrap();
    }

    #[test]
    fn frame_header_round_trips() {
        let expected = FrameHeader {
            sequence: 42,
            width: 1920,
            height: 1080,
            capture_micros: 12_345,
            encode_micros: 6_789,
            payload_length: 456_789,
            codec: Codec::QoiRgb,
        };
        let mut wire = Vec::new();
        expected.write_to(&mut wire).unwrap();
        assert_eq!(FrameHeader::read_from(wire.as_slice()).unwrap(), expected);
    }

    #[test]
    fn excessive_payload_is_rejected_before_allocation() {
        let header = FrameHeader {
            sequence: 1,
            width: 1,
            height: 1,
            capture_micros: 0,
            encode_micros: 0,
            payload_length: MAX_PAYLOAD_LENGTH + 1,
            codec: Codec::QoiRgb,
        };
        let mut wire = Vec::new();
        header.write_to(&mut wire).unwrap();
        assert!(FrameHeader::read_from(wire.as_slice()).is_err());
    }

    #[test]
    fn unchanged_frame_is_represented_without_a_payload() {
        let expected = FrameHeader {
            sequence: 2,
            width: 1024,
            height: 768,
            capture_micros: 17_000,
            encode_micros: 0,
            payload_length: 0,
            codec: Codec::QoiRgb,
        };
        let mut wire = Vec::new();
        expected.write_to(&mut wire).unwrap();
        assert_eq!(FrameHeader::read_from(wire.as_slice()).unwrap(), expected);
    }
}
