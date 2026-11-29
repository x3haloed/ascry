//! Explicit stdin control of the real viewer, for repeatable integration tests.
//! No listener, alternate credentials, or host-side command execution is added.

use std::error::Error;
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use ascry_protocol::{FrameHeader, InputEvent, PointerButton, write_clipboard_text};
use serde::Deserialize;
use serde_json::json;

use super::viewer_transport::WakeCallback;
use super::{MessageSender, normalize_pointer, send_input};
use winit::window::Window;

/// Viewer processing timings; submission excludes physical display scanout.
#[derive(Clone, Copy)]
pub struct FrameTiming {
    pub decode: Duration,
    pub submit: Duration,
    pub request_age: Duration,
}

const MAX_COMMAND_BYTES: u64 = 4096;

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    Minimize {
        id: u64,
        minimized: bool,
    },
    Move {
        id: u64,
        x: u16,
        y: u16,
    },
    Button {
        id: u64,
        button: Button,
        pressed: bool,
    },
    Key {
        id: u64,
        usage: u16,
        pressed: bool,
    },
    Scroll {
        id: u64,
        horizontal: i16,
        vertical: i16,
    },
    Paste {
        id: u64,
        text: String,
    },
    Capture {
        id: u64,
    },
    WatchPixel(PixelWatchCommand),
    Release {
        id: u64,
    },
    Close {
        id: u64,
    },
}

#[derive(Debug, Deserialize, Clone, Copy)]
#[serde(deny_unknown_fields)]
struct PixelWatchCommand {
    id: u64,
    x: u16,
    y: u16,
    r: u8,
    g: u8,
    b: u8,
    tolerance: u8,
    click: Option<Click>,
}

#[derive(Debug, Deserialize, Clone, Copy)]
#[serde(deny_unknown_fields)]
struct Click {
    x: u16,
    y: u16,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Button {
    Left,
    Middle,
    Right,
}

impl Command {
    const fn id(&self) -> u64 {
        match *self {
            Self::Minimize { id, .. }
            | Self::Move { id, .. }
            | Self::Button { id, .. }
            | Self::Key { id, .. }
            | Self::Scroll { id, .. }
            | Self::Paste { id, .. }
            | Self::Capture { id }
            | Self::Release { id }
            | Self::Close { id } => id,
            Self::WatchPixel(ref watch) => watch.id,
        }
    }
}

pub(super) struct Driver {
    commands: Receiver<Result<Command, String>>,
    directory: PathBuf,
    pending_capture: Option<(u64, u64)>,
    pending_pixel: Option<PixelWatch>,
    pending_window: Option<(u64, bool, Instant)>,
    last_id: Option<u64>,
    started: Instant,
    ready: bool,
    last_sequence: u64,
}

impl Driver {
    pub fn start_with_wake(
        directory: &Path,
        wake: Option<WakeCallback>,
    ) -> Result<Self, Box<dyn Error>> {
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt as _;
            builder.mode(0o700);
        }
        // A fresh directory prevents snapshots from overwriting existing data.
        builder.create(directory)?;
        let (sender, commands) = mpsc::sync_channel(32);
        std::thread::spawn(move || {
            let stdin = io::stdin();
            let mut reader = stdin.lock();
            loop {
                let mut line = Vec::new();
                match reader
                    .by_ref()
                    .take(MAX_COMMAND_BYTES + 1)
                    .read_until(b'\n', &mut line)
                {
                    Ok(0) => break,
                    Ok(_) if line.len() as u64 > MAX_COMMAND_BYTES => {
                        let _ = sender.send(Err("driver command exceeds 4096 bytes".into()));
                        break;
                    }
                    Ok(_) => {
                        let parsed = serde_json::from_slice(&line).map_err(|e| e.to_string());
                        if sender.send(parsed).is_err() {
                            break;
                        }
                        if let Some(wake) = &wake {
                            wake();
                        }
                    }
                    Err(e) => {
                        let _ = sender.send(Err(e.to_string()));
                        break;
                    }
                }
            }
            drop(sender);
            if let Some(wake) = &wake {
                wake();
            }
        });
        Ok(Self {
            commands,
            directory: directory.to_owned(),
            pending_capture: None,
            pending_pixel: None,
            pending_window: None,
            last_id: None,
            started: Instant::now(),
            ready: false,
            last_sequence: 0,
        })
    }

