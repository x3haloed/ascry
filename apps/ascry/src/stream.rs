use std::error::Error;
use std::fmt::Write as _;
use std::io::Write as _;
use std::net::TcpListener;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use std::net::TcpStream;
use std::sync::mpsc::{self, TrySendError};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::thread;
use std::time::{Duration, Instant};
use std::{fs::OpenOptions, path::Path};

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use std::{cell::RefCell, rc::Rc};

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use ascry_adaptation::{CadenceController, DeliverySample};
use ascry_media::{AdaptiveQoiEncoder, H264Encoder, RawFrame};
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use ascry_media::{DecodedUpdate, H264Decoder, QoiDecoder};
#[cfg(any(target_os = "linux", target_os = "windows"))]
use ascry_protocol::PointerButton;
use ascry_protocol::{
    FrameHeader, MediaMode, MediaOffer, MediaSelection, MessageType, message_type,
    read_clipboard_text, read_disconnect, read_frame_request, read_input_event, read_media_offer,
    read_media_selection, write_media_offer, write_media_selection,
};
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use ascry_protocol::{
    FrameRequest, InputEvent, write_clipboard_text, write_disconnect, write_frame_request,
    write_input_event,
};
use ascry_session::{SecureChannel, SecureSender, StaticIdentity};

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod driver;
#[cfg(target_os = "macos")]
mod macos_input;
#[cfg(target_os = "macos")]
pub(crate) use macos_input::launch_viewer;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod viewer_transport;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use viewer_transport::{MessageSender, ViewerTransport};

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
const SESSION_IO_TIMEOUT: Duration = Duration::from_secs(15);
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
const STATUS_SURFACE_WIDTH: usize = 960;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
const STATUS_SURFACE_HEIGHT: usize = 540;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
const MATCH_HOST_ASPECT_MENU_ID: usize = 1;
// The native renderer can retain its last buffer between event-loop turns.
// A permanent one-pixel status surface avoids borrowing a temporary allocation.
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
static VIEWER_STATUS_PIXEL: [u32; 1] = [0x10_10_18];
const DEFAULT_VIDEO_BITRATE_BPS: u32 = 20_000_000;
const DEFAULT_VIDEO_BITRATE_KBPS: u32 = DEFAULT_VIDEO_BITRATE_BPS / 1_000;

pub struct AuthorizedPeer<'a> {
    pub name: &'a str,
    pub key: &'a [u8; 32],
}

#[derive(Clone, Copy)]
pub enum Authorization<'a> {
    Fixed(&'a [AuthorizedPeer<'a>]),
    Configuration(&'a Path),
}

#[derive(Clone, Copy)]
struct HostMedia {
    target_fps: u32,
    mode: MediaMode,
}

struct HostFrame {
    width: u16,
    height: u16,
    update: ascry_media::EncodedUpdate,
    capture_elapsed: Duration,
    encode_elapsed: Duration,
    source_wait: Duration,
}

const fn frame_request_depth(mode: MediaMode) -> usize {
    match mode {
        MediaMode::H264 => 2,
        MediaMode::AdaptiveQoi | MediaMode::Hevc | MediaMode::Av1 => 1,
    }
}

fn host_target_bitrate_bps(requested_kbps: u32) -> u32 {
    requested_kbps
        .saturating_mul(1_000)
        .min(DEFAULT_VIDEO_BITRATE_BPS)
}

struct VideoState {
    requests_in_flight: AtomicUsize,
    visible: AtomicBool,
    control_pending: AtomicBool,
}
impl Default for VideoState {
    fn default() -> Self {
        Self {
            requests_in_flight: AtomicUsize::new(0),
            visible: AtomicBool::new(true),
            control_pending: AtomicBool::new(false),
        }
    }
}

impl VideoState {
    fn notify_control(
        &self,
        visible: bool,
        sender: &mpsc::SyncSender<VideoJob>,
    ) -> Result<(), String> {
        self.visible.store(visible, Ordering::Release);
        if self.control_pending.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        match sender.try_send(VideoJob::Control) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => {
                self.control_pending.store(false, Ordering::Release);
                Ok(())
            }
            Err(TrySendError::Disconnected(_)) => Err("video worker stopped".into()),
        }
    }
}

enum VideoJob {
    Frame {
        request: FrameRequest,
        received_at: Instant,
    },
    Control,
}

fn source_wait_since(
    received_at: Instant,
    waits: &std::collections::VecDeque<(Instant, Instant)>,
) -> Duration {
    waits
        .iter()
        .map(|(start, end)| end.saturating_duration_since((*start).max(received_at)))
        .sum()
}

trait HostVideoSource {
    fn capture_encode(&mut self, target_bitrate_bps: u32) -> Result<HostFrame, Box<dyn Error>>;
    fn backend_name(&self) -> &'static str;
    fn set_visible(&mut self, _visible: bool) -> Result<(), Box<dyn Error>> {
        Ok(())
    }
}

struct CpuVideoSource {
    capture: Box<dyn ascry_capture::CaptureSource>,
    encoder: Box<dyn ascry_media::VideoEncoder>,
    mode: MediaMode,
    bitrate: u32,
    maximum_fps: u8,
}

impl HostVideoSource for CpuVideoSource {
    fn capture_encode(&mut self, target_bitrate_bps: u32) -> Result<HostFrame, Box<dyn Error>> {
        let started = Instant::now();
        let frame = self.capture.capture()?;
        let captured = Instant::now();
        if self.mode == MediaMode::H264 && self.bitrate != target_bitrate_bps {
            self.encoder = Box::new(H264Encoder::new(target_bitrate_bps, self.maximum_fps)?);
            self.bitrate = target_bitrate_bps;
        }
        let width = frame.width;
        let height = frame.height;
        let update = self.encoder.encode(RawFrame {
            width,
            height,
            rgb: frame.rgb,
        })?;
        let encoding_finished = Instant::now();
        Ok(HostFrame {
            width,
            height,
            update,
            capture_elapsed: captured.duration_since(started),
            encode_elapsed: encoding_finished.duration_since(captured),
            source_wait: Duration::ZERO,
        })
    }

    fn backend_name(&self) -> &'static str {
        self.capture.backend_name()
    }
}

#[cfg(target_os = "windows")]
struct WindowsHardwareVideoSource {
    capture: Box<dyn ascry_capture::D3d11CaptureSource>,
    encoder: Option<crate::windows_h264::HardwareH264Encoder>,
    startup_bitrate: u32,
    maximum_fps: u8,
}

#[cfg(target_os = "macos")]
struct MacOsHardwareVideoSource {
    capture: Box<dyn ascry_capture::MacOsPixelCaptureSource>,
    encoder: crate::macos_h264::HardwareH264Encoder,
    policy: crate::macos_capture_policy::CapturePolicy,
    started: Instant,
}

#[cfg(target_os = "macos")]
impl HostVideoSource for MacOsHardwareVideoSource {
    fn set_visible(&mut self, visible: bool) -> Result<(), Box<dyn Error>> {
        self.capture.set_active(visible)
    }
    fn capture_encode(&mut self, target_bitrate_bps: u32) -> Result<HostFrame, Box<dyn Error>> {
        let started = Instant::now();
        if let Some((generation, budget)) = self.policy.wait_budget(self.started.elapsed()) {
            self.capture.wait_for_change(generation, budget)?;
        }
        let source_wait = started.elapsed();
        let capture_started = Instant::now();
        let frame = self.capture.capture_pixel()?;
        let captured = Instant::now();
        self.encoder.set_bitrate(target_bitrate_bps)?;
        // macOS-only: encode fresh content immediately; refine only after settling.
        let update = if self
            .policy
            .should_encode(frame.generation, self.started.elapsed())
        {
            self.encoder.encode(&frame)?
        } else {
            ascry_media::EncodedUpdate {
                codec: ascry_protocol::Codec::H264,
                payload: Vec::new(),
            }
        };
        let encoding_finished = Instant::now();
        Ok(HostFrame {
            width: frame.width,
            height: frame.height,
            update,
            capture_elapsed: captured.duration_since(capture_started),
            encode_elapsed: encoding_finished.duration_since(captured),
            source_wait,
        })
    }

    fn backend_name(&self) -> &'static str {
        "macos-screencapturekit-videotoolbox-h264"
    }
}

#[cfg(target_os = "windows")]
mod windows_display {
    #![allow(
        unsafe_code,
        reason = "audited SetThreadExecutionState session-lifetime boundary"
    )]

    use windows::Win32::System::Power::{
        ES_CONTINUOUS, ES_DISPLAY_REQUIRED, SetThreadExecutionState,
    };

    pub struct Lease;

    impl Lease {
        pub fn acquire() -> Result<Self, String> {
            let previous = unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED) };
            if previous.0 == 0 {
                Err(format!(
                    "could not request an active Windows display: {}",
                    windows::core::Error::from_thread()
                ))
            } else {
                Ok(Self)
            }
        }
    }

    impl Drop for Lease {
        fn drop(&mut self) {
            unsafe {
                SetThreadExecutionState(ES_CONTINUOUS);
            }
        }
    }
}

#[cfg(target_os = "windows")]
impl HostVideoSource for WindowsHardwareVideoSource {
    fn capture_encode(&mut self, target_bitrate_bps: u32) -> Result<HostFrame, Box<dyn Error>> {
        let started = Instant::now();
        let frame = self.capture.capture_d3d11()?;
        let captured = Instant::now();
        let encoder = match &mut self.encoder {
            Some(encoder) => encoder,
            slot @ None => slot.insert(crate::windows_h264::HardwareH264Encoder::new(
                &frame,
                self.startup_bitrate,
                self.maximum_fps,
            )?),
        };
        encoder.set_bitrate(target_bitrate_bps)?;
        let update = encoder.encode(&frame)?;
        let encoding_finished = Instant::now();
        Ok(HostFrame {
            width: frame.width,
            height: frame.height,
            update,
            capture_elapsed: captured.duration_since(started),
            encode_elapsed: encoding_finished.duration_since(captured),
            source_wait: Duration::ZERO,
        })
    }

    fn backend_name(&self) -> &'static str {
        "windows-dxgi-d3d11-media-foundation-h264"
    }
}

