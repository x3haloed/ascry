//! Wire types for Ascry's versioned prototype frame stream.

use std::io::{self, Read, Write};

const MAGIC: [u8; 4] = *b"ASCR";
// Peers upgrade together. Wire changes increment this version and replace the
// previous format; do not add legacy-version readers or compatibility negotiation.
const VERSION: u16 = 6;
const HEADER_LENGTH: usize = 36;
const REQUEST_LENGTH: usize = 8;
const FRAME_REQUEST_LENGTH: usize = 12;
const INPUT_LENGTH: usize = 16;
const MEDIA_NEGOTIATION_LENGTH: usize = 16;
const CLIPBOARD_HEADER_LENGTH: usize = 12;
pub const MAX_PAYLOAD_LENGTH: u32 = 64 * 1024 * 1024;
pub const MAX_CLIPBOARD_TEXT_LENGTH: usize = 1024 * 1024;
pub const MIN_VIDEO_BITRATE_KBPS: u32 = 250;
pub const MAX_VIDEO_BITRATE_KBPS: u32 = 100_000;

/// Top-level application message type.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MessageType {
    Frame,
    FrameRequest,
    Input,
    Disconnect,
    MediaOffer,
    MediaSelection,
    ClipboardText,
    VideoControl,
}

/// Identifies a complete application message without consuming it.
///
/// # Errors
///
/// Returns an error when the message prefix is missing or unsupported.
pub fn message_type(message: &[u8]) -> io::Result<MessageType> {
    if message.len() < REQUEST_LENGTH
        || message[..4] != MAGIC
        || u16::from_be_bytes([message[4], message[5]]) != VERSION
    {
        return Err(invalid_data("invalid Ascry message prefix"));
    }
    match message[6] {
        1 => Ok(MessageType::Frame),
        2 => Ok(MessageType::FrameRequest),
        3 => Ok(MessageType::Input),
        4 => Ok(MessageType::Disconnect),
        5 => Ok(MessageType::MediaOffer),
        6 => Ok(MessageType::MediaSelection),
        7 => Ok(MessageType::ClipboardText),
        8 => Ok(MessageType::VideoControl),
        _ => Err(invalid_data("unsupported Ascry message type")),
    }
}

/// A negotiated media family. The compatibility family may emit full-frame or
/// changed-region QOI updates; video families use inter-frame bitstreams.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum MediaMode {
    AdaptiveQoi = 1,
    H264 = 2,
    Hevc = 3,
    Av1 = 4,
}

impl MediaMode {
    #[must_use]
    pub const fn flag(self) -> u32 {
        1 << (self as u8 - 1)
    }
}

/// Receiver limits and media families offered for one authenticated session.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MediaOffer {
    pub modes: u32,
    pub maximum_width: u16,
    pub maximum_height: u16,
    pub maximum_fps: u8,
}

impl MediaOffer {
    #[must_use]
    pub fn supports(self, mode: MediaMode) -> bool {
        self.modes & mode.flag() != 0
    }
}

/// Host selection constrained by the receiver's authenticated offer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MediaSelection {
    pub mode: MediaMode,
    pub maximum_width: u16,
    pub maximum_height: u16,
    pub maximum_fps: u8,
}

/// Writes receiver media capabilities.
///
/// # Errors
///
/// Returns an error for invalid limits, unsupported mode bits, or failed I/O.
pub fn write_media_offer(offer: MediaOffer, mut writer: impl Write) -> io::Result<()> {
    validate_media_limits(offer.maximum_width, offer.maximum_height, offer.maximum_fps)?;
    if offer.modes == 0 || offer.modes & !0x0f != 0 {
        return Err(invalid_data("media offer contains unsupported modes"));
    }
    let mut bytes = [0_u8; MEDIA_NEGOTIATION_LENGTH];
    write_prefix(&mut bytes, 5);
    bytes[7] = offer.maximum_fps;
    bytes[8..10].copy_from_slice(&offer.maximum_width.to_be_bytes());
    bytes[10..12].copy_from_slice(&offer.maximum_height.to_be_bytes());
    bytes[12..16].copy_from_slice(&offer.modes.to_be_bytes());
    writer.write_all(&bytes)
}