    pub const fn has_pending_window_transition(&self) -> bool {
        self.pending_window.is_some()
    }

    fn begin_window_transition(
        &mut self,
        window: Option<&Window>,
        id: u64,
        minimized: bool,
    ) -> Result<(), Box<dyn Error>> {
        #[cfg(target_os = "macos")]
        {
            window.ok_or("no viewer window")?.set_minimized(minimized);
            self.pending_window = Some((id, minimized, Instant::now()));
            Ok(())
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (window, id, minimized);
            Err("native window automation is currently macOS-only".into())
        }
    }

    fn poll_window_transition(&mut self, window: Option<&Window>) -> Result<bool, Box<dyn Error>> {
        if let Some((id, wanted, started)) = self.pending_window {
            #[cfg(target_os = "macos")]
            {
                let actual = window
                    .ok_or("no viewer window")?
                    .is_minimized()
                    .unwrap_or(false);
                if actual == wanted {
                    self.emit(json!({"event":"window_state", "id":id, "minimized":actual}))?;
                    self.pending_window = None;
                } else if started.elapsed() > Duration::from_secs(3) {
                    return Err(
                        "native viewer did not complete the requested window transition".into(),
                    );
                } else {
                    return Ok(false);
                }
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = (id, wanted, started);
                return Err("native window automation is macOS-only".into());
            }
        }
        Ok(true)
    }

    fn start_pixel_watch(
        &mut self,
        sender: &mut impl MessageSender,
        size: (u16, u16),
        watch: PixelWatchCommand,
        requested: u64,
    ) -> Result<(), Box<dyn Error>> {
        let (width, height) = size;
        let PixelWatchCommand {
            id,
            x,
            y,
            r,
            g,
            b,
            tolerance,
            click,
        } = watch;
        if x >= width || y >= height {
            return Err("watched pixel is outside the received desktop".into());
        }
        let triggered = click.is_some();
        let started = Instant::now();
        if let Some(click) = click {
            trigger_click(sender, width, height, click)?;
        }
        self.pending_pixel = Some(PixelWatch {
            id,
            x,
            y,
            rgb: [r, g, b],
            tolerance,
            minimum_sequence: if triggered {
                self.last_sequence + 1
            } else {
                requested + 1
            },
            started,
            timing_kind: if triggered {
                "input_trigger"
            } else {
                "request_barrier"
            },
        });
        Ok(())
    }