fn open_host_video_source(
    mode: MediaMode,
    maximum_fps: u8,
    display: Option<&str>,
) -> Result<Box<dyn HostVideoSource>, Box<dyn Error>> {
    #[cfg(target_os = "macos")]
    if mode == MediaMode::H264
        && display.is_none()
        && std::env::var_os("ASCRY_MACOS_H264").as_deref() != Some(std::ffi::OsStr::new("software"))
        && crate::macos_h264::hardware_available()
    {
        match ascry_capture::open_macos_pixel_console() {
            Ok(mut capture) => {
                let startup = (|| {
                    let frame = capture.capture_pixel()?;
                    let encoder = crate::macos_h264::HardwareH264Encoder::new(
                        &frame,
                        DEFAULT_VIDEO_BITRATE_BPS,
                        maximum_fps,
                    )?;
                    Ok::<_, Box<dyn Error>>(encoder)
                })();
                match startup {
                    Ok(encoder) => {
                        return Ok(Box::new(MacOsHardwareVideoSource {
                            capture,
                            encoder,
                            policy: crate::macos_capture_policy::CapturePolicy::default(),
                            started: Instant::now(),
                        }));
                    }
                    Err(error) => {
                        eprintln!("macOS native H.264 startup failed: {error}; using software");
                    }
                }
            }
            Err(error) => eprintln!("macOS native H.264 unavailable: {error}; using software"),
        }
    }
    #[cfg(target_os = "windows")]
    if mode == MediaMode::H264 {
        return Ok(Box::new(WindowsHardwareVideoSource {
            capture: ascry_capture::open_d3d11_physical_console()?,
            encoder: None,
            startup_bitrate: DEFAULT_VIDEO_BITRATE_BPS,
            maximum_fps,
        }));
    }
    let encoder: Box<dyn ascry_media::VideoEncoder> = match mode {
        MediaMode::AdaptiveQoi => Box::new(AdaptiveQoiEncoder::default()),
        MediaMode::H264 => Box::new(H264Encoder::new(DEFAULT_VIDEO_BITRATE_BPS, maximum_fps)?),
        MediaMode::Hevc | MediaMode::Av1 => return Err("selected media is not implemented".into()),
    };
    Ok(Box::new(CpuVideoSource {
        capture: ascry_capture::open_physical_console(display)?,
        encoder,
        mode,
        bitrate: DEFAULT_VIDEO_BITRATE_BPS,
        maximum_fps,
    }))
}

pub fn serve(
    bind_address: &str,
    target_fps: u32,
    identity: &StaticIdentity,
    authorization: Authorization<'_>,
    display: Option<&str>,
    log_path: Option<&Path>,
    media_mode: MediaMode,
) -> Result<(), Box<dyn Error>> {
    if target_fps == 0 {
        return Err("target frame rate must be greater than zero".into());
    }
    let listener = TcpListener::bind(bind_address)?;
    #[cfg(target_os = "linux")]
    if crate::linux_console::supervised() {
        listener.set_nonblocking(true)?;
    }
    let mut log_file = match log_path {
        Some(path) => Some(OpenOptions::new().create(true).append(true).open(path)?),
        None => None,
    };
    host_log(&mut log_file, &format!("host listening on {bind_address}"));
    let media = HostMedia {
        target_fps,
        mode: media_mode,
    };
    loop {
        #[cfg(target_os = "linux")]
        if crate::linux_console::stopping() {
            return Ok(());
        }
        let (client, peer) = match listener.accept() {
            Ok(connection) => connection,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(25));
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        #[cfg(target_os = "linux")]
        crate::linux_console::track_socket(Some(&client))?;
        match serve_client(
            client,
            peer,
            media,
            identity,
            authorization,
            display,
            &mut log_file,
        ) {
            Ok(()) => host_log(&mut log_file, &format!("viewer {peer} disconnected")),
            Err(error) => host_log(
                &mut log_file,
                &format!("viewer {peer} session ended: {error}"),
            ),
        }
        #[cfg(target_os = "linux")]
        crate::linux_console::track_socket(None)?;
    }
}

fn host_log(file: &mut Option<std::fs::File>, message: &str) {
    println!("{message}");
    if let Some(file) = file {
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_millis());
        let _ = writeln!(file, "{timestamp} {message}");
        let _ = file.flush();
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "session setup and its unconditional worker/input cleanup stay visibly paired"
)]
fn serve_client(
    client: std::net::TcpStream,
    peer: std::net::SocketAddr,
    media: HostMedia,
    identity: &StaticIdentity,
    authorization: Authorization<'_>,
    display: Option<&str>,
    log_file: &mut Option<std::fs::File>,
) -> Result<(), Box<dyn Error>> {
    client.set_nodelay(true)?;
    client.set_read_timeout(Some(SESSION_IO_TIMEOUT))?;
    client.set_write_timeout(Some(SESSION_IO_TIMEOUT))?;
    let mut channel = SecureChannel::accept(client, identity)?;
    let authorized_name = authorize_viewer(&channel, authorization)?;
    #[cfg(target_os = "macos")]
    let _display_wake = crate::macos_display_power::RemoteDisplayWake::acquire()?;
    host_log(
        log_file,
        &format!("authorized viewer '{authorized_name}' connected from {peer}"),
    );
    let media_selection = negotiate_host_media(&mut channel, media, log_file)?;
    let mut input = ascry_input::open_physical_console(display)?;
    let (sender, mut receiver) = channel.split()?;
    let (frame_requests, queued_requests) = mpsc::sync_channel(4);
    let (video_ready, ready_result) = mpsc::channel();
    let video_state = Arc::new(VideoState::default());
    let requests_in_flight = &video_state.requests_in_flight;
    let worker_state = Arc::clone(&video_state);
    let display = display.map(str::to_owned);
    let video_worker = thread::spawn(move || {
        run_video_worker(
            sender,
            &queued_requests,
            &video_ready,
            media,
            media_selection,
            display.as_deref(),
            &worker_state,
        )
    });
    let backend = ready_result
        .recv()
        .map_err(|_| "video worker ended before initialization")?
        .map_err(|error| format!("video initialization failed: {error}"))?;
    host_log(log_file, &format!("video backend selected {backend}"));
    let mut pointer_observation_attempted = false;
    let mut observed_key_usage = None;
    let mut input_telemetry = InputTelemetry::new();

    let session_result = (|| -> Result<(), Box<dyn Error>> {
        loop {
            let request = receiver.receive()?;
            match message_type(&request)? {
                MessageType::Input => {
                    let event = read_input_event(request.as_slice())?;
                    input.apply(event)?;
                    input_telemetry.observe(event, log_file);
                    observe_input(
                        event,
                        input.as_ref(),
                        &mut pointer_observation_attempted,
                        &mut observed_key_usage,
                        requests_in_flight.load(Ordering::Acquire),
                        log_file,
                    )?;
                }
                MessageType::ClipboardText => {
                    input.paste_text(read_clipboard_text(&request)?)?;
                    host_log(
                        log_file,
                        &format!(
                            "remote clipboard text pasted at physical console bytes={}",
                            request.len().saturating_sub(12)
                        ),
                    );
                }
                MessageType::FrameRequest => {
                    let request = read_frame_request(request.as_slice())?;
                    if requests_in_flight.load(Ordering::Acquire)
                        >= frame_request_depth(media_selection.mode)
                    {
                        break Err("viewer exceeded the negotiated frame-request window".into());
                    }
                    requests_in_flight.fetch_add(1, Ordering::Release);
                    match frame_requests.try_send(VideoJob::Frame {
                        request,
                        received_at: Instant::now(),
                    }) {
                        Ok(()) => {}
                        Err(TrySendError::Full(_)) => {
                            requests_in_flight.fetch_sub(1, Ordering::Release);
                            break Err("video worker frame-request queue is full".into());
                        }
                        Err(TrySendError::Disconnected(_)) => {
                            requests_in_flight.fetch_sub(1, Ordering::Release);
                            break Err("video worker stopped accepting frame requests".into());
                        }
                    }
                }
                MessageType::VideoControl => {
                    let visible = ascry_protocol::read_video_control(&request)?;
                    video_state.notify_control(visible, &frame_requests)?;
                }
                MessageType::Frame => {
                    break Err("viewer sent a frame response to the host".into());
                }
                MessageType::Disconnect => {
                    read_disconnect(&request)?;
                    break Ok(());
                }
                MessageType::MediaOffer | MessageType::MediaSelection => {
                    break Err("media negotiation was repeated after selection".into());
                }
            }
        }
    })();
    drop(frame_requests);
    let release_result = input.release_all();
    let worker_result = video_worker
        .join()
        .map_err(|_| "video worker panicked")?
        .map_err(|error| -> Box<dyn Error> { error.into() });
    session_result?;
    release_result?;
    worker_result
}

fn authorize_viewer(
    channel: &SecureChannel<TcpStream>,
    authorization: Authorization<'_>,
) -> Result<String, Box<dyn Error>> {
    let configured;
    let peers;
    let clients = match authorization {
        Authorization::Fixed(clients) => clients,
        Authorization::Configuration(path) => {
            configured = crate::host_config::load(path)?;
            peers = configured
                .authorized_clients
                .iter()
                .map(|client| AuthorizedPeer {
                    name: &client.name,
                    key: &client.key,
                })
                .collect::<Vec<_>>();
            &peers
        }
    };
    let keys: Vec<_> = clients.iter().map(|client| *client.key).collect();
    channel.require_remote_any(&keys)?;
    Ok(clients
        .iter()
        .find(|client| client.key == channel.remote_static_key())
        .map_or("unknown", |client| client.name)
        .to_owned())
}

fn run_video_worker(
    mut sender: SecureSender<TcpStream>,
    frame_requests: &mpsc::Receiver<VideoJob>,
    ready: &mpsc::Sender<Result<&'static str, String>>,
    media: HostMedia,
    selection: MediaSelection,
    display: Option<&str>,
    state: &VideoState,
) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    let _display_lease = windows_display::Lease::acquire()?;
    let mut video = match open_host_video_source(selection.mode, selection.maximum_fps, display) {
        Ok(video) => video,
        Err(error) => {
            let error = error.to_string();
            let _ = ready.send(Err(error.clone()));
            sender.shutdown();
            return Err(error);
        }
    };
    let _ = ready.send(Ok(video.backend_name()));
    let result = produce_frames(&mut sender, frame_requests, media, video.as_mut(), state);
    if result.is_err() {
        sender.shutdown();
    }
    result
}

