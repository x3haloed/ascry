//! Event-driven `winit` + `wgpu` viewer session lifecycle.

use std::collections::VecDeque;
use std::error::Error;
use std::net::TcpStream;
use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use ascry_adaptation::{CadenceController, DeliverySample};
use ascry_media::{DecodedUpdate, VideoDecoder};
use ascry_protocol::{
    FrameHeader, FrameRequest, InputEvent, MediaMode, MediaSelection, MessageType, message_type,
    write_frame_request,
};
use ascry_session::{SecureChannel, StaticIdentity};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::{Window, WindowAttributes, WindowId};

use super::driver::{self, Driver};
use super::viewer_gpu::{GpuPresenter, LensProjection, LensState};
use super::viewer_input::ViewerInput;
use super::viewer_sidebar::ViewerSidebar;
use super::viewer_transport::{ViewerTransport, WakeCallback};
use super::{
    DEFAULT_VIDEO_BITRATE_BPS, SESSION_IO_TIMEOUT, STATUS_SURFACE_HEIGHT, STATUS_SURFACE_WIDTH,
    apply_decoded_update, frame_request_depth, media_decoder, negotiate_media, send_disconnect,
    send_input, viewer_title,
};

const INTERACTIVE_WINDOW_WIDTH: f64 = 1280.0;
const INTERACTIVE_WINDOW_HEIGHT: f64 = 760.0;

enum ViewerWake {
    Connected {
        attempt_id: u64,
        result: Result<(SecureChannel<TcpStream>, MediaSelection), String>,
    },
    Transport,
    Driver,
}

enum SessionPhase {
    Connecting,
    Active(Box<ActiveSession>),
    WaitingReconnect { retry_at: Instant },
    Exiting,
}

struct ActiveSession {
    transport: ViewerTransport,
    decoder: Box<dyn VideoDecoder>,
    cadence: CadenceController,
    request_depth: usize,
    outstanding: VecDeque<Instant>,
    adaptation_warmup: usize,
    display_pixels: Vec<u32>,
    frame_size: Option<(u16, u16)>,
    requested_frames: u64,
    received_frames: u64,
    viewer_visible: bool,
    last_control: Instant,
    interval_started: Instant,
    interval_frames: u32,
    interval_updates: u32,
    interval_megabits: f64,
    last_poll: Option<Instant>,
    maximum_poll_gap: Duration,
    established: bool,
    on_demand_rendering: bool,
    input: ViewerInput,
}

impl ActiveSession {
    fn new(
        channel: SecureChannel<TcpStream>,
        selection: MediaSelection,
        transport_wake: WakeCallback,
    ) -> Result<Self, Box<dyn Error>> {
        let cadence = if selection.mode == MediaMode::H264 {
            CadenceController::new(selection.maximum_fps)
        } else {
            CadenceController::with_bitrate(
                selection.maximum_fps,
                DEFAULT_VIDEO_BITRATE_BPS,
                DEFAULT_VIDEO_BITRATE_BPS,
            )
        };
        let decoder = media_decoder(selection.mode)?;
        #[cfg(target_os = "macos")]
        let on_demand_rendering = std::env::var_os("ASCRY_MACOS_RENDER").as_deref()
            != Some(std::ffi::OsStr::new("continuous"));
        #[cfg(not(target_os = "macos"))]
        let on_demand_rendering = true;

        let mut transport = ViewerTransport::with_wake(channel, Some(transport_wake))?;
        let request_depth = frame_request_depth(selection.mode);
        let mut outstanding = VecDeque::with_capacity(request_depth);
        let mut frame_request = Vec::new();
        let mut requested_frames = 0_u64;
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
        Ok(Self {
            transport,
            decoder,
            cadence,
            request_depth,
            outstanding,
            adaptation_warmup: request_depth,
            display_pixels: Vec::new(),
            frame_size: None,
            requested_frames,
            received_frames: 0,
            viewer_visible: true,
            last_control: Instant::now(),
            interval_started: Instant::now(),
            interval_frames: 0,
            interval_updates: 0,
            interval_megabits: 0.0,
            last_poll: None,
            maximum_poll_gap: Duration::ZERO,
            established: false,
            on_demand_rendering,
            input: ViewerInput::default(),
        })
    }