/// Reads and validates receiver media capabilities.
///
/// # Errors
///
/// Returns an error for malformed capabilities, unsupported values, or failed I/O.
pub fn read_media_offer(mut reader: impl Read) -> io::Result<MediaOffer> {
    let mut bytes = [0_u8; MEDIA_NEGOTIATION_LENGTH];
    reader.read_exact(&mut bytes)?;
    validate_prefix(&bytes, 5)?;
    let offer = MediaOffer {
        maximum_fps: bytes[7],
        maximum_width: u16::from_be_bytes([bytes[8], bytes[9]]),
        maximum_height: u16::from_be_bytes([bytes[10], bytes[11]]),
        modes: u32::from_be_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]),
    };
    validate_media_limits(offer.maximum_width, offer.maximum_height, offer.maximum_fps)?;
    if offer.modes == 0 || offer.modes & !0x0f != 0 {
        return Err(invalid_data("media offer contains unsupported modes"));
    }
    Ok(offer)
}

/// Writes the host's selected media family and limits.
///
/// # Errors
///
/// Returns an error for invalid limits or failed I/O.
pub fn write_media_selection(selection: MediaSelection, mut writer: impl Write) -> io::Result<()> {
    validate_media_limits(
        selection.maximum_width,
        selection.maximum_height,
        selection.maximum_fps,
    )?;
    let mut bytes = [0_u8; MEDIA_NEGOTIATION_LENGTH];
    write_prefix(&mut bytes, 6);
    bytes[7] = selection.mode as u8;
    bytes[8] = selection.maximum_fps;
    bytes[10..12].copy_from_slice(&selection.maximum_width.to_be_bytes());
    bytes[12..14].copy_from_slice(&selection.maximum_height.to_be_bytes());
    writer.write_all(&bytes)
}

/// Reads and validates the selected media family and limits.
///
/// # Errors
///
/// Returns an error for malformed or unsupported selection values or failed I/O.
pub fn read_media_selection(mut reader: impl Read) -> io::Result<MediaSelection> {
    let mut bytes = [0_u8; MEDIA_NEGOTIATION_LENGTH];
    reader.read_exact(&mut bytes)?;
    validate_prefix(&bytes, 6)?;
    if bytes[9] != 0 || bytes[14..].iter().any(|byte| *byte != 0) {
        return Err(invalid_data("media selection reserved bytes are nonzero"));
    }
    let mode = match bytes[7] {
        1 => MediaMode::AdaptiveQoi,
        2 => MediaMode::H264,
        3 => MediaMode::Hevc,
        4 => MediaMode::Av1,
        _ => return Err(invalid_data("media selection contains an unsupported mode")),
    };
    let selection = MediaSelection {
        mode,
        maximum_fps: bytes[8],
        maximum_width: u16::from_be_bytes([bytes[10], bytes[11]]),
        maximum_height: u16::from_be_bytes([bytes[12], bytes[13]]),
    };
    validate_media_limits(
        selection.maximum_width,
        selection.maximum_height,
        selection.maximum_fps,
    )?;
    Ok(selection)
}

fn validate_media_limits(width: u16, height: u16, fps: u8) -> io::Result<()> {
    if width == 0 || height == 0 || !(2..=240).contains(&fps) {
        return Err(invalid_data("invalid media dimensions or cadence"));
    }
    Ok(())
}

fn write_prefix(bytes: &mut [u8], message_type: u8) {
    bytes[..4].copy_from_slice(&MAGIC);
    bytes[4..6].copy_from_slice(&VERSION.to_be_bytes());
    bytes[6] = message_type;
}