    pub fn poll(
        &mut self,
        sender: &mut impl MessageSender,
        size: Option<(u16, u16)>,
        requested: u64,
        window: Option<&Window>,
    ) -> Result<bool, Box<dyn Error>> {
        if !self.poll_window_transition(window)? {
            return Ok(true);
        }
        // One pending capture is a barrier: subsequent commands cannot alter its frame.
        if self.pending_capture.is_some() || self.pending_pixel.is_some() {
            return Ok(true);
        }
        for _ in 0..32 {
            let command = match self.commands.try_recv() {
                Ok(command) => command.map_err(|e| format!("invalid driver command: {e}"))?,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return Ok(false),
            };
            let id = command.id();
            if self.last_id.is_some_and(|previous| id <= previous) {
                return Err("driver command ids must increase".into());
            }
            self.last_id = Some(id);
            if matches!(command, Command::Close { .. }) {
                self.emit(json!({"event":"closing", "id":id}))?;
                return Ok(false);
            }
            let (width, height) = size.ok_or("driver input requires the ready event")?;
            let event = match command {
                Command::Minimize { minimized, .. } => {
                    self.begin_window_transition(window, id, minimized)?;
                    return Ok(true);
                }
                Command::Move { x, y, .. } => Some(pointer_event(x, y, width, height)?),
                Command::Button {
                    button, pressed, ..
                } => Some(InputEvent::PointerButton {
                    button: match button {
                        Button::Left => PointerButton::Left,
                        Button::Middle => PointerButton::Middle,
                        Button::Right => PointerButton::Right,
                    },
                    pressed,
                }),
                Command::Key { usage, pressed, .. } => Some(InputEvent::Key { usage, pressed }),
                Command::Scroll {
                    horizontal,
                    vertical,
                    ..
                } => Some(InputEvent::Scroll {
                    horizontal,
                    vertical,
                }),
                Command::Release { .. } => Some(InputEvent::ReleaseAll),
                Command::Paste { text, .. } => {
                    let mut message = Vec::new();
                    write_clipboard_text(&text, &mut message)?;
                    send_input(sender, InputEvent::ReleaseAll)?;
                    sender.send(&message)?;
                    None
                }
                Command::Capture { .. } => {
                    // Frames already in flight can predate the preceding input.
                    self.pending_capture = Some((id, requested + 1));
                    return Ok(true);
                }
                Command::WatchPixel(watch) => {
                    self.start_pixel_watch(sender, (width, height), watch, requested)?;
                    return Ok(true);
                }
                Command::Close { .. } => unreachable!("handled above"),
            };
            if let Some(event) = event {
                send_input(sender, event)?;
            }
            self.emit(json!({"event":"input_sent", "id":id}))?;
        }
        Ok(true)
    }

    pub fn frame(
        &mut self,
        sequence: u64,
        header: &FrameHeader,
        pixels: &[u32],
        timing: FrameTiming,
    ) -> Result<(), Box<dyn Error>> {
        self.last_sequence = sequence;
        if !self.ready {
            self.ready = true;
            self.emit(json!({"event":"ready", "width":header.width, "height":header.height}))?;
        }
        self.emit(
            json!({"event":"frame", "sequence":sequence, "capture_us":header.capture_micros,
            "source_wait_us":header.source_wait_micros, "encode_us":header.encode_micros, "payload_bytes":header.payload_length,
            "decode_us": timing.decode.as_micros(), "submit_us": timing.submit.as_micros(),
            "request_age_us": timing.request_age.as_micros()}),
        )?;
        if let Some((id, minimum_sequence)) = self.pending_capture {
            if sequence >= minimum_sequence {
                let path = self.directory.join(format!("capture-{id}.ppm"));
                save_frame(&path, header.width, header.height, pixels)?;
                self.pending_capture = None;
                self.emit(json!({"event":"capture", "id":id, "sequence":sequence, "path":path}))?;
            }
        }
        if let Some(watch) = &self.pending_pixel {
            if sequence >= watch.minimum_sequence {
                if watch.x >= header.width || watch.y >= header.height {
                    return Err("watched pixel is outside the current frame".into());
                }
                let index = usize::from(watch.y) * usize::from(header.width) + usize::from(watch.x);
                let pixel = *pixels
                    .get(index)
                    .ok_or("watched pixel is outside the frame")?;
                let actual = [
                    ((pixel >> 16) & 0xff) as u8,
                    ((pixel >> 8) & 0xff) as u8,
                    (pixel & 0xff) as u8,
                ];
                if actual
                    .iter()
                    .zip(watch.rgb)
                    .all(|(channel, expected)| channel.abs_diff(expected) <= watch.tolerance)
                {
                    self.emit(json!({"event":"pixel_observed", "id":watch.id,
                        "sequence":sequence, "x":watch.x, "y":watch.y,
                        "actual":actual, "watch_elapsed_us":watch.started.elapsed().as_micros(),
                        "timing_kind":watch.timing_kind}))?;
                    self.pending_pixel = None;
                } else if watch.started.elapsed().as_secs() >= 5 {
                    return Err(
                        "watched pixel did not reach the target color within five seconds".into(),
                    );
                }
            }
        }
        Ok(())
    }