    fn record_poll(&mut self) {
        let now = Instant::now();
        if let Some(previous) = self.last_poll.replace(now) {
            self.maximum_poll_gap = self.maximum_poll_gap.max(now.duration_since(previous));
        }
    }

    fn send_one_frame_request(&mut self) -> Result<(), Box<dyn Error>> {
        let mut frame_request = Vec::new();
        write_frame_request(
            FrameRequest {
                target_fps: self.cadence.target_fps(),
                target_bitrate_kbps: self.cadence.target_bitrate_bps() / 1_000,
            },
            &mut frame_request,
        )?;
        self.outstanding.push_back(Instant::now());
        self.transport.sender.send(&frame_request)?;
        self.requested_frames += 1;
        Ok(())
    }
}

struct ViewerApp {
    address: String,
    identity: StaticIdentity,
    expected_host: [u8; 32],
    reconnect_for: Duration,
    proxy: EventLoopProxy<ViewerWake>,
    driver: Option<Driver>,
    window: Option<Arc<Window>>,
    presenter: Option<GpuPresenter>,
    sidebar: Option<ViewerSidebar>,
    lens: LensState,
    last_cursor_px: Option<(f64, f64)>,
    window_focused: bool,
    last_edge_push_tick: Option<Instant>,
    phase: SessionPhase,
    attempt_id: u64,
    outage_started: Option<Instant>,
    occluded: bool,
    exit_result: Result<(), Box<dyn Error>>,
}