fn validate_prefix(bytes: &[u8], expected_type: u8) -> io::Result<()> {
    if bytes.len() < REQUEST_LENGTH
        || bytes[..4] != MAGIC
        || u16::from_be_bytes([bytes[4], bytes[5]]) != VERSION
        || bytes[6] != expected_type
    {
        return Err(invalid_data("invalid Ascry media negotiation message"));
    }
    Ok(())
}

/// Writes viewer visibility; repeat periodically as liveness while suspended.
/// # Errors
/// Returns an I/O error when the writer fails.
pub fn write_video_control(visible: bool, mut writer: impl Write) -> io::Result<()> {
    let mut bytes = [0_u8; REQUEST_LENGTH];
    write_prefix(&mut bytes, 8);
    bytes[7] = u8::from(visible);
    writer.write_all(&bytes)
}

/// Reads one exact visibility/liveness message.
/// # Errors
/// Returns an error for a malformed prefix, state, or length.
pub fn read_video_control(message: &[u8]) -> io::Result<bool> {
    validate_prefix(message, 8)?;
    if message.len() != REQUEST_LENGTH || message[7] > 1 {
        return Err(invalid_data("invalid viewer visibility control"));
    }
    Ok(message[7] == 1)
}

/// Writes an authenticated request to end the application session cleanly.
///
/// # Errors
///
/// Returns an I/O error when the destination cannot accept the message.
pub fn write_disconnect(mut writer: impl Write) -> io::Result<()> {
    let mut bytes = [0_u8; REQUEST_LENGTH];
    bytes[..4].copy_from_slice(&MAGIC);
    bytes[4..6].copy_from_slice(&VERSION.to_be_bytes());
    bytes[6] = 4;
    writer.write_all(&bytes)
}

/// Validates an authenticated clean-disconnect message.
///
/// # Errors
///
/// Returns an error for truncated, extended, or malformed messages.
pub fn read_disconnect(message: &[u8]) -> io::Result<()> {
    if message.len() != REQUEST_LENGTH
        || message[..4] != MAGIC
        || u16::from_be_bytes([message[4], message[5]]) != VERSION
        || message[6] != 4
        || message[7] != 0
    {
        return Err(invalid_data("invalid Ascry disconnect message"));
    }
    Ok(())
}

/// Writes bounded UTF-8 text for an authenticated remote paste operation.
///
/// # Errors
///
/// Returns an error when the text is empty, exceeds one MiB, or cannot be written.
pub fn write_clipboard_text(text: &str, mut writer: impl Write) -> io::Result<()> {
    if text.is_empty() || text.len() > MAX_CLIPBOARD_TEXT_LENGTH {
        return Err(invalid_data(
            "clipboard text must contain 1 to 1048576 UTF-8 bytes",
        ));
    }
    let length = u32::try_from(text.len())
        .map_err(|_| invalid_data("clipboard text length cannot be represented"))?;
    let mut header = [0_u8; CLIPBOARD_HEADER_LENGTH];
    write_prefix(&mut header, 7);
    header[8..12].copy_from_slice(&length.to_be_bytes());
    writer.write_all(&header)?;
    writer.write_all(text.as_bytes())
}

/// Reads one exact bounded authenticated UTF-8 clipboard message.
///
/// # Errors
///
/// Returns an error for malformed framing, invalid UTF-8, or an out-of-range length.
pub fn read_clipboard_text(message: &[u8]) -> io::Result<&str> {
    if message.len() < CLIPBOARD_HEADER_LENGTH {
        return Err(invalid_data("clipboard message is truncated"));
    }
    validate_prefix(message, 7)?;
    if message[7] != 0 {
        return Err(invalid_data("clipboard message reserved byte is nonzero"));
    }
    let length = usize::try_from(u32::from_be_bytes([
        message[8],
        message[9],
        message[10],
        message[11],
    ]))
    .map_err(|_| invalid_data("clipboard text length cannot be represented"))?;
    if length == 0 || length > MAX_CLIPBOARD_TEXT_LENGTH {
        return Err(invalid_data(
            "clipboard text length is outside supported bounds",
        ));
    }
    if message.len() != CLIPBOARD_HEADER_LENGTH + length {
        return Err(invalid_data(
            "clipboard message length does not match its payload",
        ));
    }
    std::str::from_utf8(&message[CLIPBOARD_HEADER_LENGTH..])
        .map_err(|_| invalid_data("clipboard text is not valid UTF-8"))
}