    fn emit(&self, mut value: serde_json::Value) -> io::Result<()> {
        value["elapsed_us"] = json!(self.started.elapsed().as_micros());
        let mut stdout = io::stdout().lock();
        writeln!(stdout, "ASCRY_DRIVER {value}")?;
        stdout.flush()
    }
}

struct PixelWatch {
    id: u64,
    x: u16,
    y: u16,
    rgb: [u8; 3],
    tolerance: u8,
    minimum_sequence: u64,
    started: Instant,
    timing_kind: &'static str,
}

fn trigger_click(
    sender: &mut impl MessageSender,
    width: u16,
    height: u16,
    click: Click,
) -> Result<(), Box<dyn Error>> {
    let pointer = pointer_event(click.x, click.y, width, height)?;
    send_input(sender, pointer)?;
    for pressed in [true, false] {
        send_input(
            sender,
            InputEvent::PointerButton {
                button: PointerButton::Left,
                pressed,
            },
        )?;
    }
    Ok(())
}

fn pointer_event(x: u16, y: u16, width: u16, height: u16) -> Result<InputEvent, Box<dyn Error>> {
    if x >= width || y >= height {
        return Err("driver pointer is outside the received desktop".into());
    }
    Ok(InputEvent::PointerMove {
        x: normalize_pointer(f32::from(x), usize::from(width), width),
        y: normalize_pointer(f32::from(y), usize::from(height), height),
    })
}

fn save_frame(path: &Path, width: u16, height: u16, pixels: &[u32]) -> io::Result<()> {
    if pixels.len() != usize::from(width) * usize::from(height) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "snapshot dimensions do not match pixels",
        ));
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = io::BufWriter::new(options.open(path)?);
    write!(file, "P6\n{width} {height}\n255\n")?;
    for pixel in pixels {
        file.write_all(&pixel.to_be_bytes()[1..])?;
    }
    file.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn driver_rejects_malformed_commands_before_input() {
        for command in [
            r#"{"action":"move","id":1,"x":0,"y":0,"typo":1}"#,
            r#"{"action":"button","id":1,"button":"unknown","pressed":true}"#,
            r#"{"action":"move","id":1,"x":-1,"y":0}"#,
        ] {
            assert!(serde_json::from_str::<Command>(command).is_err());
        }
    }

    #[test]
    fn pixel_watch_accepts_atomic_click_and_rejects_unknown_trigger_fields() {
        let plain =
            r#"{"action":"watch_pixel","id":1,"x":2,"y":3,"r":255,"g":0,"b":0,"tolerance":10}"#;
        let Command::WatchPixel(watch) = serde_json::from_str(plain).unwrap() else {
            panic!("expected pixel watch")
        };
        assert!(watch.click.is_none());
        let triggered = plain.replace(
            "\"tolerance\":10",
            "\"tolerance\":10,\"click\":{\"x\":2,\"y\":3}",
        );
        let Command::WatchPixel(watch) = serde_json::from_str(&triggered).unwrap() else {
            panic!("expected pixel watch")
        };
        assert_eq!(watch.click.unwrap().x, 2);
        assert!(
            serde_json::from_str::<Command>(
                &triggered.replace("\"x\":2,\"y\":3}", "\"x\":2,\"y\":3,\"typo\":1}")
            )
            .is_err()
        );
    }

    #[test]
    fn driver_uses_viewer_pointer_mapping_and_rejects_outside_coordinates() {
        assert_eq!(
            pointer_event(0, 0, 1024, 768).unwrap(),
            InputEvent::PointerMove { x: 0, y: 0 }
        );
        assert_eq!(
            pointer_event(1023, 767, 1024, 768).unwrap(),
            InputEvent::PointerMove {
                x: u16::MAX,
                y: u16::MAX
            }
        );
        assert!(pointer_event(1024, 0, 1024, 768).is_err());
        assert!(pointer_event(0, 0, 0, 0).is_err());
    }
}