impl ViewerApp {
    fn initial_title(&self) -> &'static str {
        if self.driver.is_some() {
            "Ascry — automation — connecting"
        } else {
            "Ascry — connecting"
        }
    }

    fn initial_window_size(&self) -> LogicalSize<f64> {
        if self.driver.is_some() {
            LogicalSize::new(
                f64::from(STATUS_SURFACE_WIDTH),
                f64::from(STATUS_SURFACE_HEIGHT),
            )
        } else {
            LogicalSize::new(INTERACTIVE_WINDOW_WIDTH, INTERACTIVE_WINDOW_HEIGHT)
        }
    }

    fn sidebar_visible(&self) -> bool {
        if self.sidebar.is_none() {
            return false;
        }
        let surface_size = self
            .presenter
            .as_ref()
            .map_or((0, 0), GpuPresenter::surface_size);
        let frame_size = self.presenter.as_ref().and_then(GpuPresenter::frame_size);
        let scale = self.window.as_ref().map_or(1.0, |w| w.scale_factor());
        ViewerSidebar::should_show(surface_size, scale, frame_size)
    }

    fn sync_sidebar_visibility(&mut self) {
        if !self.sidebar_visible() {
            self.lens.zoom = super::viewer_gpu::MIN_ZOOM;
            self.lens.center_x = 0.5;
            self.lens.center_y = 0.5;
            self.last_edge_push_tick = None;
            if let Some(sidebar) = self.sidebar.as_mut() {
                sidebar.clear_drag();
            }
        }
    }

    fn canvas_size_px(&self) -> (u32, u32) {
        let Some(presenter) = self.presenter.as_ref() else {
            return (0, 0);
        };
        let (surface_w, surface_h) = presenter.surface_size();
        let sidebar_w = if self.sidebar_visible() {
            let scale = self.window.as_ref().map_or(1.0, |w| w.scale_factor());
            ViewerSidebar::width_px(surface_w, scale)
        } else {
            0
        };
        (surface_w.saturating_sub(sidebar_w), surface_h)
    }

    fn current_projection(&self) -> LensProjection {
        let (canvas_w, canvas_h) = self.canvas_size_px();
        let (frame_w, frame_h) = self
            .presenter
            .as_ref()
            .and_then(GpuPresenter::frame_size)
            .unwrap_or((1, 1));
        let scale_factor = self.window.as_ref().map_or(1.0, |w| w.scale_factor());
        self.lens
            .project(canvas_w, canvas_h, frame_w, frame_h, scale_factor)
    }

    fn pointer_in_sidebar(&self) -> bool {
        if !self.sidebar_visible() {
            return false;
        }
        let (canvas_w, _) = self.canvas_size_px();
        self.last_cursor_px
            .is_some_and(|(x, _)| x >= f64::from(canvas_w))
    }

    fn is_viewer_visible(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            self.window.as_ref().is_none_or(|window| {
                let win_visible = window.is_visible().unwrap_or(true);
                let minimized = window.is_minimized().unwrap_or(false);
                win_visible && !minimized && (!self.occluded || self.driver.is_some())
            })
        }
        #[cfg(not(target_os = "macos"))]
        {
            // Linux/Windows visibility observation is not tuned yet.
            let _ = self.occluded;
            true
        }
    }

    fn spawn_connector(&mut self) {
        self.attempt_id = self.attempt_id.saturating_add(1);
        let attempt_id = self.attempt_id;
        let address = self.address.clone();
        let identity = self.identity.clone();
        let expected_host = self.expected_host;
        let proxy = self.proxy.clone();
        self.phase = SessionPhase::Connecting;
        thread::spawn(move || {
            let result = connect_and_negotiate(&address, &identity, &expected_host)
                .map_err(|error| error.to_string());
            let _ = proxy.send_event(ViewerWake::Connected { attempt_id, result });
        });
    }

    fn exit_cleanly(&mut self, event_loop: &ActiveEventLoop) {
        if let SessionPhase::Active(mut session) =
            std::mem::replace(&mut self.phase, SessionPhase::Exiting)
        {
            let _ = send_input(&mut session.transport.sender, InputEvent::ReleaseAll);
            let _ = send_disconnect(&mut session.transport.sender);
        }
        self.exit_result = Ok(());
        event_loop.exit();
    }

    fn exit_with_error(&mut self, event_loop: &ActiveEventLoop, error: Box<dyn Error>) {
        self.phase = SessionPhase::Exiting;
        self.exit_result = Err(error);
        event_loop.exit();
    }

    fn handle_session_error(
        &mut self,
        event_loop: &ActiveEventLoop,
        established: bool,
        error: Box<dyn Error>,
    ) {
        if self.reconnect_for.is_zero() {
            self.exit_with_error(event_loop, error);
            return;
        }
        if let Some(presenter) = self.presenter.as_mut() {
            presenter.clear_to_status();
        }
        if let Some(window) = self.window.as_ref() {
            window.request_redraw();
        }
        if established || self.outage_started.is_none() {
            self.outage_started = Some(Instant::now());
        }
        let elapsed = self
            .outage_started
            .expect("outage start was set above")
            .elapsed();
        if elapsed >= self.reconnect_for {
            self.exit_with_error(
                event_loop,
                format!(
                    "connection did not recover within {} seconds; last error: {error}",
                    self.reconnect_for.as_secs()
                )
                .into(),
            );
            return;
        }
        let remaining = self.reconnect_for.saturating_sub(elapsed);
        eprintln!(
            "connection interrupted: {error}; retrying for up to {} more seconds",
            remaining.as_secs()
        );
        if let Some(window) = self.window.as_ref() {
            window.set_title(&format!(
                "Ascry — reconnecting ({}s remaining)",
                remaining.as_secs()
            ));
        }
        let delay = Duration::from_secs(1).min(remaining);
        self.phase = SessionPhase::WaitingReconnect {
            retry_at: Instant::now() + delay,
        };
    }

    fn pump_active_session(&mut self, event_loop: &ActiveEventLoop) {
        let visible = self.is_viewer_visible();
        let result = self.pump_active_inner(visible);
        match result {
            Ok(true) => {}
            Ok(false) => self.exit_cleanly(event_loop),
            Err(error) => {
                let established = matches!(
                    &self.phase,
                    SessionPhase::Active(session) if session.established
                );
                self.handle_session_error(event_loop, established, error);
            }
        }
    }

    #[allow(
        clippy::too_many_lines,
        reason = "single active-session pump keeps frame, visibility, and driver barriers atomic"
    )]
    fn pump_active_inner(&mut self, visible: bool) -> Result<bool, Box<dyn Error>> {
        let SessionPhase::Active(session) = &mut self.phase else {
            return Ok(true);
        };
        if visible != session.viewer_visible
            || session.last_control.elapsed() >= Duration::from_secs(5)
        {
            let mut control = Vec::new();
            ascry_protocol::write_video_control(visible, &mut control)?;
            session.transport.sender.send(&control)?;
            session.last_control = Instant::now();
            session.viewer_visible = visible;
        }
        if session.viewer_visible {
            while session.outstanding.len() < session.request_depth {
                session.send_one_frame_request()?;
            }
        }
        if let Some(driver) = self.driver.as_mut() {
            session.record_poll();
            if !driver.poll(
                &mut session.transport.sender,
                session.frame_size,
                session.requested_frames,
                self.window.as_deref(),
            )? {
                return Ok(false);
            }
        }

        // Drain currently queued transport messages without starving window events.
        for _ in 0..8 {
            let Some(response) = session.transport.try_receive()? else {
                break;
            };
            if message_type(&response)? == MessageType::VideoControl {
                ascry_protocol::read_video_control(&response)?;
                continue;
            }
            let requested_at = session
                .outstanding
                .pop_front()
                .ok_or("frame arrived without an outstanding request")?;
            let mut payload = response.as_slice();
            let header = FrameHeader::read_from(&mut payload)?;
            if payload.len() != usize::try_from(header.payload_length)? {
                return Err("frame response does not match its declared payload length".into());
            }
            // Keep the host's two-frame pipeline full while this frame is decoded and uploaded.
            // Automation sends later so its capture barriers retain their request ordering.
            if self.driver.is_none() && session.viewer_visible {
                session.send_one_frame_request()?;
            }

            let decode_started = Instant::now();
            let update =
                session
                    .decoder
                    .decode(header.codec, header.width, header.height, payload)?;
            let decode_elapsed = decode_started.elapsed();
            let changed = !matches!(&update, DecodedUpdate::Unchanged);
            if changed {
                session.interval_updates += 1;
            }

            apply_decoded_update(
                &mut session.display_pixels,
                header.width,
                header.height,
                update,
            )?;
            if session.display_pixels.is_empty() {
                return Err("host sent an unchanged marker before the initial frame".into());
            }
            if !session.established {
                session.established = true;
            }

            let submit_started = Instant::now();
            if changed {
                if let Some(presenter) = self.presenter.as_mut() {
                    presenter.upload_frame(header.width, header.height, &session.display_pixels)?;
                }
            }
            if let Some(window) = self.window.as_ref() {
                if session.viewer_visible && (changed || !session.on_demand_rendering) {
                    window.request_redraw();
                }
            }
            let submit_elapsed = submit_started.elapsed();
            session.frame_size = Some((header.width, header.height));
            session.received_frames += 1;

            if let Some(driver) = self.driver.as_mut() {
                driver.frame(
                    session.received_frames,
                    &header,
                    &session.display_pixels,
                    driver::FrameTiming {
                        decode: decode_elapsed,
                        submit: submit_elapsed,
                        request_age: requested_at.elapsed(),
                    },
                )?;
            }

            let request_to_render = requested_at.elapsed();
            if session.adaptation_warmup > 0 {
                session.adaptation_warmup -= 1;
            } else if session.cadence.observe(DeliverySample {
                request_to_render: request_to_render
                    .saturating_sub(Duration::from_micros(u64::from(header.source_wait_micros))),
                request_depth: u8::try_from(session.request_depth)?,
                payload_bytes: header.payload_length,
                changed,
            }) {
                session.adaptation_warmup = session.request_depth;
                println!(
                    "adapted_target_fps={} adapted_target_bitrate_kbps={}",
                    session.cadence.target_fps(),
                    session.cadence.target_bitrate_bps() / 1_000
                );
            }

            if self.driver.is_some() && session.viewer_visible {
                session.send_one_frame_request()?;
            }

            session.interval_frames += 1;
            session.interval_megabits += f64::from(header.payload_length + 36) * 8.0 / 1_000_000.0;
            let interval = session.interval_started.elapsed();
            if interval >= Duration::from_secs(1) {
                let fps = f64::from(session.interval_frames) / interval.as_secs_f64();
                let updates_per_second =
                    f64::from(session.interval_updates) / interval.as_secs_f64();
                let megabits = session.interval_megabits / interval.as_secs_f64();
                println!(
                    "poll_fps={fps:.1} update_fps={updates_per_second:.1} target_fps={} bandwidth_mbps={megabits:.2} capture_ms={:.1} encode_ms={:.1} request_to_render_ms={:.1} input_poll_max_ms={:.1}",
                    session.cadence.target_fps(),
                    f64::from(header.capture_micros) / 1_000.0,
                    f64::from(header.encode_micros) / 1_000.0,
                    request_to_render.as_secs_f64() * 1_000.0,
                    session.maximum_poll_gap.as_secs_f64() * 1_000.0,
                );
                let mut title = viewer_title(
                    fps,
                    updates_per_second,
                    session.cadence.target_fps(),
                    megabits,
                );
                if self.driver.is_some() {
                    title.push_str(" — automation");
                }
                if let Some(window) = self.window.as_ref() {
                    window.set_title(&title);
                }
                session.maximum_poll_gap = Duration::ZERO;
                session.interval_started = Instant::now();
                session.interval_frames = 0;
                session.interval_updates = 0;
                session.interval_megabits = 0.0;
            }
        }
        Ok(true)
    }

    fn step_edge_push(&mut self, event_loop: &ActiveEventLoop) -> bool {
        let can_push = self.driver.is_none()
            && self.sidebar_visible()
            && self.window_focused
            && self.is_viewer_visible()
            && !self
                .sidebar
                .as_ref()
                .is_some_and(ViewerSidebar::is_dragging);
        let Some(cursor_px) = self.last_cursor_px.filter(|_| can_push) else {
            self.last_edge_push_tick = None;
            return false;
        };
        let projection = self.current_projection();
        let scale = self.window.as_ref().map_or(1.0, |w| w.scale_factor());
        let velocity = self.lens.edge_push_velocity(cursor_px, projection, scale);
        if velocity == (0.0, 0.0) {
            self.last_edge_push_tick = None;
            return false;
        }
        let now = Instant::now();
        let dt = self
            .last_edge_push_tick
            .replace(now)
            .map_or(0.0, |previous| now.duration_since(previous).as_secs_f64());
        if self.lens.step_edge_push(velocity, dt, projection.uv) {
            if let Some(window) = self.window.as_ref() {
                window.request_redraw();
            }
            let updated_projection = self.current_projection();
            if let SessionPhase::Active(session) = &mut self.phase
                && session.frame_size.is_some()
                && let Err(error) = session.input.sync_pointer(
                    cursor_px,
                    &mut session.transport.sender,
                    updated_projection,
                )
            {
                let established = session.established;
                self.handle_session_error(event_loop, established, error);
                return false;
            }
        }
        true
    }

    fn handle_remote_input_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        event: &WindowEvent,
        is_pointer_event: bool,
    ) {
        if self.driver.is_some() {
            return;
        }
        let sidebar_owns_pointer = self.sidebar_visible()
            && is_pointer_event
            && (self.pointer_in_sidebar()
                || self
                    .sidebar
                    .as_ref()
                    .is_some_and(ViewerSidebar::is_dragging));
        if sidebar_owns_pointer {
            if matches!(
                event,
                WindowEvent::MouseInput {
                    state: ElementState::Pressed,
                    ..
                }
            ) && let SessionPhase::Active(session) = &mut self.phase
                && session.input.has_held_modifiers()
            {
                let _ = session.input.reset(&mut session.transport.sender);
            }
            return;
        }

        let projection = self.current_projection();
        let SessionPhase::Active(session) = &mut self.phase else {
            return;
        };
        session.record_poll();
        if session.frame_size.is_none() && !matches!(event, WindowEvent::Focused(false)) {
            return;
        }
        if let Err(error) =
            session
                .input
                .handle_window_event(event, &mut session.transport.sender, projection)
        {
            let established = session.established;
            self.handle_session_error(event_loop, established, error);
        }
    }

    fn send_ctrl_alt_del(&mut self, event_loop: &ActiveEventLoop) {
        let SessionPhase::Active(session) = &mut self.phase else {
            return;
        };
        let sequence = [
            InputEvent::ReleaseAll,
            InputEvent::Key {
                usage: 0xe0,
                pressed: true,
            },
            InputEvent::Key {
                usage: 0xe2,
                pressed: true,
            },
            InputEvent::Key {
                usage: 0x4c,
                pressed: true,
            },
            InputEvent::Key {
                usage: 0x4c,
                pressed: false,
            },
            InputEvent::Key {
                usage: 0xe2,
                pressed: false,
            },
            InputEvent::Key {
                usage: 0xe0,
                pressed: false,
            },
            InputEvent::ReleaseAll,
        ];
        session.input.clear_local_state();
        for event in sequence {
            if let Err(error) = send_input(&mut session.transport.sender, event) {
                let established = session.established;
                self.handle_session_error(event_loop, established, error);
                return;
            }
        }
    }

    fn render_frame(&mut self, event_loop: &ActiveEventLoop) {
        self.sync_sidebar_visibility();
        let show_sidebar = self.sidebar_visible();
        let initial_projection = self.current_projection();
        let surface_size = self
            .presenter
            .as_ref()
            .map_or((0, 0), GpuPresenter::surface_size);
        let frame_size = self.presenter.as_ref().and_then(GpuPresenter::frame_size);

        let session_active = matches!(self.phase, SessionPhase::Active(_));
        let sidebar_frame = if show_sidebar
            && let (Some(window), Some(sidebar)) = (self.window.as_ref(), self.sidebar.as_mut())
        {
            Some(sidebar.prepare(
                window,
                surface_size,
                frame_size,
                session_active,
                &mut self.lens,
                initial_projection,
            ))
        } else {
            None
        };

        if sidebar_frame
            .as_ref()
            .is_some_and(|frame| frame.send_ctrl_alt_del)
        {
            self.send_ctrl_alt_del(event_loop);
        }

        // Recompute projection immediately if the minimap or zoom slider moved so the
        // left canvas updates on the exact same frame with zero lag.
        let projection = if sidebar_frame
            .as_ref()
            .is_some_and(|frame| frame.lens_changed)
        {
            self.current_projection()
        } else {
            initial_projection
        };
        let needs_followup_repaint = sidebar_frame
            .as_ref()
            .is_some_and(|frame| frame.lens_changed);

        if let Some(presenter) = self.presenter.as_mut() {
            let overlay = sidebar_frame
                .as_ref()
                .map(super::viewer_sidebar::SidebarFrame::as_overlay);
            if let Err(error) = presenter.render(projection, overlay.as_ref()) {
                self.exit_with_error(event_loop, error);
                return;
            }
        }
        if needs_followup_repaint {
            if let Some(window) = self.window.as_ref() {
                window.request_redraw();
            }
        }
    }
}