fn produce_frames(
    sender: &mut SecureSender<TcpStream>,
    frame_requests: &mpsc::Receiver<VideoJob>,
    media: HostMedia,
    video: &mut dyn HostVideoSource,
    state: &VideoState,
) -> Result<(), String> {
    let requests_in_flight = &state.requests_in_flight;
    let visible = &state.visible;
    let host_frame_interval = Duration::from_secs_f64(1.0 / f64::from(media.target_fps));
    let mut sequence = 0_u64;
    let mut previous_frame_started: Option<Instant> = None;
    let mut previous_visible = true;
    let mut wait_intervals = std::collections::VecDeque::new();
    for job in frame_requests {
        if matches!(&job, VideoJob::Control) {
            state.control_pending.store(false, Ordering::Release);
        }
        let now_visible = visible.load(Ordering::Acquire);
        if now_visible != previous_visible {
            video
                .set_visible(now_visible)
                .map_err(|error| error.to_string())?;
            previous_visible = now_visible;
        }
        let (frame_request, received_at) = match job {
            VideoJob::Frame {
                request,
                received_at,
            } => (request, received_at),
            VideoJob::Control => {
                let mut ack = Vec::new();
                ascry_protocol::write_video_control(now_visible, &mut ack)
                    .map_err(|error| error.to_string())?;
                sender.send(&ack).map_err(|error| error.to_string())?;
                continue;
            }
        };
        let requested_interval = Duration::from_secs_f64(1.0 / f64::from(frame_request.target_fps));
        let frame_interval = host_frame_interval.max(requested_interval);
        if let Some(previous) = previous_frame_started {
            if let Some(remaining) = frame_interval.checked_sub(previous.elapsed()) {
                std::thread::sleep(remaining);
            }
        }
        let frame_started = Instant::now();
        previous_frame_started = Some(frame_started);
        let target_bitrate_bps = host_target_bitrate_bps(frame_request.target_bitrate_kbps);
        let frame = video
            .capture_encode(target_bitrate_bps)
            .map_err(|error| error.to_string())?;
        if !frame.source_wait.is_zero() {
            wait_intervals.push_back((frame_started, frame_started + frame.source_wait));
        }
        while wait_intervals
            .front()
            .is_some_and(|(_, end)| *end <= received_at)
        {
            wait_intervals.pop_front();
        }
        let source_wait = source_wait_since(received_at, &wait_intervals);
        let frame_width = frame.width;
        let frame_height = frame.height;
        let update = frame.update;
        let header = FrameHeader {
            sequence,
            width: frame_width,
            height: frame_height,
            source_wait_micros: micros(source_wait),
            capture_micros: micros(frame.capture_elapsed),
            encode_micros: micros(frame.encode_elapsed),
            payload_length: u32::try_from(update.payload.len())
                .map_err(|error| error.to_string())?,
            codec: update.codec,
        };
        let mut response = Vec::with_capacity(36 + update.payload.len());
        header
            .write_to(&mut response)
            .map_err(|error| error.to_string())?;
        response
            .write_all(&update.payload)
            .map_err(|error| error.to_string())?;
        sender.send(&response).map_err(|error| error.to_string())?;
        requests_in_flight.fetch_sub(1, Ordering::Release);
        sequence = sequence.wrapping_add(1);
    }
    Ok(())
}

fn negotiate_host_media(
    channel: &mut SecureChannel<TcpStream>,
    media: HostMedia,
    log_file: &mut Option<std::fs::File>,
) -> Result<MediaSelection, Box<dyn Error>> {
    let offer_message = channel.receive()?;
    if message_type(&offer_message)? != MessageType::MediaOffer {
        return Err("viewer did not negotiate media before requesting a session".into());
    }
    let offer = read_media_offer(offer_message.as_slice())?;
    if !offer.supports(media.mode) {
        return Err("viewer and host have no media mode in common".into());
    }
    let selected_fps = u8::try_from(media.target_fps.min(u32::from(offer.maximum_fps)))?;
    let selection = MediaSelection {
        mode: media.mode,
        maximum_width: offer.maximum_width,
        maximum_height: offer.maximum_height,
        maximum_fps: selected_fps,
    };
    let mut selection_message = Vec::new();
    write_media_selection(selection, &mut selection_message)?;
    channel.send(&selection_message)?;
    host_log(
        log_file,
        &format!(
            "media selected {:?} at up to {selected_fps} fps",
            selection.mode
        ),
    );
    Ok(selection)
}

struct InputTelemetry {
    started: Instant,
    last_report: Instant,
    moves: usize,
    buttons: usize,
    keys: usize,
    scrolls: usize,
    releases: usize,
    last_pointer: Option<(u16, u16)>,
}

impl InputTelemetry {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            started: now,
            last_report: now,
            moves: 0,
            buttons: 0,
            keys: 0,
            scrolls: 0,
            releases: 0,
            last_pointer: None,
        }
    }

    fn observe(&mut self, event: InputEvent, log_file: &mut Option<std::fs::File>) {
        match event {
            InputEvent::PointerMove { x, y } => {
                self.moves += 1;
                self.last_pointer = Some((x, y));
            }
            InputEvent::PointerButton { .. } => self.buttons += 1,
            InputEvent::Key { .. } => self.keys += 1,
            InputEvent::Scroll { .. } => self.scrolls += 1,
            InputEvent::ReleaseAll => self.releases += 1,
        }
        if self.last_report.elapsed() >= Duration::from_secs(2) {
            host_log(
                log_file,
                &format!(
                    "remote input summary elapsed_ms={} moves={} buttons={} keys={} scrolls={} releases={} last_pointer={:?}",
                    self.started.elapsed().as_millis(),
                    self.moves,
                    self.buttons,
                    self.keys,
                    self.scrolls,
                    self.releases,
                    self.last_pointer
                ),
            );
            self.last_report = Instant::now();
        }
    }
}

fn observe_input(
    event: InputEvent,
    input: &dyn ascry_input::InputInjector,
    pointer_attempted: &mut bool,
    observed_key_usage: &mut Option<u16>,
    video_requests_in_flight: usize,
    log_file: &mut Option<std::fs::File>,
) -> Result<(), Box<dyn Error>> {
    if !*pointer_attempted && matches!(event, InputEvent::PointerMove { .. }) {
        *pointer_attempted = true;
        std::thread::sleep(Duration::from_millis(20));
        if let Some((x, y)) = input.pointer_position()? {
            host_log(
                log_file,
                &format!(
                    "remote pointer observed at physical-console x={x} y={y} video_requests_in_flight={video_requests_in_flight}"
                ),
            );
        }
    }
    if observed_key_usage.is_none()
        && let InputEvent::Key {
            usage,
            pressed: true,
        } = event
    {
        *observed_key_usage = Some(usage);
        std::thread::sleep(Duration::from_millis(10));
        if let Some(pressed) = input.key_pressed(usage)? {
            host_log(
                log_file,
                &format!("remote key observed at physical-console pressed={pressed}"),
            );
        }
    }
    if matches!(event, InputEvent::ReleaseAll)
        && let Some(usage) = observed_key_usage.take()
        && let Some(pressed) = input.key_pressed(usage)?
    {
        host_log(
            log_file,
            &format!("remote key released at physical-console usage={usage} pressed={pressed}"),
        );
    }
    Ok(())
}

/// Sends a known pointer position through an authenticated session without a UI.
///
/// This is an interoperability diagnostic for proving that the host's interactive
/// input backend can affect its physical console.
pub fn probe_pointer(
    address: &str,
    identity: &StaticIdentity,
    expected_host: &[u8; 32],
    x: u16,
    y: u16,
) -> Result<(), Box<dyn Error>> {
    let stream = crate::network::connect(address)?;
    stream.set_nodelay(true)?;
    let mut channel = SecureChannel::connect(stream, identity)?;
    channel.require_remote(expected_host)?;
    negotiate_media(&mut channel, 60)?;

    let mut message = Vec::new();
    write_input_event(InputEvent::PointerMove { x, y }, &mut message)?;
    channel.send(&message)?;
    message.clear();
    write_input_event(InputEvent::ReleaseAll, &mut message)?;
    channel.send(&message)?;
    send_disconnect(&mut channel)?;
    println!("authenticated pointer probe sent x={x} y={y} to {address}");
    Ok(())
}

/// Queues the negotiated video window before sending pointer input.
///
/// The host records how many frame requests remain in flight when it observes
/// the physical-console pointer. This is a live interoperability diagnostic for
/// the concurrent control/media boundary.
pub fn probe_pointer_during_video(
    address: &str,
    identity: &StaticIdentity,
    expected_host: &[u8; 32],
    x: u16,
    y: u16,
) -> Result<(), Box<dyn Error>> {
    let stream = crate::network::connect(address)?;
    stream.set_nodelay(true)?;
    let mut channel = SecureChannel::connect(stream, identity)?;
    channel.require_remote(expected_host)?;
    let selection = negotiate_media(&mut channel, 60)?;
    let request_depth = frame_request_depth(selection.mode);

    let started = Instant::now();
    let mut message = Vec::new();
    for _ in 0..request_depth {
        write_frame_request(
            FrameRequest {
                target_fps: selection.maximum_fps,
                target_bitrate_kbps: DEFAULT_VIDEO_BITRATE_KBPS,
            },
            &mut message,
        )?;
        channel.send(&message)?;
        message.clear();
    }
    write_input_event(InputEvent::PointerMove { x, y }, &mut message)?;
    channel.send(&message)?;

    for _ in 0..request_depth {
        let response = channel.receive()?;
        if message_type(&response)? != MessageType::Frame {
            return Err("host returned a non-frame response during video probe".into());
        }
        let mut response = response.as_slice();
        let header = FrameHeader::read_from(&mut response)?;
        if response.len() != usize::try_from(header.payload_length)? {
            return Err("video probe frame does not match its declared payload length".into());
        }
    }
    message.clear();
    write_input_event(InputEvent::ReleaseAll, &mut message)?;
    channel.send(&message)?;
    send_disconnect(&mut channel)?;
    println!(
        "authenticated pointer/video probe completed x={x} y={y} frames={request_depth} elapsed_ms={:.2}",
        started.elapsed().as_secs_f64() * 1_000.0
    );
    Ok(())
}

/// Presses and releases one key through an authenticated session without a UI.
///
/// The release message is sent immediately after the key-down message so the
/// probe cannot intentionally leave remote modifier state held.
pub fn probe_key(
    address: &str,
    identity: &StaticIdentity,
    expected_host: &[u8; 32],
    usage: u16,
) -> Result<(), Box<dyn Error>> {
    let stream = crate::network::connect(address)?;
    stream.set_nodelay(true)?;
    let mut channel = SecureChannel::connect(stream, identity)?;
    channel.require_remote(expected_host)?;
    negotiate_media(&mut channel, 60)?;

    let mut message = Vec::new();
    write_input_event(
        InputEvent::Key {
            usage,
            pressed: true,
        },
        &mut message,
    )?;
    channel.send(&message)?;
    message.clear();
    write_input_event(InputEvent::ReleaseAll, &mut message)?;
    channel.send(&message)?;
    send_disconnect(&mut channel)?;
    println!("authenticated key probe sent usage={usage} to {address}");
    Ok(())
}