/// Pointer buttons with stable cross-platform wire values.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[repr(u8)]
pub enum PointerButton {
    Left = 1,
    Middle = 2,
    Right = 3,
}

/// Input authorized for delivery to the host's physical-console session.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InputEvent {
    /// Absolute position normalized across the full `u16` range.
    PointerMove { x: u16, y: u16 },
    PointerButton {
        button: PointerButton,
        pressed: bool,
    },
    /// Discrete wheel steps; positive vertical values scroll upward.
    Scroll { horizontal: i16, vertical: i16 },
    /// USB HID keyboard usage from page 0x07.
    Key { usage: u16, pressed: bool },
    /// Releases every key and pointer button held by this remote session.
    ReleaseAll,
}

/// Receiver-selected cadence and bitrate ceilings for the next current frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrameRequest {
    pub target_fps: u8,
    pub target_bitrate_kbps: u32,
}

/// Writes one fixed-size input message.
///
/// # Errors
///
/// Returns an I/O error when the destination cannot accept the message.
pub fn write_input_event(event: InputEvent, mut writer: impl Write) -> io::Result<()> {
    let mut bytes = [0_u8; INPUT_LENGTH];
    bytes[..4].copy_from_slice(&MAGIC);
    bytes[4..6].copy_from_slice(&VERSION.to_be_bytes());
    bytes[6] = 3;
    match event {
        InputEvent::PointerMove { x, y } => {
            bytes[7] = 1;
            bytes[8..10].copy_from_slice(&x.to_be_bytes());
            bytes[10..12].copy_from_slice(&y.to_be_bytes());
        }
        InputEvent::PointerButton { button, pressed } => {
            bytes[7] = 2;
            bytes[8] = button as u8;
            bytes[9] = u8::from(pressed);
        }
        InputEvent::Scroll {
            horizontal,
            vertical,
        } => {
            bytes[7] = 3;
            bytes[8..10].copy_from_slice(&horizontal.to_be_bytes());
            bytes[10..12].copy_from_slice(&vertical.to_be_bytes());
        }
        InputEvent::Key { usage, pressed } => {
            bytes[7] = 4;
            bytes[8..10].copy_from_slice(&usage.to_be_bytes());
            bytes[10] = u8::from(pressed);
        }
        InputEvent::ReleaseAll => bytes[7] = 5,
    }
    writer.write_all(&bytes)
}

/// Reads and validates one fixed-size input message.
///
/// # Errors
///
/// Returns an error for truncated, malformed, or unsupported input.
pub fn read_input_event(mut reader: impl Read) -> io::Result<InputEvent> {
    let mut bytes = [0_u8; INPUT_LENGTH];
    reader.read_exact(&mut bytes)?;
    if bytes[..4] != MAGIC || u16::from_be_bytes([bytes[4], bytes[5]]) != VERSION || bytes[6] != 3 {
        return Err(invalid_data("invalid Ascry input message"));
    }
    let event = match bytes[7] {
        1 if bytes[12..].iter().all(|byte| *byte == 0) => InputEvent::PointerMove {
            x: u16::from_be_bytes([bytes[8], bytes[9]]),
            y: u16::from_be_bytes([bytes[10], bytes[11]]),
        },
        2 if bytes[9] <= 1 && bytes[10..].iter().all(|byte| *byte == 0) => {
            let button = match bytes[8] {
                1 => PointerButton::Left,
                2 => PointerButton::Middle,
                3 => PointerButton::Right,
                _ => return Err(invalid_data("unsupported pointer button")),
            };
            InputEvent::PointerButton {
                button,
                pressed: bytes[9] == 1,
            }
        }
        3 if bytes[12..].iter().all(|byte| *byte == 0) => InputEvent::Scroll {
            horizontal: i16::from_be_bytes([bytes[8], bytes[9]]),
            vertical: i16::from_be_bytes([bytes[10], bytes[11]]),
        },
        4 if bytes[10] <= 1 && bytes[11..].iter().all(|byte| *byte == 0) => InputEvent::Key {
            usage: u16::from_be_bytes([bytes[8], bytes[9]]),
            pressed: bytes[10] == 1,
        },
        5 if bytes[8..].iter().all(|byte| *byte == 0) => InputEvent::ReleaseAll,
        _ => return Err(invalid_data("unsupported or malformed input event")),
    };
    Ok(event)
}

