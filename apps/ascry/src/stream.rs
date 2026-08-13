use std::error::Error;
use std::io::Write as _;
use std::net::TcpListener;
#[cfg(target_os = "macos")]
use std::net::TcpStream;
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
use ascry_protocol::write_frame_request;
use ascry_protocol::{Codec, FrameHeader, read_frame_request};
use ascry_session::{SecureChannel, StaticIdentity};

pub fn serve(
    bind_address: &str,
    target_fps: u32,
    identity: &StaticIdentity,
    authorized_client: &[u8; 32],
) -> Result<(), Box<dyn Error>> {
    if target_fps == 0 {
        return Err("target frame rate must be greater than zero".into());
    }
    let listener = TcpListener::bind(bind_address)?;
    println!("prototype host listening on {bind_address}");
    let (client, peer) = listener.accept()?;
    client.set_nodelay(true)?;
    let mut channel = SecureChannel::accept(client, identity)?;
    channel.require_remote(authorized_client)?;
    println!("authorized viewer connected from {peer}");

    let frame_interval = Duration::from_secs_f64(1.0 / f64::from(target_fps));
    let mut sequence = 0_u64;
    let mut previous_frame_started: Option<Instant> = None;
    let mut previous_frame: Option<(u16, u16, Vec<u8>)> = None;
    loop {
        let request = channel.receive()?;
        read_frame_request(request.as_slice())?;
        if let Some(previous) = previous_frame_started {
            if let Some(remaining) = frame_interval.checked_sub(previous.elapsed()) {
                std::thread::sleep(remaining);
            }
        }
        let frame_started = Instant::now();
        previous_frame_started = Some(frame_started);
        let frame = ascry_capture::capture_physical_console(None)?;
        let captured_at = Instant::now();
        let unchanged = previous_frame.as_ref().is_some_and(|previous| {
            previous.0 == frame.width && previous.1 == frame.height && previous.2 == frame.rgb
        });
        let payload = if unchanged {
            Vec::new()
        } else {
            qoi::encode_to_vec(&frame.rgb, u32::from(frame.width), u32::from(frame.height))?
        };
        let encoded_at = Instant::now();
        let header = FrameHeader {
            sequence,
            width: frame.width,
            height: frame.height,
            capture_micros: micros(captured_at.duration_since(frame_started)),
            encode_micros: micros(encoded_at.duration_since(captured_at)),
            payload_length: u32::try_from(payload.len())?,
            codec: Codec::QoiRgb,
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

#[cfg(target_os = "macos")]
pub fn view(
    address: &str,
    identity: &StaticIdentity,
    expected_host: &[u8; 32],
) -> Result<(), Box<dyn Error>> {
    use minifb::{Key, Window, WindowOptions};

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
        } else {
            interval_updates += 1;
            Some(qoi::decode_to_vec(payload)?.1)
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
        if !active_window.is_open() || active_window.is_key_down(Key::Escape) {
            return Ok(());
        }
        active_window.update_with_buffer(
            &display_pixels,
            usize::from(header.width),
            usize::from(header.height),
        )?;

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

#[cfg(not(target_os = "macos"))]
pub fn view(
    _address: &str,
    _identity: &StaticIdentity,
    _expected_host: &[u8; 32],
) -> Result<(), Box<dyn Error>> {
    Err("the prototype viewer is currently available on macOS only".into())
}
