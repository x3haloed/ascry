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
use ascry_adaptation::{CadenceController, DeliverySample};
use ascry_media::{AdaptiveQoiEncoder, H264Encoder, RawFrame};
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use ascry_media::{DecodedUpdate, H264Decoder, QoiDecoder};
use ascry_protocol::{
    FrameHeader, FrameRequest, MediaMode, MediaOffer, MediaSelection, MessageType, message_type,
    read_clipboard_text, read_disconnect, read_frame_request, read_input_event, read_media_offer,
    read_media_selection, write_clipboard_text, write_frame_request, write_media_offer,
    write_media_selection,
};
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use ascry_protocol::{InputEvent, write_disconnect, write_input_event};
use ascry_session::{SecureChannel, SecureSender, StaticIdentity};

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod driver;
#[cfg(target_os = "macos")]
mod macos_input;
#[cfg(target_os = "macos")]
pub(crate) use macos_input::launch_viewer;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod viewer_app;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod viewer_gpu;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod viewer_input;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod viewer_sidebar;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod viewer_transport;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use viewer_transport::MessageSender;

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
const SESSION_IO_TIMEOUT: Duration = Duration::from_secs(15);
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
const STATUS_SURFACE_WIDTH: u32 = 960;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
const STATUS_SURFACE_HEIGHT: u32 = 540;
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
    encoder_device_generation: Option<u64>,
    encoder_dimensions: Option<(u16, u16)>,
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
        let encoder_stale = self.encoder_device_generation != Some(frame.device_generation)
            || self.encoder_dimensions != Some((frame.width, frame.height));
        if encoder_stale {
            // Drop the previous Media Foundation encoder before creating a new one so GPU
            // encoder sessions and D3D11 device references are released cleanly.
            self.encoder = None;
            self.encoder_device_generation = None;
            self.encoder_dimensions = None;
        }
        let encoder = match &mut self.encoder {
            Some(encoder) => encoder,
            slot @ None => {
                let initial_bitrate = if target_bitrate_bps == 0 {
                    self.startup_bitrate
                } else {
                    target_bitrate_bps
                };
                let created = crate::windows_h264::HardwareH264Encoder::new(
                    &frame,
                    initial_bitrate,
                    self.maximum_fps,
                )?;
                self.encoder_device_generation = Some(frame.device_generation);
                self.encoder_dimensions = Some((frame.width, frame.height));
                slot.insert(created)
            }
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
        match ascry_capture::open_d3d11_physical_console() {
            Ok(capture) => {
                return Ok(Box::new(WindowsHardwareVideoSource {
                    capture,
                    encoder: None,
                    encoder_device_generation: None,
                    encoder_dimensions: None,
                    startup_bitrate: DEFAULT_VIDEO_BITRATE_BPS,
                    maximum_fps,
                }));
            }
            Err(error) => {
                eprintln!("Windows D3D11 Desktop Duplication unavailable: {error}; using software");
            }
        }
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
    #[cfg(target_os = "windows")]
    if crate::windows_console::supervised() {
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
        #[cfg(target_os = "windows")]
        if crate::windows_console::stopping() {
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
        #[cfg(target_os = "windows")]
        crate::windows_console::track_socket(Some(&client))?;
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
        #[cfg(target_os = "windows")]
        crate::windows_console::track_socket(None)?;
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
    // Winsock inherits nonblocking mode from a nonblocking TcpListener;
    // normalize accepted sockets back to blocking mode for Noise I/O.
    client.set_nonblocking(false)?;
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
            &format!("remote key released at physical-console pressed={pressed}"),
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
pub fn view(
    address: &str,
    identity: &StaticIdentity,
    expected_host: &[u8; 32],
) -> Result<(), Box<dyn Error>> {
    viewer_app::run_viewer(address, identity, expected_host, Duration::ZERO, None)
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
pub fn drive(
    address: &str,
    identity: &StaticIdentity,
    expected_host: &[u8; 32],
    output_directory: &Path,
) -> Result<(), Box<dyn Error>> {
    // Automation fails closed on interruption; it never replays a stale gesture.
    viewer_app::run_viewer(
        address,
        identity,
        expected_host,
        Duration::ZERO,
        Some(output_directory),
    )
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
pub fn view_reconnecting(
    address: &str,
    identity: &StaticIdentity,
    expected_host: &[u8; 32],
    reconnect_for: Duration,
) -> Result<(), Box<dyn Error>> {
    viewer_app::run_viewer(address, identity, expected_host, reconnect_for, None)
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows", test))]
fn viewer_title(fps: f64, updates_per_second: f64, target_fps: u8, megabits: f64) -> String {
    format!(
        "Ascry — physical console — {fps:.1}/{target_fps} fps — {updates_per_second:.1} updates/s — {megabits:.2} Mbit/s"
    )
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

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn local_clipboard_text() -> Result<String, Box<dyn Error>> {
    let mut clipboard = arboard::Clipboard::new()?;
    let text = clipboard.get_text()?;
    if text.is_empty() || text.len() > ascry_protocol::MAX_CLIPBOARD_TEXT_LENGTH {
        return Err("clipboard text must contain 1 to 1048576 UTF-8 bytes".into());
    }
    Ok(text)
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
    reason = "driver pointer coordinates are finite bounded floats"
)]
fn normalize_pointer(position: f32, window_extent: usize, _frame_extent: u16) -> u16 {
    if window_extent <= 1 {
        return 0;
    }
    let maximum = (window_extent - 1) as f32;
    let normalized = position.clamp(0.0, maximum) / maximum * f32::from(u16::MAX);
    normalized.round() as u16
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
    use super::{ascii_key, host_target_bitrate_bps, viewer_title};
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