/// Presses and releases a two-key chord through an authenticated session.
///
/// Both explicit key-up events and a final `ReleaseAll` are sent so a failed
/// diagnostic cannot intentionally leave its remote modifier held.
pub fn probe_key_chord(
    address: &str,
    identity: &StaticIdentity,
    expected_host: &[u8; 32],
    modifier_usage: u16,
    key_usage: u16,
) -> Result<(), Box<dyn Error>> {
    let stream = crate::network::connect(address)?;
    stream.set_nodelay(true)?;
    let mut channel = SecureChannel::connect(stream, identity)?;
    channel.require_remote(expected_host)?;
    negotiate_media(&mut channel, 60)?;

    let mut message = Vec::new();
    for event in [
        InputEvent::Key {
            usage: modifier_usage,
            pressed: true,
        },
        InputEvent::Key {
            usage: key_usage,
            pressed: true,
        },
        InputEvent::Key {
            usage: key_usage,
            pressed: false,
        },
        InputEvent::Key {
            usage: modifier_usage,
            pressed: false,
        },
        InputEvent::ReleaseAll,
    ] {
        message.clear();
        write_input_event(event, &mut message)?;
        channel.send(&message)?;
    }
    send_disconnect(&mut channel)?;
    println!(
        "authenticated key chord probe sent modifier_usage={modifier_usage} key_usage={key_usage} to {address}"
    );
    Ok(())
}

/// Types bounded printable ASCII through one authenticated session.
///
/// This diagnostic deliberately models physical keys instead of adding a text or
/// clipboard channel. Every key is released explicitly and `ReleaseAll` closes the
/// sequence, so an interrupted probe cannot intentionally retain modifier state.
pub fn probe_text(
    address: &str,
    identity: &StaticIdentity,
    expected_host: &[u8; 32],
    text: &str,
) -> Result<(), Box<dyn Error>> {
    const MAX_TEXT_BYTES: usize = 2_048;
    if text.is_empty() || text.len() > MAX_TEXT_BYTES {
        return Err("text probe requires 1 to 2048 printable ASCII bytes".into());
    }
    let keys = text.bytes().map(ascii_key).collect::<Result<Vec<_>, _>>()?;

    let stream = crate::network::connect(address)?;
    stream.set_nodelay(true)?;
    let mut channel = SecureChannel::connect(stream, identity)?;
    channel.require_remote(expected_host)?;
    negotiate_media(&mut channel, 60)?;

    let mut message = Vec::new();
    for (usage, shifted) in keys {
        let mut events = Vec::with_capacity(if shifted { 4 } else { 2 });
        if shifted {
            events.push(InputEvent::Key {
                usage: 0xe1,
                pressed: true,
            });
        }
        events.push(InputEvent::Key {
            usage,
            pressed: true,
        });
        events.push(InputEvent::Key {
            usage,
            pressed: false,
        });
        if shifted {
            events.push(InputEvent::Key {
                usage: 0xe1,
                pressed: false,
            });
        }
        for event in events {
            message.clear();
            write_input_event(event, &mut message)?;
            channel.send(&message)?;
        }
    }
    message.clear();
    write_input_event(InputEvent::ReleaseAll, &mut message)?;
    channel.send(&message)?;
    send_disconnect(&mut channel)?;
    println!(
        "authenticated text probe sent {} bytes to {address}",
        text.len()
    );
    Ok(())
}