/// Requests the next current frame from a host.
///
/// Receiver-driven requests provide backpressure: a host cannot queue stale
/// frames while a viewer is busy decoding or rendering.
///
/// # Errors
///
/// Returns an I/O error when the request cannot be written.
pub fn write_frame_request(request: FrameRequest, mut writer: impl Write) -> io::Result<()> {
    if !(2..=240).contains(&request.target_fps) {
        return Err(invalid_data(
            "frame request target must be between 2 and 240 fps",
        ));
    }
    if !(MIN_VIDEO_BITRATE_KBPS..=MAX_VIDEO_BITRATE_KBPS).contains(&request.target_bitrate_kbps) {
        return Err(invalid_data(
            "frame request bitrate is outside supported bounds",
        ));
    }
    let mut bytes = [0_u8; FRAME_REQUEST_LENGTH];
    bytes[0..4].copy_from_slice(&MAGIC);
    bytes[4..6].copy_from_slice(&VERSION.to_be_bytes());
    bytes[6] = 2; // Frame request.
    bytes[7] = request.target_fps;
    bytes[8..12].copy_from_slice(&request.target_bitrate_kbps.to_be_bytes());
    writer.write_all(&bytes)
}

/// Reads and validates a request for the next current frame.
///
/// # Errors
///
/// Returns an I/O error for truncated or unsupported input.
pub fn read_frame_request(mut reader: impl Read) -> io::Result<FrameRequest> {
    let mut bytes = [0_u8; FRAME_REQUEST_LENGTH];
    reader.read_exact(&mut bytes)?;
    if bytes[0..4] != MAGIC
        || u16::from_be_bytes([bytes[4], bytes[5]]) != VERSION
        || bytes[6] != 2
        || !(2..=240).contains(&bytes[7])
        || !(MIN_VIDEO_BITRATE_KBPS..=MAX_VIDEO_BITRATE_KBPS).contains(&u32::from_be_bytes([
            bytes[8], bytes[9], bytes[10], bytes[11],
        ]))
    {
        return Err(invalid_data("invalid Ascry frame request"));
    }
    Ok(FrameRequest {
        target_fps: bytes[7],
        target_bitrate_kbps: u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]),
    })
}

/// Payload representation used for a video frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Codec {
    QoiRgb = 1,
    /// QOI RGB pixels for one rectangular region, prefixed by x/y/width/height.
    QoiRgbRegion = 2,
    /// Annex-B H.264 access unit for one inter-frame video stream.
    H264 = 3,
}

