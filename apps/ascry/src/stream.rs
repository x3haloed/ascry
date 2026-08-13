use std::error::Error;
use std::io::Write as _;
use std::net::TcpListener;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use std::net::TcpStream;
use std::time::{Duration, Instant};

use ascry_protocol::{
    Codec, FrameHeader, MessageType, message_type, read_frame_request, read_input_event,
};
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use ascry_protocol::{InputEvent, PointerButton, write_frame_request, write_input_event};
use ascry_session::{SecureChannel, StaticIdentity};

pub struct AuthorizedPeer<'a> {
    pub name: &'a str,
    pub key: &'a [u8; 32],
}

pub fn serve(
    bind_address: &str,
    target_fps: u32,
    identity: &StaticIdentity,
    authorized_clients: &[AuthorizedPeer<'_>],
    display: Option<&str>,
) -> Result<(), Box<dyn Error>> {
    if target_fps == 0 {
        return Err("target frame rate must be greater than zero".into());
    }
    let listener = TcpListener::bind(bind_address)?;
    println!("host listening on {bind_address}");
    loop {
        let (client, peer) = listener.accept()?;
        match serve_client(
            client,
            peer,
            target_fps,
            identity,
            authorized_clients,
            display,
        ) {
            Ok(()) => println!("viewer {peer} disconnected"),
            Err(error) => eprintln!("viewer {peer} session ended: {error}"),
        }
    }
}

fn serve_client(
    client: std::net::TcpStream,
    peer: std::net::SocketAddr,
    target_fps: u32,
    identity: &StaticIdentity,
    authorized_clients: &[AuthorizedPeer<'_>],
    display: Option<&str>,
) -> Result<(), Box<dyn Error>> {
    client.set_nodelay(true)?;
    let mut channel = SecureChannel::accept(client, identity)?;
    let authorized_keys: Vec<_> = authorized_clients
        .iter()
        .map(|client| *client.key)
        .collect();
    channel.require_remote_any(&authorized_keys)?;
    let authorized_name = authorized_clients
        .iter()
        .find(|client| client.key == channel.remote_static_key())
        .map_or("unknown", |client| client.name);
    println!("authorized viewer '{authorized_name}' connected from {peer}");
    let mut input = ascry_input::open_physical_console(display)?;

    let frame_interval = Duration::from_secs_f64(1.0 / f64::from(target_fps));
    let mut sequence = 0_u64;
    let mut previous_frame_started: Option<Instant> = None;
    let mut previous_frame: Option<(u16, u16, Vec<u8>)> = None;
    loop {
        let request = channel.receive()?;
        match message_type(&request)? {
            MessageType::Input => {
                input.apply(read_input_event(request.as_slice())?)?;
                continue;
            }
            MessageType::FrameRequest => read_frame_request(request.as_slice())?,
            MessageType::Frame => return Err("viewer sent a frame response to the host".into()),
        }
        if let Some(previous) = previous_frame_started {
            if let Some(remaining) = frame_interval.checked_sub(previous.elapsed()) {
                std::thread::sleep(remaining);
            }
        }
        let frame_started = Instant::now();
        previous_frame_started = Some(frame_started);
        let frame = ascry_capture::capture_physical_console(display)?;
        let captured_at = Instant::now();
        let (codec, payload) = encode_frame_update(
            previous_frame.as_ref(),
            frame.width,
            frame.height,
            &frame.rgb,
        )?;
        let encoded_at = Instant::now();
        let header = FrameHeader {
            sequence,
            width: frame.width,
            height: frame.height,
            capture_micros: micros(captured_at.duration_since(frame_started)),
            encode_micros: micros(encoded_at.duration_since(captured_at)),
            payload_length: u32::try_from(payload.len())?,
            codec,
        };
        let mut response = Vec::with_capacity(32 + payload.len());
        header.write_to(&mut response)?;
        response.write_all(&payload)?;
        channel.send(&response)?;
        previous_frame = Some((frame.width, frame.height, frame.rgb));
        sequence = sequence.wrapping_add(1);
    }
}

fn micros(duration: Duration) -> u32 {
    u32::try_from(duration.as_micros()).unwrap_or(u32::MAX)
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
#[allow(
    clippy::too_many_lines,
    reason = "viewer loop remains cohesive until the alpha UI state is extracted"
)]
pub fn view(
    address: &str,
    identity: &StaticIdentity,
    expected_host: &[u8; 32],
) -> Result<(), Box<dyn Error>> {
    use std::collections::HashSet;

    use minifb::{Window, WindowOptions};

    let stream = TcpStream::connect(address)?;
    stream.set_nodelay(true)?;
    let mut channel = SecureChannel::connect(stream, identity)?;
    channel.require_remote(expected_host)?;
    let mut frame_request = Vec::new();
    write_frame_request(&mut frame_request)?;
    let mut window: Option<Window> = None;
    let mut display_pixels = Vec::new();
    let mut interval_started = Instant::now();
    let mut interval_frames = 0_u32;
    let mut interval_updates = 0_u32;
    let mut interval_megabits = 0.0;
    let mut previous_keys = HashSet::new();
    let mut previous_buttons = [false; 3];
    let mut previous_pointer = None;
    let mut was_active = false;

    loop {
        let requested_at = Instant::now();
        channel.send(&frame_request)?;
        let response = channel.receive()?;
        let mut response = response.as_slice();
        let header = FrameHeader::read_from(&mut response)?;
        if response.len() != usize::try_from(header.payload_length)? {
            return Err("frame response does not match its declared payload length".into());
        }
        let payload = response;
        let rgb = if payload.is_empty() {
            None
        } else if header.codec == Codec::QoiRgb {
            interval_updates += 1;
            Some(qoi::decode_to_vec(payload)?.1)
        } else {
            interval_updates += 1;
            apply_region_update(&mut display_pixels, header.width, header.height, payload)?;
            None
        };

        if window.as_ref().is_none_or(|current| {
            current.get_size() != (usize::from(header.width), usize::from(header.height))
        }) {
            window = Some(Window::new(
                "Ascry — physical console",
                usize::from(header.width),
                usize::from(header.height),
                WindowOptions {
                    resize: true,
                    ..WindowOptions::default()
                },
            )?);
        }
        if let Some(rgb) = rgb {
            let expected_rgb_length = usize::from(header.width) * usize::from(header.height) * 3;
            if rgb.len() != expected_rgb_length {
                return Err("decoded frame dimensions do not match its payload".into());
            }
            display_pixels.clear();
            display_pixels.extend(rgb.chunks_exact(3).map(|pixel| {
                u32::from(pixel[0]) << 16 | u32::from(pixel[1]) << 8 | u32::from(pixel[2])
            }));
        }
        if display_pixels.is_empty() {
            return Err("host sent an unchanged marker before the initial frame".into());
        }

        let active_window = window.as_mut().expect("window was created above");
        if !active_window.is_open() {
            send_input(&mut channel, InputEvent::ReleaseAll)?;
            return Ok(());
        }
        active_window.update_with_buffer(
            &display_pixels,
            usize::from(header.width),
            usize::from(header.height),
        )?;
        let is_active = active_window.is_active();
        if is_active {
            send_window_input(
                &mut channel,
                active_window,
                header.width,
                header.height,
                &mut previous_keys,
                &mut previous_buttons,
                &mut previous_pointer,
            )?;
        } else if was_active {
            send_input(&mut channel, InputEvent::ReleaseAll)?;
            previous_keys.clear();
            previous_buttons.fill(false);
            previous_pointer = None;
        }
        was_active = is_active;

        interval_frames += 1;
        interval_megabits += f64::from(header.payload_length + 32) * 8.0 / 1_000_000.0;
        let interval = interval_started.elapsed();
        if interval >= Duration::from_secs(1) {
            let fps = f64::from(interval_frames) / interval.as_secs_f64();
            let updates_per_second = f64::from(interval_updates) / interval.as_secs_f64();
            let megabits = interval_megabits / interval.as_secs_f64();
            println!(
                "poll_fps={fps:.1} update_fps={updates_per_second:.1} bandwidth_mbps={megabits:.2} capture_ms={:.1} encode_ms={:.1} request_to_render_ms={:.1}",
                f64::from(header.capture_micros) / 1_000.0,
                f64::from(header.encode_micros) / 1_000.0,
                requested_at.elapsed().as_secs_f64() * 1_000.0,
            );
            interval_started = Instant::now();
            interval_frames = 0;
            interval_updates = 0;
            interval_megabits = 0.0;
        }
    }
}

fn encode_frame_update(
    previous: Option<&(u16, u16, Vec<u8>)>,
    width: u16,
    height: u16,
    rgb: &[u8],
) -> Result<(Codec, Vec<u8>), Box<dyn Error>> {
    let full = || qoi::encode_to_vec(rgb, u32::from(width), u32::from(height));
    let Some((_, _, old)) = previous.filter(|(old_width, old_height, old)| {
        *old_width == width && *old_height == height && old.len() == rgb.len()
    }) else {
        return Ok((Codec::QoiRgb, full()?));
    };
    let Some((x, y, region_width, region_height)) = changed_bounds(old, rgb, width, height) else {
        return Ok((Codec::QoiRgb, Vec::new()));
    };
    let mut region_rgb =
        Vec::with_capacity(usize::from(region_width) * usize::from(region_height) * 3);
    for row in y..y + region_height {
        let start = (usize::from(row) * usize::from(width) + usize::from(x)) * 3;
        let length = usize::from(region_width) * 3;
        region_rgb.extend_from_slice(&rgb[start..start + length]);
    }
    let encoded_region = qoi::encode_to_vec(
        &region_rgb,
        u32::from(region_width),
        u32::from(region_height),
    )?;
    let mut region_payload = Vec::with_capacity(8 + encoded_region.len());
    for value in [x, y, region_width, region_height] {
        region_payload.extend_from_slice(&value.to_be_bytes());
    }
    region_payload.extend_from_slice(&encoded_region);
    let full_payload = full()?;
    if region_payload.len() < full_payload.len() {
        Ok((Codec::QoiRgbRegion, region_payload))
    } else {
        Ok((Codec::QoiRgb, full_payload))
    }
}

fn changed_bounds(old: &[u8], new: &[u8], width: u16, height: u16) -> Option<(u16, u16, u16, u16)> {
    let mut minimum_x = width;
    let mut minimum_y = height;
    let mut maximum_x = 0;
    let mut maximum_y = 0;
    let mut changed = false;
    for y in 0..height {
        for x in 0..width {
            let offset = (usize::from(y) * usize::from(width) + usize::from(x)) * 3;
            if old[offset..offset + 3] != new[offset..offset + 3] {
                changed = true;
                minimum_x = minimum_x.min(x);
                minimum_y = minimum_y.min(y);
                maximum_x = maximum_x.max(x);
                maximum_y = maximum_y.max(y);
            }
        }
    }
    if changed {
        Some((
            minimum_x,
            minimum_y,
            maximum_x - minimum_x + 1,
            maximum_y - minimum_y + 1,
        ))
    } else {
        None
    }
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn apply_region_update(
    display_pixels: &mut [u32],
    frame_width: u16,
    frame_height: u16,
    payload: &[u8],
) -> Result<(), Box<dyn Error>> {
    if payload.len() < 8
        || display_pixels.len() != usize::from(frame_width) * usize::from(frame_height)
    {
        return Err("region update arrived before a compatible full frame".into());
    }
    let values = |offset| u16::from_be_bytes([payload[offset], payload[offset + 1]]);
    let (x, y, width, height) = (values(0), values(2), values(4), values(6));
    if width == 0
        || height == 0
        || x.checked_add(width).is_none_or(|edge| edge > frame_width)
        || y.checked_add(height).is_none_or(|edge| edge > frame_height)
    {
        return Err("region update lies outside the frame".into());
    }
    let decoded = qoi::decode_to_vec(&payload[8..])?.1;
    if decoded.len() != usize::from(width) * usize::from(height) * 3 {
        return Err("decoded region dimensions do not match its payload".into());
    }
    for row in 0..height {
        for column in 0..width {
            let source = (usize::from(row) * usize::from(width) + usize::from(column)) * 3;
            let destination =
                usize::from(y + row) * usize::from(frame_width) + usize::from(x + column);
            display_pixels[destination] = u32::from(decoded[source]) << 16
                | u32::from(decoded[source + 1]) << 8
                | u32::from(decoded[source + 2]);
        }
    }
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
#[allow(
    clippy::too_many_arguments,
    reason = "input snapshots are explicit until the client state becomes its own type"
)]
fn send_window_input(
    channel: &mut SecureChannel<TcpStream>,
    window: &minifb::Window,
    frame_width: u16,
    frame_height: u16,
    previous_keys: &mut std::collections::HashSet<minifb::Key>,
    previous_buttons: &mut [bool; 3],
    previous_pointer: &mut Option<(u16, u16)>,
) -> Result<(), Box<dyn Error>> {
    use std::collections::HashSet;

    use minifb::{MouseButton, MouseMode};

    let current_keys: HashSet<_> = window.get_keys().into_iter().collect();
    for key in current_keys.difference(previous_keys) {
        if let Some(usage) = key_to_hid_usage(*key) {
            send_input(
                channel,
                InputEvent::Key {
                    usage,
                    pressed: true,
                },
            )?;
        }
    }
    for key in previous_keys.difference(&current_keys) {
        if let Some(usage) = key_to_hid_usage(*key) {
            send_input(
                channel,
                InputEvent::Key {
                    usage,
                    pressed: false,
                },
            )?;
        }
    }
    *previous_keys = current_keys;

    let buttons = [
        (MouseButton::Left, PointerButton::Left),
        (MouseButton::Middle, PointerButton::Middle),
        (MouseButton::Right, PointerButton::Right),
    ];
    for (index, (local, remote)) in buttons.into_iter().enumerate() {
        let pressed = window.get_mouse_down(local);
        if pressed != previous_buttons[index] {
            send_input(
                channel,
                InputEvent::PointerButton {
                    button: remote,
                    pressed,
                },
            )?;
            previous_buttons[index] = pressed;
        }
    }

    if let Some((x, y)) = window.get_mouse_pos(MouseMode::Clamp) {
        let (window_width, window_height) = window.get_size();
        let pointer = (
            normalize_pointer(x, window_width, frame_width),
            normalize_pointer(y, window_height, frame_height),
        );
        if *previous_pointer != Some(pointer) {
            send_input(
                channel,
                InputEvent::PointerMove {
                    x: pointer.0,
                    y: pointer.1,
                },
            )?;
            *previous_pointer = Some(pointer);
        }
    }
    if let Some((horizontal, vertical)) = window.get_scroll_wheel() {
        let horizontal = scroll_steps(horizontal);
        let vertical = scroll_steps(vertical);
        if horizontal != 0 || vertical != 0 {
            send_input(
                channel,
                InputEvent::Scroll {
                    horizontal,
                    vertical,
                },
            )?;
        }
    }
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn send_input(
    channel: &mut SecureChannel<TcpStream>,
    event: InputEvent,
) -> Result<(), Box<dyn Error>> {
    let mut message = Vec::new();
    write_input_event(event, &mut message)?;
    channel.send(&message)?;
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "minifb exposes bounded pointer and wheel positions as f32"
)]
fn normalize_pointer(position: f32, window_extent: usize, _frame_extent: u16) -> u16 {
    if window_extent <= 1 {
        return 0;
    }
    let maximum = (window_extent - 1) as f32;
    let normalized = position.clamp(0.0, maximum) / maximum * f32::from(u16::MAX);
    normalized.round() as u16
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
#[allow(
    clippy::cast_possible_truncation,
    reason = "the rounded wheel value is clamped to the i16 range before conversion"
)]
fn scroll_steps(value: f32) -> i16 {
    value
        .round()
        .clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
#[allow(clippy::too_many_lines, reason = "explicit HID mapping is auditable")]
fn key_to_hid_usage(key: minifb::Key) -> Option<u16> {
    use minifb::Key;
    const LETTERS: [Key; 26] = [
        Key::A,
        Key::B,
        Key::C,
        Key::D,
        Key::E,
        Key::F,
        Key::G,
        Key::H,
        Key::I,
        Key::J,
        Key::K,
        Key::L,
        Key::M,
        Key::N,
        Key::O,
        Key::P,
        Key::Q,
        Key::R,
        Key::S,
        Key::T,
        Key::U,
        Key::V,
        Key::W,
        Key::X,
        Key::Y,
        Key::Z,
    ];
    const DIGITS: [Key; 9] = [
        Key::Key1,
        Key::Key2,
        Key::Key3,
        Key::Key4,
        Key::Key5,
        Key::Key6,
        Key::Key7,
        Key::Key8,
        Key::Key9,
    ];
    const FUNCTIONS: [Key; 12] = [
        Key::F1,
        Key::F2,
        Key::F3,
        Key::F4,
        Key::F5,
        Key::F6,
        Key::F7,
        Key::F8,
        Key::F9,
        Key::F10,
        Key::F11,
        Key::F12,
    ];
    if let Some(index) = LETTERS.iter().position(|candidate| *candidate == key) {
        return Some(0x04 + u16::try_from(index).ok()?);
    }
    if let Some(index) = DIGITS.iter().position(|candidate| *candidate == key) {
        return Some(0x1e + u16::try_from(index).ok()?);
    }
    if let Some(index) = FUNCTIONS.iter().position(|candidate| *candidate == key) {
        return Some(0x3a + u16::try_from(index).ok()?);
    }
    Some(match key {
        Key::Key0 => 0x27,
        Key::Enter => 0x28,
        Key::Escape => 0x29,
        Key::Backspace => 0x2a,
        Key::Tab => 0x2b,
        Key::Space => 0x2c,
        Key::Minus => 0x2d,
        Key::Equal => 0x2e,
        Key::LeftBracket => 0x2f,
        Key::RightBracket => 0x30,
        Key::Backslash => 0x31,
        Key::Semicolon => 0x33,
        Key::Apostrophe => 0x34,
        Key::Backquote => 0x35,
        Key::Comma => 0x36,
        Key::Period => 0x37,
        Key::Slash => 0x38,
        Key::CapsLock => 0x39,
        Key::Insert => 0x49,
        Key::Home => 0x4a,
        Key::PageUp => 0x4b,
        Key::Delete => 0x4c,
        Key::End => 0x4d,
        Key::PageDown => 0x4e,
        Key::Right => 0x4f,
        Key::Left => 0x50,
        Key::Down => 0x51,
        Key::Up => 0x52,
        Key::LeftCtrl => 0xe0,
        Key::LeftShift => 0xe1,
        Key::LeftAlt => 0xe2,
        Key::LeftSuper => 0xe3,
        Key::RightCtrl => 0xe4,
        Key::RightShift => 0xe5,
        Key::RightAlt => 0xe6,
        Key::RightSuper => 0xe7,
        _ => return None,
    })
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
pub fn view(
    _address: &str,
    _identity: &StaticIdentity,
    _expected_host: &[u8; 32],
) -> Result<(), Box<dyn Error>> {
    Err("the prototype viewer is currently available on macOS only".into())
}

#[cfg(test)]
mod tests {
    use super::{Codec, changed_bounds, encode_frame_update};

    #[test]
    fn unchanged_pixels_emit_no_payload() {
        let pixels = vec![7; 4 * 3 * 3];
        let previous = (4, 3, pixels.clone());
        let (codec, payload) = encode_frame_update(Some(&previous), 4, 3, &pixels).unwrap();
        assert_eq!(codec, Codec::QoiRgb);
        assert!(payload.is_empty());
    }

    #[test]
    fn a_small_change_emits_a_region() {
        let old = vec![0; 64 * 64 * 3];
        let mut new = old.clone();
        let offset = (20 * 64 + 10) * 3;
        new[offset..offset + 3].copy_from_slice(&[255, 1, 2]);
        let previous = (64, 64, old);
        let (codec, payload) = encode_frame_update(Some(&previous), 64, 64, &new).unwrap();
        assert_eq!(codec, Codec::QoiRgbRegion);
        assert_eq!(&payload[..8], &[0, 10, 0, 20, 0, 1, 0, 1]);
    }

    #[test]
    fn a_whole_frame_change_emits_a_full_frame() {
        let old = vec![0; 64 * 64 * 3];
        let new = vec![255; 64 * 64 * 3];
        let previous = (64, 64, old);
        let (codec, payload) = encode_frame_update(Some(&previous), 64, 64, &new).unwrap();
        assert_eq!(codec, Codec::QoiRgb);
        assert!(!payload.is_empty());
    }

    #[test]
    fn changed_bounds_enclose_all_changed_pixels() {
        let old = vec![0; 5 * 4 * 3];
        let mut new = old.clone();
        new[(5 + 3) * 3] = 1;
        new[(3 * 5 + 1) * 3 + 2] = 1;
        assert_eq!(changed_bounds(&old, &new, 5, 4), Some((1, 1, 3, 3)));
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    #[test]
    fn region_update_reconstructs_the_new_frame() {
        let old = vec![0; 64 * 64 * 3];
        let mut new = old.clone();
        let offset = (20 * 64 + 10) * 3;
        new[offset..offset + 3].copy_from_slice(&[255, 1, 2]);
        let previous = (64, 64, old);
        let (_, payload) = encode_frame_update(Some(&previous), 64, 64, &new).unwrap();
        let mut display = vec![0; 64 * 64];
        super::apply_region_update(&mut display, 64, 64, &payload).unwrap();
        assert_eq!(display[20 * 64 + 10], 0x00ff_0102);
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    #[test]
    fn region_update_rejects_out_of_bounds_metadata() {
        let payload = [0, 63, 0, 63, 0, 2, 0, 2];
        let mut display = vec![0; 64 * 64];
        assert!(super::apply_region_update(&mut display, 64, 64, &payload).is_err());
    }
}