impl ApplicationHandler<ViewerWake> for ViewerApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attributes = WindowAttributes::default()
            .with_title(self.initial_title())
            .with_inner_size(self.initial_window_size())
            .with_resizable(true);
        let window = match event_loop.create_window(attributes) {
            Ok(window) => Arc::new(window),
            Err(error) => {
                self.exit_with_error(event_loop, error.into());
                return;
            }
        };
        window.set_ime_allowed(false);
        let presenter = match GpuPresenter::new(Arc::clone(&window)) {
            Ok(presenter) => presenter,
            Err(error) => {
                self.exit_with_error(event_loop, error);
                return;
            }
        };
        let sidebar = self.driver.is_none().then(|| ViewerSidebar::new(&window));
        window.request_redraw();
        self.window = Some(window);
        self.presenter = Some(presenter);
        self.sidebar = sidebar;
        self.spawn_connector();
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: ViewerWake) {
        match event {
            ViewerWake::Connected { attempt_id, result } => {
                if attempt_id != self.attempt_id || matches!(self.phase, SessionPhase::Exiting) {
                    return;
                }
                match result {
                    Ok((channel, selection)) => {
                        let proxy = self.proxy.clone();
                        let wake: WakeCallback = Arc::new(move || {
                            let _ = proxy.send_event(ViewerWake::Transport);
                        });
                        match ActiveSession::new(channel, selection, wake) {
                            Ok(session) => {
                                if let Some(window) = self.window.as_ref() {
                                    window.set_title("Ascry — connected — waiting for desktop");
                                }
                                self.phase = SessionPhase::Active(Box::new(session));
                                self.pump_active_session(event_loop);
                            }
                            Err(error) => {
                                self.handle_session_error(event_loop, false, error);
                            }
                        }
                    }
                    Err(message) => {
                        self.handle_session_error(event_loop, false, message.into());
                    }
                }
            }
            ViewerWake::Transport | ViewerWake::Driver => {
                self.pump_active_session(event_loop);
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        if let WindowEvent::CursorMoved { position, .. } = &event {
            self.last_cursor_px = Some((position.x, position.y));
        } else if matches!(&event, WindowEvent::CursorLeft { .. }) {
            self.last_cursor_px = None;
            self.last_edge_push_tick = None;
        } else if let WindowEvent::Focused(focused) = &event {
            self.window_focused = *focused;
            if !focused {
                self.last_edge_push_tick = None;
            }
        }

        // Feed pointer, focus, resize, and scale events to the sidebar egui state.
        // Keyboard events are kept out of egui so typing and shortcuts always reach the host.
        let is_pointer_event = matches!(
            &event,
            WindowEvent::CursorMoved { .. }
                | WindowEvent::CursorLeft { .. }
                | WindowEvent::MouseInput { .. }
                | WindowEvent::MouseWheel { .. }
        );
        let forward_to_sidebar = (self.sidebar_visible() && is_pointer_event)
            || matches!(
                &event,
                WindowEvent::Focused(_)
                    | WindowEvent::Resized(_)
                    | WindowEvent::ScaleFactorChanged { .. }
            );
        if forward_to_sidebar
            && let (Some(window), Some(sidebar)) = (self.window.as_ref(), self.sidebar.as_mut())
            && sidebar.on_window_event(window, &event)
        {
            window.request_redraw();
        }

        match event {
            WindowEvent::CloseRequested => {
                self.exit_cleanly(event_loop);
            }
            WindowEvent::Resized(size) => {
                if let Some(presenter) = self.presenter.as_mut() {
                    presenter.resize(size.width, size.height);
                }
                self.sync_sidebar_visibility();
                if let Some(window) = self.window.as_ref() {
                    window.request_redraw();
                }
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                if let (Some(window), Some(presenter)) =
                    (self.window.as_ref(), self.presenter.as_mut())
                {
                    let size = window.inner_size();
                    presenter.resize(size.width, size.height);
                }
                self.sync_sidebar_visibility();
                if let Some(window) = self.window.as_ref() {
                    window.request_redraw();
                }
            }
            WindowEvent::Occluded(occluded) => {
                self.occluded = occluded;
                self.pump_active_session(event_loop);
            }
            WindowEvent::RedrawRequested => {
                self.render_frame(event_loop);
            }
            other => {
                self.handle_remote_input_event(event_loop, &other, is_pointer_event);
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        match &self.phase {
            SessionPhase::Connecting => {
                event_loop.set_control_flow(ControlFlow::Wait);
            }
            SessionPhase::WaitingReconnect { retry_at } => {
                let retry_at = *retry_at;
                if Instant::now() >= retry_at {
                    self.spawn_connector();
                    event_loop.set_control_flow(ControlFlow::Wait);
                } else {
                    event_loop.set_control_flow(ControlFlow::WaitUntil(retry_at));
                }
            }
            SessionPhase::Active(_) => {
                self.pump_active_session(event_loop);
                let edge_pushing = self.step_edge_push(event_loop);
                if let SessionPhase::Active(session) = &self.phase {
                    let next_control = session.last_control + Duration::from_secs(5);
                    let mut deadline = next_control;
                    if edge_pushing {
                        deadline = deadline.min(Instant::now() + Duration::from_millis(16));
                    }
                    if self
                        .driver
                        .as_ref()
                        .is_some_and(Driver::has_pending_window_transition)
                    {
                        deadline = deadline.min(Instant::now() + Duration::from_millis(20));
                    }
                    event_loop.set_control_flow(ControlFlow::WaitUntil(deadline));
                }
            }
            SessionPhase::Exiting => {
                event_loop.exit();
            }
        }
    }
}

fn connect_and_negotiate(
    address: &str,
    identity: &StaticIdentity,
    expected_host: &[u8; 32],
) -> Result<(SecureChannel<TcpStream>, MediaSelection), Box<dyn Error>> {
    let stream = crate::network::connect(address)?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(SESSION_IO_TIMEOUT))?;
    stream.set_write_timeout(Some(SESSION_IO_TIMEOUT))?;
    let mut channel = SecureChannel::connect(stream, identity)?;
    channel.require_remote(expected_host)?;
    let selection = negotiate_media(&mut channel, 60)?;
    Ok((channel, selection))
}

pub(super) fn run_viewer(
    address: &str,
    identity: &StaticIdentity,
    expected_host: &[u8; 32],
    reconnect_for: Duration,
    driver_directory: Option<&Path>,
) -> Result<(), Box<dyn Error>> {
    let mut builder = EventLoop::<ViewerWake>::with_user_event();
    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::EventLoopBuilderExtMacOS as _;
        // Keep local menu shortcuts (Cmd+Q, Cmd+H, Cmd+M, Cmd+W) from stealing remote keys.
        builder.with_default_menu(false);
    }
    let event_loop = builder.build()?;
    let proxy = event_loop.create_proxy();
    let driver = match driver_directory {
        Some(directory) => {
            let driver_proxy = proxy.clone();
            let wake: WakeCallback = Arc::new(move || {
                let _ = driver_proxy.send_event(ViewerWake::Driver);
            });
            Some(Driver::start_with_wake(directory, Some(wake))?)
        }
        None => None,
    };
    let mut app = ViewerApp {
        address: address.to_owned(),
        identity: identity.clone(),
        expected_host: *expected_host,
        reconnect_for,
        proxy,
        driver,
        window: None,
        presenter: None,
        sidebar: None,
        lens: LensState::default(),
        last_cursor_px: None,
        window_focused: true,
        last_edge_push_tick: None,
        phase: SessionPhase::Connecting,
        attempt_id: 0,
        outage_started: None,
        occluded: false,
        exit_result: Ok(()),
    };
    event_loop.run_app(&mut app)?;
    app.exit_result
}