/// Metadata preceding each full-frame or changed-region update.
///
/// A zero `payload_length` means the captured pixels are identical to the
/// preceding frame. The receiver keeps displaying its current pixels.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrameHeader {
    pub sequence: u64,
    pub width: u16,
    pub height: u16,
    /// Deliberate capture-change waiting, excluded from delivery-overload decisions.
    pub source_wait_micros: u32,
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
        bytes[32..36].copy_from_slice(&self.source_wait_micros.to_be_bytes());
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
            2 => Codec::QoiRgbRegion,
            3 => Codec::H264,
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
            source_wait_micros: u32::from_be_bytes([bytes[32], bytes[33], bytes[34], bytes[35]]),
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
    use super::{
        Codec, FrameHeader, FrameRequest, InputEvent, MAX_CLIPBOARD_TEXT_LENGTH,
        MAX_PAYLOAD_LENGTH, MAX_VIDEO_BITRATE_KBPS, MIN_VIDEO_BITRATE_KBPS, MediaMode, MediaOffer,
        MediaSelection, MessageType, PointerButton, message_type, read_clipboard_text,
        read_disconnect, read_frame_request, read_input_event, read_media_offer,
        read_media_selection, write_clipboard_text, write_disconnect, write_frame_request,
        write_input_event, write_media_offer, write_media_selection,
    };

    #[test]
    fn visibility_liveness_is_exact_and_rejects_unknown_state() {
        for visible in [false, true] {
            let mut wire = Vec::new();
            super::write_video_control(visible, &mut wire).unwrap();
            assert_eq!(message_type(&wire).unwrap(), MessageType::VideoControl);
            assert_eq!(super::read_video_control(&wire).unwrap(), visible);
            let mut invalid = wire.clone();
            invalid[7] = 2;
            assert!(super::read_video_control(&invalid).is_err());
            wire.push(0);
            assert!(super::read_video_control(&wire).is_err());
        }
    }
    #[test]
    fn previous_wire_version_is_rejected() {
        let mut wire = Vec::new();
        super::write_video_control(true, &mut wire).unwrap();
        wire[4..6].copy_from_slice(&5_u16.to_be_bytes());
        assert!(message_type(&wire).is_err());
        assert!(super::read_video_control(&wire).is_err());
    }

    #[test]
    fn frame_request_round_trips() {
        let mut wire = Vec::new();
        write_frame_request(
            FrameRequest {
                target_fps: 24,
                target_bitrate_kbps: 8_000,
            },
            &mut wire,
        )
        .unwrap();
        assert_eq!(message_type(&wire).unwrap(), MessageType::FrameRequest);
        assert_eq!(
            read_frame_request(wire.as_slice()).unwrap(),
            FrameRequest {
                target_fps: 24,
                target_bitrate_kbps: 8_000,
            }
        );
        assert!(
            write_frame_request(
                FrameRequest {
                    target_fps: 24,
                    target_bitrate_kbps: MIN_VIDEO_BITRATE_KBPS - 1,
                },
                Vec::new(),
            )
            .is_err()
        );
        assert!(
            write_frame_request(
                FrameRequest {
                    target_fps: 24,
                    target_bitrate_kbps: MAX_VIDEO_BITRATE_KBPS + 1,
                },
                Vec::new(),
            )
            .is_err()
        );
    }

    #[test]
    fn disconnect_is_exact_and_distinct() {
        let mut wire = Vec::new();
        write_disconnect(&mut wire).unwrap();
        assert_eq!(message_type(&wire).unwrap(), MessageType::Disconnect);
        read_disconnect(&wire).unwrap();
        wire.push(0);
        assert!(read_disconnect(&wire).is_err());
    }

    #[test]
    fn clipboard_text_is_bounded_exact_utf8() {
        let expected = "hello from macOS — λ";
        let mut wire = Vec::new();
        write_clipboard_text(expected, &mut wire).unwrap();
        assert_eq!(message_type(&wire).unwrap(), MessageType::ClipboardText);
        assert_eq!(read_clipboard_text(&wire).unwrap(), expected);

        let mut extended = wire.clone();
        extended.push(0);
        assert!(read_clipboard_text(&extended).is_err());
        wire[7] = 1;
        assert!(read_clipboard_text(&wire).is_err());
        assert!(write_clipboard_text("", Vec::new()).is_err());
        assert!(
            write_clipboard_text(&"x".repeat(MAX_CLIPBOARD_TEXT_LENGTH + 1), Vec::new()).is_err()
        );

        let invalid_utf8 = [b'A', b'S', b'C', b'R', 0, 5, 7, 0, 0, 0, 0, 1, 0xff];
        assert!(read_clipboard_text(&invalid_utf8).is_err());
    }

    #[test]
    fn media_offer_and_selection_round_trip() {
        let offer = MediaOffer {
            modes: MediaMode::AdaptiveQoi.flag() | MediaMode::H264.flag() | MediaMode::Hevc.flag(),
            maximum_width: 3840,
            maximum_height: 2160,
            maximum_fps: 120,
        };
        let mut wire = Vec::new();
        write_media_offer(offer, &mut wire).unwrap();
        assert_eq!(message_type(&wire).unwrap(), MessageType::MediaOffer);
        assert_eq!(read_media_offer(wire.as_slice()).unwrap(), offer);
        assert!(offer.supports(MediaMode::H264));
        assert!(!offer.supports(MediaMode::Av1));

        let selection = MediaSelection {
            mode: MediaMode::H264,
            maximum_width: 2560,
            maximum_height: 1440,
            maximum_fps: 60,
        };
        wire.clear();
        write_media_selection(selection, &mut wire).unwrap();
        assert_eq!(message_type(&wire).unwrap(), MessageType::MediaSelection);
        assert_eq!(read_media_selection(wire.as_slice()).unwrap(), selection);
    }

    #[test]
    fn media_negotiation_rejects_invalid_limits_modes_and_reserved_bytes() {
        let invalid = MediaOffer {
            modes: MediaMode::AdaptiveQoi.flag(),
            maximum_width: 1920,
            maximum_height: 1080,
            maximum_fps: 1,
        };
        assert!(write_media_offer(invalid, Vec::new()).is_err());

        let valid = MediaOffer {
            maximum_fps: 60,
            ..invalid
        };
        let mut wire = Vec::new();
        write_media_offer(valid, &mut wire).unwrap();
        wire[15] |= 0x80;
        assert!(read_media_offer(wire.as_slice()).is_err());

        wire.clear();
        write_media_selection(
            MediaSelection {
                mode: MediaMode::AdaptiveQoi,
                maximum_width: 1920,
                maximum_height: 1080,
                maximum_fps: 60,
            },
            &mut wire,
        )
        .unwrap();
        wire[9] = 1;
        assert!(read_media_selection(wire.as_slice()).is_err());
    }

    #[test]
    fn input_events_round_trip() {
        let events = [
            InputEvent::PointerMove { x: 1234, y: 5678 },
            InputEvent::PointerButton {
                button: PointerButton::Left,
                pressed: true,
            },
            InputEvent::Scroll {
                horizontal: -2,
                vertical: 3,
            },
            InputEvent::Key {
                usage: 0x04,
                pressed: true,
            },
            InputEvent::ReleaseAll,
        ];
        for expected in events {
            let mut wire = Vec::new();
            write_input_event(expected, &mut wire).unwrap();
            assert_eq!(message_type(&wire).unwrap(), MessageType::Input);
            assert_eq!(read_input_event(wire.as_slice()).unwrap(), expected);
        }
    }

    #[test]
    fn malformed_input_state_is_rejected() {
        let mut wire = Vec::new();
        write_input_event(
            InputEvent::PointerButton {
                button: PointerButton::Right,
                pressed: true,
            },
            &mut wire,
        )
        .unwrap();
        wire[9] = 2;
        assert!(read_input_event(wire.as_slice()).is_err());
    }

    #[test]
    fn frame_header_round_trips() {
        let expected = FrameHeader {
            sequence: 42,
            width: 1920,
            height: 1080,
            source_wait_micros: 400_000,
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
            source_wait_micros: 0,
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
            source_wait_micros: 0,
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