/// Sends bounded UTF-8 text through the authenticated clipboard/paste path.
pub fn probe_clipboard_text(
    address: &str,
    identity: &StaticIdentity,
    expected_host: &[u8; 32],
    text: &str,
    dismiss_overlay: bool,
) -> Result<(), Box<dyn Error>> {
    let stream = crate::network::connect(address)?;
    stream.set_nodelay(true)?;
    let mut channel = SecureChannel::connect(stream, identity)?;
    channel.require_remote(expected_host)?;
    negotiate_media(&mut channel, 60)?;
    let mut message = Vec::new();
    if dismiss_overlay {
        std::thread::sleep(Duration::from_millis(500));
        for event in [
            InputEvent::Key {
                usage: 0x29,
                pressed: true,
            },
            InputEvent::Key {
                usage: 0x29,
                pressed: false,
            },
            InputEvent::ReleaseAll,
        ] {
            message.clear();
            write_input_event(event, &mut message)?;
            channel.send(&message)?;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    message.clear();
    write_clipboard_text(text, &mut message)?;
    channel.send(&message)?;
    std::thread::sleep(Duration::from_millis(250));
    send_disconnect(&mut channel)?;
    println!(
        "authenticated clipboard paste probe sent {} UTF-8 bytes to {address} dismiss_overlay={dismiss_overlay}",
        text.len(),
    );
    Ok(())
}

fn ascii_key(byte: u8) -> Result<(u16, bool), Box<dyn Error>> {
    let key = match byte {
        b'a'..=b'z' => (u16::from(byte - b'a') + 0x04, false),
        b'A'..=b'Z' => (u16::from(byte - b'A') + 0x04, true),
        b'1'..=b'9' => (u16::from(byte - b'1') + 0x1e, false),
        b'0' => (0x27, false),
        b' ' => (0x2c, false),
        b'-' => (0x2d, false),
        b'_' => (0x2d, true),
        b'=' => (0x2e, false),
        b'+' => (0x2e, true),
        b'[' => (0x2f, false),
        b'{' => (0x2f, true),
        b']' => (0x30, false),
        b'}' => (0x30, true),
        b'\\' => (0x31, false),
        b'|' => (0x31, true),
        b';' => (0x33, false),
        b':' => (0x33, true),
        b'\'' => (0x34, false),
        b'"' => (0x34, true),
        b'`' => (0x35, false),
        b'~' => (0x35, true),
        b',' => (0x36, false),
        b'<' => (0x36, true),
        b'.' => (0x37, false),
        b'>' => (0x37, true),
        b'/' => (0x38, false),
        b'?' => (0x38, true),
        b'!' => (0x1e, true),
        b'@' => (0x1f, true),
        b'#' => (0x20, true),
        b'$' => (0x21, true),
        b'%' => (0x22, true),
        b'^' => (0x23, true),
        b'&' => (0x24, true),
        b'*' => (0x25, true),
        b'(' => (0x26, true),
        b')' => (0x27, true),
        _ => return Err(format!("text probe cannot type byte 0x{byte:02x}").into()),
    };
    Ok(key)
}

/// Captures and decodes one authenticated remote physical-console frame.
///
/// # Errors
///
/// Returns an error for connection, authentication, negotiation, framing, or decode failure.
pub fn capture_remote(
    address: &str,
    identity: &StaticIdentity,
    expected_host: &[u8; 32],
) -> Result<RawFrame, Box<dyn Error>> {
    let stream = crate::network::connect(address)?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(SESSION_IO_TIMEOUT))?;
    stream.set_write_timeout(Some(SESSION_IO_TIMEOUT))?;
    let mut channel = SecureChannel::connect(stream, identity)?;
    channel.require_remote(expected_host)?;
    let selection = negotiate_media(&mut channel, 60)?;
    let mut request = Vec::new();
    let mut decoder = media_decoder(selection.mode)?;
    let mut display_pixels = Vec::new();
    let mut dimensions = None;
    for _ in 0..60 {
        request.clear();
        write_frame_request(
            FrameRequest {
                target_fps: selection.maximum_fps,
                target_bitrate_kbps: DEFAULT_VIDEO_BITRATE_KBPS,
            },
            &mut request,
        )?;
        channel.send(&request)?;
        let response = channel.receive()?;
        let mut payload = response.as_slice();
        let header = FrameHeader::read_from(&mut payload)?;
        if payload.len() != usize::try_from(header.payload_length)? {
            return Err("remote frame does not match its declared payload length".into());
        }
        let update = decoder.decode(header.codec, header.width, header.height, payload)?;
        apply_decoded_update(&mut display_pixels, header.width, header.height, update)?;
        dimensions = Some((header.width, header.height));
        if display_pixels.iter().any(|pixel| *pixel != 0) {
            break;
        }
    }
    let (width, height) = dimensions.ok_or("remote host returned no frames")?;
    if display_pixels.is_empty() {
        return Err("remote host never supplied an initial full frame".into());
    }
    let mut rgb = Vec::with_capacity(display_pixels.len() * 3);
    for pixel in display_pixels {
        rgb.push(u8::try_from((pixel >> 16) & 0xff)?);
        rgb.push(u8::try_from((pixel >> 8) & 0xff)?);
        rgb.push(u8::try_from(pixel & 0xff)?);
    }
    let frame = RawFrame { width, height, rgb };
    let mut message = Vec::new();
    write_input_event(InputEvent::ReleaseAll, &mut message)?;
    channel.send(&message)?;
    send_disconnect(&mut channel)?;
    Ok(frame)
}

/// Measures authenticated end-to-end delivery without opening a viewer window.
///
#[derive(Clone, Copy)]
pub struct BenchmarkSettings {
    pub frame_count: u16,
    pub target_bitrate_kbps: u32,
    pub final_bitrate_kbps: Option<u32>,
    pub adaptive: bool,
    pub maximum_fps: u8,
}

#[allow(clippy::too_many_lines)]
pub fn benchmark(
    address: &str,
    identity: &StaticIdentity,
    expected_host: &[u8; 32],
    settings: BenchmarkSettings,
) -> Result<(), Box<dyn Error>> {
    let BenchmarkSettings {
        frame_count,
        target_bitrate_kbps,
        final_bitrate_kbps,
        adaptive,
        maximum_fps,
    } = settings;
    if frame_count == 0 {
        return Err("stream benchmark frame count must be greater than zero".into());
    }
    let stream = crate::network::connect(address)?;
    stream.set_nodelay(true)?;
    let mut channel = SecureChannel::connect(stream, identity)?;
    channel.require_remote(expected_host)?;
    let selection = negotiate_media(&mut channel, maximum_fps)?;
    println!("requested_maximum_fps: {maximum_fps}");
    println!("negotiated_maximum_fps: {}", selection.maximum_fps);
    println!("target_bitrate_kbps={target_bitrate_kbps}");
    if let Some(final_bitrate_kbps) = final_bitrate_kbps {
        println!("final_bitrate_kbps={final_bitrate_kbps}");
    }
    let mut decoder = media_decoder(selection.mode)?;
    let mut delivery = CadenceController::new(selection.maximum_fps);
    let mut request = Vec::new();
    let mut round_trip = Vec::with_capacity(usize::from(frame_count));
    let mut frame_intervals = Vec::with_capacity(usize::from(frame_count.saturating_sub(1)));
    let mut previous_arrival: Option<Instant> = None;
    let mut receive_wait = Vec::with_capacity(usize::from(frame_count));
    let mut decode = Vec::with_capacity(usize::from(frame_count));
    let mut capture = Vec::with_capacity(usize::from(frame_count));
    let mut encode = Vec::with_capacity(usize::from(frame_count));
    let mut payload_megabits = 0.0;
    let mut changed_frames = 0_u16;
    let mut first_half_payload_megabits = 0.0;
    let mut second_half_payload_megabits = 0.0;
    let mut first_half_elapsed = None;
    let started = Instant::now();
    let request_depth = u16::try_from(frame_request_depth(selection.mode))?;
    let mut adaptation_warmup = if adaptive { request_depth } else { 0 };
    let mut outstanding = std::collections::VecDeque::with_capacity(usize::from(request_depth));
    let mut requests_sent = 0_u16;
    let split_frame = frame_count / 2;
    let request_bitrate = |request_index: u16| {
        if request_index >= split_frame {
            final_bitrate_kbps.unwrap_or(target_bitrate_kbps)
        } else {
            target_bitrate_kbps
        }
    };
    let request_targets = |request_index: u16, delivery: &CadenceController| {
        if adaptive {
            (delivery.target_fps(), delivery.target_bitrate_bps() / 1_000)
        } else {
            (selection.maximum_fps, request_bitrate(request_index))
        }
    };
    while requests_sent < frame_count.min(request_depth) {
        request.clear();
        let (target_fps, target_bitrate_kbps) = request_targets(requests_sent, &delivery);
        write_frame_request(
            FrameRequest {
                target_fps,
                target_bitrate_kbps,
            },
            &mut request,
        )?;
        outstanding.push_back(Instant::now());
        channel.send(&request)?;
        requests_sent += 1;
    }
    for frame_index in 0..frame_count {
        let receive_started = Instant::now();
        let response = channel.receive()?;
        let arrived = Instant::now();
        receive_wait.push(arrived.duration_since(receive_started));
        if let Some(previous) = previous_arrival.replace(arrived) {
            frame_intervals.push(arrived.duration_since(previous));
        }
        let requested_at = outstanding
            .pop_front()
            .ok_or("frame arrived without an outstanding request")?;
        round_trip.push(requested_at.elapsed());
        let mut response = response.as_slice();
        let header = FrameHeader::read_from(&mut response)?;
        if response.len() != usize::try_from(header.payload_length)? {
            return Err("frame response does not match its declared payload length".into());
        }
        if let Some(path) = std::env::var_os("ASCRY_MEDIA_DUMP") {
            let mut dump = OpenOptions::new().create(true).append(true).open(path)?;
            dump.write_all(response)?;
        }
        if requests_sent < frame_count {
            request.clear();
            let (target_fps, target_bitrate_kbps) = request_targets(requests_sent, &delivery);
            write_frame_request(
                FrameRequest {
                    target_fps,
                    target_bitrate_kbps,
                },
                &mut request,
            )?;
            outstanding.push_back(Instant::now());
            channel.send(&request)?;
            requests_sent += 1;
        }
        let decode_started = Instant::now();
        if let Err(error) = decoder.decode(header.codec, header.width, header.height, response) {
            let mut prefix = String::new();
            for byte in response.iter().take(16) {
                write!(prefix, "{byte:02x}")?;
            }
            let nal_types = annex_b_nal_types(response);
            return Err(format!(
                "decoder rejected frame {frame_index} {:?} payload ({} bytes, prefix {prefix}, NAL types {nal_types:?}): {error}",
                header.codec,
                response.len()
            )
            .into());
        }
        decode.push(decode_started.elapsed());
        let changed = header.payload_length > 0;
        changed_frames += u16::from(changed);
        if adaptation_warmup > 0 {
            adaptation_warmup -= 1;
        } else if adaptive
            && delivery.observe(DeliverySample {
                request_to_render: requested_at
                    .elapsed()
                    .saturating_sub(Duration::from_micros(u64::from(header.source_wait_micros))),
                request_depth: u8::try_from(request_depth)?,
                payload_bytes: header.payload_length,
                changed,
            })
        {
            adaptation_warmup = request_depth;
            println!(
                "adapted_target_fps={} adapted_target_bitrate_kbps={}",
                delivery.target_fps(),
                delivery.target_bitrate_bps() / 1_000
            );
        }
        capture.push(Duration::from_micros(u64::from(header.capture_micros)));
        encode.push(Duration::from_micros(u64::from(header.encode_micros)));
        let frame_megabits = f64::from(header.payload_length) * 8.0 / 1_000_000.0;
        payload_megabits += frame_megabits;
        if frame_index < split_frame {
            first_half_payload_megabits += frame_megabits;
        } else {
            second_half_payload_megabits += frame_megabits;
        }
        if frame_index + 1 == split_frame {
            first_half_elapsed = Some(started.elapsed());
        }
    }
    send_disconnect(&mut channel)?;
    round_trip.sort_unstable();
    frame_intervals.sort_unstable();
    receive_wait.sort_unstable();
    decode.sort_unstable();
    capture.sort_unstable();
    encode.sort_unstable();
    let elapsed = started.elapsed();
    let frames = f64::from(frame_count);
    println!("elapsed_seconds: {:.6}", elapsed.as_secs_f64());
    println!("frames: {frame_count}");
    println!("delivered_fps: {:.2}", frames / elapsed.as_secs_f64());
    println!("changed_frames: {changed_frames}");
    println!(
        "changed_fps: {:.2}",
        f64::from(changed_frames) / elapsed.as_secs_f64()
    );
    if !frame_intervals.is_empty() {
        print_duration_percentiles("frame_interval_ms", &frame_intervals);
        println!(
            "frame_interval_ms_max: {:.2}",
            frame_intervals[frame_intervals.len() - 1].as_secs_f64() * 1_000.0
        );
    }
    print_duration_percentiles("capture_ms", &capture);
    print_duration_percentiles("encode_ms", &encode);
    print_duration_percentiles("request_to_receive_ms", &round_trip);
    print_duration_percentiles("socket_wait_ms", &receive_wait);
    print_duration_percentiles("decode_ms", &decode);
    println!(
        "bandwidth_mbps: {:.2}",
        payload_megabits / elapsed.as_secs_f64()
    );
    if let Some(first_half_elapsed) = first_half_elapsed {
        let first_frames = split_frame.max(1);
        let second_frames = frame_count.saturating_sub(split_frame).max(1);
        let second_half_elapsed = elapsed.saturating_sub(first_half_elapsed);
        println!(
            "first_half_delivered_fps: {:.2}",
            f64::from(first_frames) / first_half_elapsed.as_secs_f64()
        );
        println!(
            "second_half_delivered_fps: {:.2}",
            f64::from(second_frames) / second_half_elapsed.as_secs_f64()
        );
        println!(
            "first_payload_kbits_per_frame: {:.2}",
            first_half_payload_megabits * 1_000.0 / f64::from(first_frames)
        );
        println!(
            "second_payload_kbits_per_frame: {:.2}",
            second_half_payload_megabits * 1_000.0 / f64::from(second_frames)
        );
    }
    if adaptive {
        println!("final_target_fps: {}", delivery.target_fps());
        println!(
            "final_target_bitrate_kbps: {}",
            delivery.target_bitrate_bps() / 1_000
        );
    }
    Ok(())
}

fn annex_b_nal_types(payload: &[u8]) -> Vec<u8> {
    let mut types = Vec::new();
    let mut index = 0;
    while index + 3 < payload.len() && types.len() < 32 {
        let start_length = if payload[index..].starts_with(&[0, 0, 0, 1]) {
            4
        } else if payload[index..].starts_with(&[0, 0, 1]) {
            3
        } else {
            index += 1;
            continue;
        };
        if let Some(header) = payload.get(index + start_length) {
            types.push(header & 0x1f);
        }
        index += start_length + 1;
    }
    types
}

fn print_duration_percentiles(label: &str, samples: &[Duration]) {
    let percentile = |numerator: usize| {
        let index = (samples.len() - 1) * numerator / 100;
        samples[index].as_secs_f64() * 1_000.0
    };
    println!("{label}_p50: {:.2}", percentile(50));
    println!("{label}_p95: {:.2}", percentile(95));
}

fn micros(duration: Duration) -> u32 {
    u32::try_from(duration.as_micros()).unwrap_or(u32::MAX)
}

fn negotiate_media(
    channel: &mut SecureChannel<TcpStream>,
    maximum_fps: u8,
) -> Result<MediaSelection, Box<dyn Error>> {
    let offer = MediaOffer {
        modes: MediaMode::AdaptiveQoi.flag() | MediaMode::H264.flag(),
        maximum_width: u16::MAX,
        maximum_height: u16::MAX,
        maximum_fps,
    };
    let mut message = Vec::new();
    write_media_offer(offer, &mut message)?;
    channel.send(&message)?;
    let response = channel.receive()?;
    if message_type(&response)? != MessageType::MediaSelection {
        return Err("host did not select media before starting the session".into());
    }
    let selection = read_media_selection(response.as_slice())?;
    if !offer.supports(selection.mode)
        || selection.maximum_width > offer.maximum_width
        || selection.maximum_height > offer.maximum_height
        || selection.maximum_fps > offer.maximum_fps
    {
        return Err("host selected media outside the authenticated offer".into());
    }
    println!(
        "media_mode={:?} maximum_fps={}",
        selection.mode, selection.maximum_fps
    );
    Ok(selection)
}

fn media_decoder(mode: MediaMode) -> Result<Box<dyn ascry_media::VideoDecoder>, Box<dyn Error>> {
    #[cfg(target_os = "macos")]
    if mode == MediaMode::H264 {
        match std::env::var("ASCRY_MACOS_DECODE").as_deref() {
            Ok("hardware") => return Ok(Box::new(crate::macos_decode::HardwareDecoder::default())),
            Ok("software") => {}
            _ => return Ok(Box::new(crate::macos_decode::AutomaticDecoder::default())),
        }
    }

    match mode {
        MediaMode::AdaptiveQoi => Ok(Box::new(QoiDecoder)),
        MediaMode::H264 => Ok(Box::new(H264Decoder::new()?)),
        MediaMode::Hevc | MediaMode::Av1 => Err("selected media is not implemented".into()),
    }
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
    let mut window = Some(open_viewer_window("Ascry — connecting")?);
    let ordered_keys = install_ordered_key_input(window.as_mut().expect("viewer window exists"));
    view_attempt(
        address,
        identity,
        expected_host,
        &mut window,
        &ordered_keys,
        &mut || {},
        &mut None,
    )
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
pub fn drive(
    address: &str,
    identity: &StaticIdentity,
    expected_host: &[u8; 32],
    output_directory: &Path,
) -> Result<(), Box<dyn Error>> {
    let mut driver = Some(driver::Driver::start(output_directory)?);
    let mut window = Some(open_viewer_window("Ascry — automation — connecting")?);
    let ordered_keys = install_ordered_key_input(window.as_mut().expect("viewer window exists"));
    // Automation fails closed on interruption; it never replays a stale gesture.
    view_attempt(
        address,
        identity,
        expected_host,
        &mut window,
        &ordered_keys,
        &mut || {},
        &mut driver,
    )
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
pub fn view_reconnecting(
    address: &str,
    identity: &StaticIdentity,
    expected_host: &[u8; 32],
    reconnect_for: Duration,
) -> Result<(), Box<dyn Error>> {
    let mut outage_started = None;
    let mut window = Some(open_viewer_window("Ascry — connecting")?);
    let ordered_keys = install_ordered_key_input(window.as_mut().expect("viewer window exists"));
    loop {
        let mut established = false;
        match view_attempt(
            address,
            identity,
            expected_host,
            &mut window,
            &ordered_keys,
            &mut || established = true,
            &mut None,
        ) {
            Ok(()) => return Ok(()),
            Err(error) if reconnect_for.is_zero() => return Err(error),
            Err(error) => {
                if let Some(window) = window.as_mut() {
                    // Replace the departed session's native buffer pointer before
                    // pumping more desktop events during reconnection.
                    window.update_with_buffer(&VIEWER_STATUS_PIXEL, 1, 1)?;
                }
                if established || outage_started.is_none() {
                    outage_started = Some(Instant::now());
                }
                let elapsed = outage_started
                    .expect("outage start was set above")
                    .elapsed();
                if elapsed >= reconnect_for {
                    return Err(format!(
                        "connection did not recover within {} seconds; last error: {error}",
                        reconnect_for.as_secs()
                    )
                    .into());
                }
                let remaining = reconnect_for.saturating_sub(elapsed);
                eprintln!(
                    "connection interrupted: {error}; retrying for up to {} more seconds",
                    remaining.as_secs()
                );
                if !wait_before_reconnect(&mut window, remaining) {
                    return Ok(());
                }
            }
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
type OrderedKeyQueue = Rc<RefCell<Vec<OrderedKeyEvent>>>;
#[cfg(target_os = "macos")]
type OrderedKeyQueue = Rc<RefCell<Vec<()>>>;

#[cfg(any(target_os = "linux", target_os = "windows"))]
enum OrderedKeyEvent {
    Key(minifb::Key, bool),
}
#[cfg(any(target_os = "linux", target_os = "windows"))]
struct OrderedKeyInput {
    events: OrderedKeyQueue,
}
#[cfg(any(target_os = "linux", target_os = "windows"))]
impl minifb::InputCallback for OrderedKeyInput {
    fn add_char(&mut self, _unicode: u32) {}
    fn set_key_state(&mut self, key: minifb::Key, pressed: bool) {
        self.events
            .borrow_mut()
            .push(OrderedKeyEvent::Key(key, pressed));
    }
}
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn install_ordered_key_input(window: &mut minifb::Window) -> OrderedKeyQueue {
    let events = Rc::new(RefCell::new(Vec::new()));
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    window.set_input_callback(Box::new(OrderedKeyInput {
        events: Rc::clone(&events),
    }));
    #[cfg(target_os = "macos")]
    let _ = window;
    events
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn open_viewer_window(title: &str) -> Result<minifb::Window, Box<dyn Error>> {
    let mut window =
        open_sized_viewer_window(title, STATUS_SURFACE_WIDTH, STATUS_SURFACE_HEIGHT, true)?;
    window.update_with_buffer(&VIEWER_STATUS_PIXEL, 1, 1)?;
    Ok(window)
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn open_sized_viewer_window(
    title: &str,
    width: usize,
    height: usize,
    install_menu: bool,
) -> Result<minifb::Window, Box<dyn Error>> {
    let mut window = minifb::Window::new(
        title,
        width,
        height,
        minifb::WindowOptions {
            resize: true,
            ..minifb::WindowOptions::default()
        },
    )?;
    window.set_target_fps(0);
    #[cfg(target_os = "macos")]
    macos_input::prepare_window(&window);
    if install_menu {
        let mut display_menu = minifb::Menu::new("Display")?;
        display_menu
            .add_item("Match Host Aspect Ratio", MATCH_HOST_ASPECT_MENU_ID)
            .build();
        window.add_menu(&display_menu);
    }
    Ok(window)
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn closest_matching_aspect_size(
    window_width: usize,
    window_height: usize,
    frame_width: usize,
    frame_height: usize,
) -> (usize, usize) {
    let height_for_width = window_width
        .saturating_mul(frame_height)
        .saturating_add(frame_width / 2)
        .checked_div(frame_width)
        .unwrap_or(window_height)
        .max(1);
    let width_for_height = window_height
        .saturating_mul(frame_width)
        .saturating_add(frame_height / 2)
        .checked_div(frame_height)
        .unwrap_or(window_width)
        .max(1);
    if height_for_width.abs_diff(window_height) <= width_for_height.abs_diff(window_width) {
        (window_width, height_for_width)
    } else {
        (width_for_height, window_height)
    }
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn wait_before_reconnect(window: &mut Option<minifb::Window>, remaining: Duration) -> bool {
    let delay = Duration::from_secs(1).min(remaining);
    let deadline = Instant::now() + delay;
    if let Some(window) = window {
        window.set_title(&format!(
            "Ascry — reconnecting ({}s remaining)",
            remaining.as_secs()
        ));
        while Instant::now() < deadline {
            window.update();
            if !window.is_open() {
                return false;
            }
            std::thread::sleep(
                Duration::from_millis(16).min(deadline.saturating_duration_since(Instant::now())),
            );
        }
    } else {
        std::thread::sleep(delay);
    }
    true
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
#[allow(
    clippy::too_many_lines,
    reason = "viewer loop remains cohesive until the alpha UI state is extracted"
)]
fn view_attempt(
    address: &str,
    identity: &StaticIdentity,
    expected_host: &[u8; 32],
    window: &mut Option<minifb::Window>,
    ordered_keys: &OrderedKeyQueue,
    ready: &mut dyn FnMut(),
    driver: &mut Option<driver::Driver>,
) -> Result<(), Box<dyn Error>> {
    use std::collections::VecDeque;

    let stream = crate::network::connect(address)?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(SESSION_IO_TIMEOUT))?;
    stream.set_write_timeout(Some(SESSION_IO_TIMEOUT))?;
    let mut channel = SecureChannel::connect(stream, identity)?;
    channel.require_remote(expected_host)?;
    let selection = negotiate_media(&mut channel, 60)?;
    let mut current_title = String::from("Ascry — connected — waiting for desktop");
    if let Some(window) = window.as_mut() {
        window.set_title(&current_title);
    }
    let mut frame_request = Vec::new();
    let mut cadence = if selection.mode == MediaMode::H264 {
        CadenceController::new(selection.maximum_fps)
    } else {
        CadenceController::with_bitrate(
            selection.maximum_fps,
            DEFAULT_VIDEO_BITRATE_BPS,
            DEFAULT_VIDEO_BITRATE_BPS,
        )
    };
    let mut display_pixels = Vec::new();
    let mut interval_started = Instant::now();
    let mut interval_frames = 0_u32;
    let mut interval_updates = 0_u32;
    let mut interval_megabits = 0.0;
    let mut input_state = ViewerInputState::default();
    let mut frame_size = None;
    let mut requested_frames = 0_u64;
    let mut received_frames = 0_u64;
    let mut match_host_aspect = false;
    let mut decoder = media_decoder(selection.mode)?;
    // macOS idle trials support on-demand drawing. The override is for controlled
    // comparisons only; Linux/Windows presentation remains untuned.
    #[cfg(target_os = "macos")]
    let on_demand_rendering = std::env::var_os("ASCRY_MACOS_RENDER").as_deref()
        != Some(std::ffi::OsStr::new("continuous"));
    #[cfg(not(target_os = "macos"))]
    let on_demand_rendering = false;
    let mut transport = ViewerTransport::new(channel)?;
    let request_depth = frame_request_depth(selection.mode);
    let mut outstanding = VecDeque::with_capacity(request_depth);
    let mut adaptation_warmup = request_depth;
    while outstanding.len() < request_depth {
        frame_request.clear();
        write_frame_request(
            FrameRequest {
                target_fps: cadence.target_fps(),
                target_bitrate_kbps: cadence.target_bitrate_bps() / 1_000,
            },
            &mut frame_request,
        )?;
        outstanding.push_back(Instant::now());
        transport.sender.send(&frame_request)?;
        requested_frames += 1;
    }

    let mut viewer_visible = true;
    let mut last_control = Instant::now();
    loop {
        #[cfg(target_os = "macos")]
        let wake_generation = macos_input::wake_generation();
        #[cfg(target_os = "macos")]
        let visible = window.as_ref().is_none_or(macos_input::is_visible);
        #[cfg(not(target_os = "macos"))]
        let visible = true; // Linux/Windows visibility observation is not tuned yet.
        if visible != viewer_visible || last_control.elapsed() >= Duration::from_secs(5) {
            let mut control = Vec::new();
            ascry_protocol::write_video_control(visible, &mut control)?;
            transport.sender.send(&control)?;
            last_control = Instant::now();
            viewer_visible = visible;
        }
        if viewer_visible {
            while outstanding.len() < request_depth {
                frame_request.clear();
                write_frame_request(
                    FrameRequest {
                        target_fps: cadence.target_fps(),
                        target_bitrate_kbps: cadence.target_bitrate_bps() / 1_000,
                    },
                    &mut frame_request,
                )?;
                outstanding.push_back(Instant::now());
                transport.sender.send(&frame_request)?;
                requested_frames += 1;
            }
        }
        if let Some(driver) = driver.as_mut() {
            input_state.record_poll();
            if !driver.poll(
                &mut transport.sender,
                frame_size,
                requested_frames,
                window.as_ref(),
            )? {
                send_input(&mut transport.sender, InputEvent::ReleaseAll)?;
                send_disconnect(&mut transport.sender)?;
                return Ok(());
            }
        }
        // Pump desktop events even when no complete video message has arrived.
        // The reader retains partial encrypted records; timeouts here never retry
        // a partially consumed Noise record or compromise message ordering.
        #[cfg(target_os = "macos")]
        let response = transport.receive(Duration::ZERO)?;
        #[cfg(not(target_os = "macos"))]
        let response = transport.receive(Duration::from_millis(4))?;
        if response.is_none() {
            #[cfg(target_os = "macos")]
            macos_input::wait_for_events(wake_generation);
            if let Some(active_window) = window.as_mut() {
                active_window.update();
                if !active_window.is_open() {
                    send_input(&mut transport.sender, InputEvent::ReleaseAll)?;
                    send_disconnect(&mut transport.sender)?;
                    return Ok(());
                }
                match_host_aspect |=
                    active_window.is_menu_pressed() == Some(MATCH_HOST_ASPECT_MENU_ID);
                if let Some((width, height)) = frame_size.filter(|_| driver.is_none()) {
                    input_state.poll(
                        &mut transport.sender,
                        active_window,
                        width,
                        height,
                        ordered_keys,
                    )?;
                } else {
                    ordered_keys.borrow_mut().clear();
                }
            }
            continue;
        }
        let response = response.expect("complete frame above");
        if message_type(&response)? == MessageType::VideoControl {
            ascry_protocol::read_video_control(&response)?;
            continue;
        }
        let requested_at = outstanding
            .pop_front()
            .ok_or("frame arrived without an outstanding request")?;
        let mut response = response.as_slice();
        let header = FrameHeader::read_from(&mut response)?;
        if response.len() != usize::try_from(header.payload_length)? {
            return Err("frame response does not match its declared payload length".into());
        }
        // Keep the host's two-frame pipeline full while this frame is decoded and drawn.
        // Automation sends later so its capture barriers retain their request ordering.
        if driver.is_none() && viewer_visible {
            frame_request.clear();
            write_frame_request(
                FrameRequest {
                    target_fps: cadence.target_fps(),
                    target_bitrate_kbps: cadence.target_bitrate_bps() / 1_000,
                },
                &mut frame_request,
            )?;
            outstanding.push_back(Instant::now());
            transport.sender.send(&frame_request)?;
            requested_frames += 1;
        }
        let payload = response;
        let decode_started = Instant::now();
        let update = decoder.decode(header.codec, header.width, header.height, payload)?;
        let decode_elapsed = decode_started.elapsed();
        let changed = !matches!(&update, DecodedUpdate::Unchanged);
        if changed {
            interval_updates += 1;
        }

        if window.is_none() {
            *window = Some(open_sized_viewer_window(
                "Ascry — physical console",
                usize::from(header.width),
                usize::from(header.height),
                true,
            )?);
        }
        apply_decoded_update(&mut display_pixels, header.width, header.height, update)?;
        if display_pixels.is_empty() {
            return Err("host sent an unchanged marker before the initial frame".into());
        }
        if interval_frames == 0 {
            ready();
        }

        let active_window = window.as_mut().expect("window was created above");
        if !active_window.is_open() {
            send_input(&mut transport.sender, InputEvent::ReleaseAll)?;
            send_disconnect(&mut transport.sender)?;
            return Ok(());
        }
        let submit_started = Instant::now();
        // Update the native buffer pointer even while hidden: in-flight reference
        // updates may replace storage that the native renderer still references.
        if changed || (viewer_visible && !on_demand_rendering) {
            active_window.update_with_buffer(
                &display_pixels,
                usize::from(header.width),
                usize::from(header.height),
            )?;
        } else {
            active_window.update();
        }
        #[cfg(target_os = "macos")]
        if on_demand_rendering {
            macos_input::render_on_demand(active_window, changed && viewer_visible)?;
        }
        let submit_elapsed = submit_started.elapsed();
        frame_size = Some((header.width, header.height));
        match_host_aspect |= active_window.is_menu_pressed() == Some(MATCH_HOST_ASPECT_MENU_ID);
        if driver.is_none() {
            input_state.poll(
                &mut transport.sender,
                active_window,
                header.width,
                header.height,
                ordered_keys,
            )?;
        } else {
            ordered_keys.borrow_mut().clear();
        }
        received_frames += 1;
        if let Some(driver) = driver.as_mut() {
            driver.frame(
                received_frames,
                &header,
                &display_pixels,
                driver::FrameTiming {
                    decode: decode_elapsed,
                    submit: submit_elapsed,
                    request_age: requested_at.elapsed(),
                },
            )?;
        }

        let request_to_render = requested_at.elapsed();
        if adaptation_warmup > 0 {
            adaptation_warmup -= 1;
        } else if cadence.observe(DeliverySample {
            request_to_render: request_to_render
                .saturating_sub(Duration::from_micros(u64::from(header.source_wait_micros))),
            request_depth: u8::try_from(request_depth)?,
            payload_bytes: header.payload_length,
            changed,
        }) {
            adaptation_warmup = request_depth;
            println!(
                "adapted_target_fps={} adapted_target_bitrate_kbps={}",
                cadence.target_fps(),
                cadence.target_bitrate_bps() / 1_000
            );
        }

        if driver.is_some() && viewer_visible {
            frame_request.clear();
            write_frame_request(
                FrameRequest {
                    target_fps: cadence.target_fps(),
                    target_bitrate_kbps: cadence.target_bitrate_bps() / 1_000,
                },
                &mut frame_request,
            )?;
            outstanding.push_back(Instant::now());
            transport.sender.send(&frame_request)?;
            requested_frames += 1;
        }

        interval_frames += 1;
        interval_megabits += f64::from(header.payload_length + 36) * 8.0 / 1_000_000.0;
        let interval = interval_started.elapsed();
        if interval >= Duration::from_secs(1) {
            let fps = f64::from(interval_frames) / interval.as_secs_f64();
            let updates_per_second = f64::from(interval_updates) / interval.as_secs_f64();
            let megabits = interval_megabits / interval.as_secs_f64();
            println!(
                "poll_fps={fps:.1} update_fps={updates_per_second:.1} target_fps={} bandwidth_mbps={megabits:.2} capture_ms={:.1} encode_ms={:.1} request_to_render_ms={:.1} input_poll_max_ms={:.1}",
                cadence.target_fps(),
                f64::from(header.capture_micros) / 1_000.0,
                f64::from(header.encode_micros) / 1_000.0,
                request_to_render.as_secs_f64() * 1_000.0,
                input_state.maximum_poll_gap.as_secs_f64() * 1_000.0,
            );
            current_title = viewer_title(fps, updates_per_second, cadence.target_fps(), megabits);
            if driver.is_some() {
                current_title.push_str(" — automation");
            }
            active_window.set_title(&current_title);
            input_state.maximum_poll_gap = Duration::ZERO;
            interval_started = Instant::now();
            interval_frames = 0;
            interval_updates = 0;
            interval_megabits = 0.0;
        }
        if match_host_aspect {
            match_host_aspect = false;
            let (window_width, window_height) = active_window.get_size();
            let position = active_window.get_position();
            let (width, height) = closest_matching_aspect_size(
                window_width,
                window_height,
                usize::from(header.width),
                usize::from(header.height),
            );
            // minifb installs macOS menus at application scope and does not remove
            // them when this window is replaced. Reinstalling here duplicates the
            // Display menu after every snap; other platforms keep menus per window.
            let install_menu = !cfg!(target_os = "macos");
            let mut replacement =
                open_sized_viewer_window(&current_title, width, height, install_menu)?;
            replacement.set_position(position.0, position.1);
            *window = Some(replacement);
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows", test))]
fn viewer_title(fps: f64, updates_per_second: f64, target_fps: u8, megabits: f64) -> String {
    format!(
        "Ascry — physical console — {fps:.1}/{target_fps} fps — {updates_per_second:.1} updates/s — {megabits:.2} Mbit/s"
    )
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
#[derive(Default)]
struct ViewerInputState {
    #[cfg(not(target_os = "macos"))]
    keys: std::collections::HashSet<minifb::Key>,
    #[cfg(not(target_os = "macos"))]
    buttons: [bool; 3],
    #[cfg(not(target_os = "macos"))]
    pointer: Option<(u16, u16)>,
    #[cfg(not(target_os = "macos"))]
    paste_chord_active: bool,
    #[cfg(not(target_os = "macos"))]
    was_active: bool,
    last_poll: Option<Instant>,
    maximum_poll_gap: Duration,
    #[cfg(target_os = "macos")]
    native: Option<macos_input::Input>,
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
impl ViewerInputState {
    fn record_poll(&mut self) {
        let now = Instant::now();
        if let Some(previous) = self.last_poll.replace(now) {
            self.maximum_poll_gap = self.maximum_poll_gap.max(now.duration_since(previous));
        }
    }

    fn poll(
        &mut self,
        sender: &mut impl MessageSender,
        window: &mut minifb::Window,
        width: u16,
        height: u16,
        ordered_keys: &OrderedKeyQueue,
    ) -> Result<(), Box<dyn Error>> {
        self.record_poll();
        #[cfg(target_os = "macos")]
        {
            let _ = (width, height);
            if !self
                .native
                .as_ref()
                .is_some_and(|input| input.matches(window))
            {
                send_input(sender, InputEvent::ReleaseAll)?;
                self.native = Some(macos_input::Input::new(window)?);
            }
            self.native
                .as_mut()
                .expect("native monitor installed")
                .poll(sender)?;
            ordered_keys.borrow_mut().clear();
            Ok(())
        }
        #[cfg(not(target_os = "macos"))]
        {
            let active = viewer_is_active(window);
            if active {
                send_window_input(
                    sender,
                    window,
                    width,
                    height,
                    &mut self.keys,
                    &mut self.buttons,
                    &mut self.pointer,
                    &mut self.paste_chord_active,
                    ordered_keys,
                )?;
            } else {
                if self.was_active {
                    send_input(sender, InputEvent::ReleaseAll)?;
                    self.keys.clear();
                    self.buttons.fill(false);
                    self.pointer = None;
                    self.paste_chord_active = false;
                }
                ordered_keys.borrow_mut().clear();
            }
            self.was_active = active;
            Ok(())
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
fn viewer_is_active(window: &mut minifb::Window) -> bool {
    window.is_active()
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn apply_decoded_update(
    display_pixels: &mut Vec<u32>,
    frame_width: u16,
    frame_height: u16,
    update: DecodedUpdate,
) -> Result<(), Box<dyn Error>> {
    match update {
        DecodedUpdate::Unchanged => {}
        DecodedUpdate::FullRgb32 {
            width,
            height,
            pixels,
        } => {
            if width != frame_width
                || height != frame_height
                || pixels.len() != usize::from(width) * usize::from(height)
            {
                return Err("decoded packed frame dimensions do not match pixels".into());
            }
            *display_pixels = pixels;
        }
        DecodedUpdate::FullRgb { width, height, rgb } => {
            if width != frame_width || height != frame_height {
                return Err("decoded full frame dimensions changed unexpectedly".into());
            }
            display_pixels.clear();
            display_pixels.extend(rgb.chunks_exact(3).map(rgb_pixel));
        }
        DecodedUpdate::RegionRgb {
            x,
            y,
            width,
            height,
            rgb,
        } => {
            if display_pixels.len() != usize::from(frame_width) * usize::from(frame_height) {
                return Err("region update arrived before a compatible full frame".into());
            }
            for row in 0..height {
                for column in 0..width {
                    let source = (usize::from(row) * usize::from(width) + usize::from(column)) * 3;
                    let destination =
                        usize::from(y + row) * usize::from(frame_width) + usize::from(x + column);
                    display_pixels[destination] = rgb_pixel(&rgb[source..source + 3]);
                }
            }
        }
    }
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn rgb_pixel(pixel: &[u8]) -> u32 {
    u32::from(pixel[0]) << 16 | u32::from(pixel[1]) << 8 | u32::from(pixel[2])
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "input snapshots are explicit until the client state becomes its own type"
)]
fn send_window_input(
    channel: &mut impl MessageSender,
    window: &minifb::Window,
    frame_width: u16,
    frame_height: u16,
    previous_keys: &mut std::collections::HashSet<minifb::Key>,
    previous_buttons: &mut [bool; 3],
    previous_pointer: &mut Option<(u16, u16)>,
    paste_chord_active: &mut bool,
    ordered_keys: &OrderedKeyQueue,
) -> Result<(), Box<dyn Error>> {
    use std::collections::HashSet;

    use minifb::{MouseButton, MouseMode};

    let current_keys: HashSet<_> = window.get_keys().into_iter().collect();
    let paste_pressed = paste_shortcut_pressed(&current_keys);
    if paste_pressed && !*paste_chord_active {
        send_input(channel, InputEvent::ReleaseAll)?;
        previous_keys.clear();
        ordered_keys.borrow_mut().clear();
        match local_clipboard_text() {
            Ok(text) => {
                let mut message = Vec::new();
                write_clipboard_text(&text, &mut message)?;
                channel.send(&message)?;
                println!("sent authenticated clipboard text bytes={}", text.len());
            }
            Err(error) => eprintln!("could not paste local clipboard: {error}"),
        }
    }
    if paste_pressed || *paste_chord_active {
        *paste_chord_active = paste_pressed;
        *previous_keys = current_keys;
        return Ok(());
    }
    let missing_releases: Vec<_> = previous_keys.difference(&current_keys).copied().collect();
    for key in missing_releases {
        if let Some(usage) = key_to_hid_usage(key) {
            send_input(
                channel,
                InputEvent::Key {
                    usage,
                    pressed: false,
                },
            )?;
        }
        previous_keys.remove(&key);
    }
    let missing_modifier_presses: Vec<_> = current_keys
        .difference(previous_keys)
        .copied()
        .filter(|key| is_modifier_key(*key))
        .collect();
    for key in missing_modifier_presses {
        if let Some(usage) = key_to_hid_usage(key) {
            send_input(
                channel,
                InputEvent::Key {
                    usage,
                    pressed: true,
                },
            )?;
            previous_keys.insert(key);
        }
    }
    for event in ordered_keys.borrow_mut().drain(..) {
        match event {
            OrderedKeyEvent::Key(key, pressed) => {
                if let Some(usage) = key_to_hid_usage(key) {
                    send_input(channel, InputEvent::Key { usage, pressed })?;
                    if pressed {
                        previous_keys.insert(key);
                    } else {
                        previous_keys.remove(&key);
                    }
                }
            }
        }
    }
    if let Some((x, y)) = window.get_mouse_pos(MouseMode::Discard) {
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

#[cfg(any(target_os = "linux", target_os = "windows"))]
fn is_modifier_key(key: minifb::Key) -> bool {
    matches!(
        key,
        minifb::Key::LeftShift
            | minifb::Key::RightShift
            | minifb::Key::LeftCtrl
            | minifb::Key::RightCtrl
            | minifb::Key::LeftAlt
            | minifb::Key::RightAlt
            | minifb::Key::LeftSuper
            | minifb::Key::RightSuper
    )
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn local_clipboard_text() -> Result<String, Box<dyn Error>> {
    let mut clipboard = arboard::Clipboard::new()?;
    let text = clipboard.get_text()?;
    if text.is_empty() || text.len() > ascry_protocol::MAX_CLIPBOARD_TEXT_LENGTH {
        return Err("clipboard text must contain 1 to 1048576 UTF-8 bytes".into());
    }
    Ok(text)
}

#[cfg(any(test, target_os = "linux", target_os = "windows"))]
fn paste_shortcut_pressed(keys: &std::collections::HashSet<minifb::Key>) -> bool {
    keys.contains(&minifb::Key::V) && keys.iter().any(|key| paste_modifier(*key))
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
fn paste_modifier(key: minifb::Key) -> bool {
    matches!(key, minifb::Key::LeftCtrl | minifb::Key::RightCtrl)
}

#[cfg(all(target_os = "macos", test))]
fn paste_modifier(key: minifb::Key) -> bool {
    matches!(key, minifb::Key::LeftSuper | minifb::Key::RightSuper)
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn send_input(channel: &mut impl MessageSender, event: InputEvent) -> Result<(), Box<dyn Error>> {
    let mut message = Vec::new();
    write_input_event(event, &mut message)?;
    channel.send(&message)?;
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn send_disconnect(channel: &mut impl MessageSender) -> Result<(), Box<dyn Error>> {
    let mut message = Vec::new();
    write_disconnect(&mut message)?;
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

#[cfg(any(target_os = "linux", target_os = "windows"))]
#[allow(
    clippy::cast_possible_truncation,
    reason = "the rounded wheel value is clamped to the i16 range before conversion"
)]
fn scroll_steps(value: f32) -> i16 {
    value
        .round()
        .clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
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
    Err("the viewer is not implemented on this platform".into())
}

#[cfg(test)]
mod tests {
    use super::source_wait_since;
    use super::{
        ascii_key, closest_matching_aspect_size, host_target_bitrate_bps, paste_shortcut_pressed,
        viewer_title,
    };
    use std::time::{Duration, Instant};

    #[test]
    fn packed_decoder_pixels_transfer_without_an_intermediate_copy() {
        let packed = vec![0x00ff_0000, 0x0000_ff00];
        let pointer = packed.as_ptr();
        let mut display = Vec::new();
        super::apply_decoded_update(
            &mut display,
            2,
            1,
            ascry_media::DecodedUpdate::FullRgb32 {
                width: 2,
                height: 1,
                pixels: packed,
            },
        )
        .unwrap();
        assert_eq!(display, [0x00ff_0000, 0x0000_ff00]);
        assert_eq!(display.as_ptr(), pointer);
        assert!(
            super::apply_decoded_update(
                &mut display,
                2,
                1,
                ascry_media::DecodedUpdate::FullRgb32 {
                    width: 2,
                    height: 1,
                    pixels: vec![0]
                }
            )
            .is_err()
        );
    }

    #[test]
    fn visibility_bursts_cannot_starve_bounded_frame_requests() {
        let state = super::VideoState::default();
        let (send, receive) = std::sync::mpsc::sync_channel(4);
        for n in 0..10_000 {
            state.notify_control(n % 2 == 0, &send).unwrap();
        }
        for _ in 0..2 {
            send.try_send(super::VideoJob::Frame {
                request: ascry_protocol::FrameRequest {
                    target_fps: 60,
                    target_bitrate_kbps: 20_000,
                },
                received_at: Instant::now(),
            })
            .unwrap_or_else(|_| panic!("visibility controls filled the frame queue"));
        }
        assert!(matches!(
            receive.try_recv().unwrap(),
            super::VideoJob::Control
        ));
        assert!(matches!(
            receive.try_recv().unwrap(),
            super::VideoJob::Frame { .. }
        ));
        assert!(matches!(
            receive.try_recv().unwrap(),
            super::VideoJob::Frame { .. }
        ));
        assert!(receive.try_recv().is_err());
        assert!(!state.visible.load(std::sync::atomic::Ordering::Acquire));
    }

    #[test]
    fn deliberate_wait_accounts_for_queue_overlap_without_counting_prior_time() {
        let start = Instant::now();
        let ms = Duration::from_millis;
        let waits = std::collections::VecDeque::from([
            (start, start + ms(200)),
            (start + ms(220), start + ms(420)),
        ]);
        assert_eq!(source_wait_since(start + ms(150), &waits), ms(250));
        assert_eq!(source_wait_since(start + ms(300), &waits), ms(120));
        assert_eq!(source_wait_since(start + ms(500), &waits), Duration::ZERO);
    }

    #[test]
    fn configured_authorization_observes_pairing_and_revocation_without_restart() {
        use ascry_session::{SecureChannel, generate_identity};
        use std::net::{TcpListener, TcpStream};
        let directory =
            std::env::temp_dir().join(format!("ascry-live-auth-{}", std::process::id()));
        let path = directory.join("host.conf");
        let host = crate::host_config::create_unpaired(&path).unwrap();
        let client = generate_identity().unwrap();
        let key = *client.public_key();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            let channel = SecureChannel::accept(socket, &host).unwrap();
            let authorization = super::Authorization::Configuration(&path);
            assert!(super::authorize_viewer(&channel, authorization).is_err());
            crate::host_config::authorize_client(&path, "paired-mac", &key).unwrap();
            assert_eq!(
                super::authorize_viewer(&channel, authorization).unwrap(),
                "paired-mac"
            );
            crate::host_config::revoke_client(&path, "paired-mac").unwrap();
            assert!(super::authorize_viewer(&channel, authorization).is_err());
            std::fs::write(&path, "invalid configuration").unwrap();
            assert!(super::authorize_viewer(&channel, authorization).is_err());
            std::fs::remove_dir_all(directory).unwrap();
        });
        let _channel =
            SecureChannel::connect(TcpStream::connect(address).unwrap(), &client).unwrap();
        server.join().unwrap();
    }

    #[test]
    fn aspect_snap_changes_the_closest_window_dimension() {
        assert_eq!(
            closest_matching_aspect_size(1_000, 700, 1_920, 1_080),
            (1_000, 563)
        );
        assert_eq!(
            closest_matching_aspect_size(800, 600, 1_280, 1_024),
            (800, 640)
        );
        assert_eq!(
            closest_matching_aspect_size(960, 540, 1_920, 1_080),
            (960, 540)
        );
    }

    #[test]
    fn native_paste_shortcut_requires_v_and_the_platform_modifier() {
        use std::collections::HashSet;

        use minifb::Key;

        #[cfg(target_os = "macos")]
        let modifier = Key::LeftSuper;
        #[cfg(any(target_os = "linux", target_os = "windows"))]
        let modifier = Key::LeftCtrl;
        assert!(paste_shortcut_pressed(&HashSet::from([modifier, Key::V])));
        assert!(!paste_shortcut_pressed(&HashSet::from([modifier])));
        assert!(!paste_shortcut_pressed(&HashSet::from([Key::V])));
    }

    #[test]
    fn printable_ascii_maps_to_physical_hid_keys() {
        assert_eq!(ascii_key(b'a').unwrap(), (0x04, false));
        assert_eq!(ascii_key(b'Z').unwrap(), (0x1d, true));
        assert_eq!(ascii_key(b'0').unwrap(), (0x27, false));
        assert_eq!(ascii_key(b':').unwrap(), (0x33, true));
        assert_eq!(ascii_key(b'\\').unwrap(), (0x31, false));
        assert!(ascii_key(b'\n').is_err());
        assert!(ascii_key(0x80).is_err());
    }

    #[test]
    fn host_clamps_receiver_bitrate_without_raising_low_targets() {
        assert_eq!(host_target_bitrate_bps(500), 500_000);
        assert_eq!(host_target_bitrate_bps(20_000), 20_000_000);
        assert_eq!(host_target_bitrate_bps(100_000), 20_000_000);
    }

    #[test]
    fn viewer_title_exposes_live_quality_without_excess_precision() {
        assert_eq!(
            viewer_title(27.944, 3.182, 30, 0.374),
            "Ascry — physical console — 27.9/30 fps — 3.2 updates/s — 0.37 Mbit/s"
        );
    }
}
