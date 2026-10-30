use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use eframe::egui::{self, Align, Color32, Layout, RichText};

const PAIR_ADDRESS: &str = "0.0.0.0:4950";
const HOST_ADDRESS: &str = "0.0.0.0:4949";

pub fn run() -> Result<(), Box<dyn Error>> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([620.0, 520.0])
            .with_min_inner_size([480.0, 420.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Ascry",
        options,
        Box::new(|context| {
            configure_style(&context.egui_ctx);
            let app = AscryApp::new();
            #[cfg(target_os = "macos")]
            app.start_configured_host();
            Ok(Box::new(app))
        }),
    )?;
    Ok(())
}

fn configure_style(context: &egui::Context) {
    let mut style = (*context.style()).clone();
    style.spacing.button_padding = egui::vec2(18.0, 10.0);
    style.spacing.item_spacing = egui::vec2(10.0, 12.0);
    style.visuals.widgets.active.corner_radius = 8.0.into();
    style.visuals.widgets.hovered.corner_radius = 8.0.into();
    style.visuals.widgets.inactive.corner_radius = 8.0.into();
    context.set_style(style);
}

#[derive(Clone)]
struct RememberedComputer {
    name: String,
    profile: PathBuf,
}

enum Screen {
    Home,
    ChooseRole,
    Discovering,
    Nearby(Vec<crate::nearby::NearbyComputer>),
    DiscoveryProblem(String),
    PairByAddress {
        address: String,
        error: Option<String>,
    },
    ClientVerification {
        computer: String,
        phrase: String,
    },
    HostReadiness {
        capture_requested: bool,
        input_requested: bool,
    },
    HostWaiting,
    HostApproval(crate::pairing::ApprovalRequest),
    Paired(String),
    Problem {
        title: String,
        detail: String,
    },
}

enum Event {
    Discovered {
        generation: u64,
        result: Result<Vec<crate::nearby::NearbyComputer>, String>,
    },
    ClientVerification {
        computer: String,
        phrase: String,
    },
    ClientFinished {
        computer: String,
        result: Result<(), String>,
    },
    HostApproval {
        request: crate::pairing::ApprovalRequest,
        decision: Sender<bool>,
    },
    HostFinished(Result<(), String>),
}

struct AscryApp {
    root: PathBuf,
    screen: Screen,
    computers: Vec<RememberedComputer>,
    events_tx: Sender<Event>,
    events_rx: Receiver<Event>,
    host_decision: Option<Sender<bool>>,
    discovery_stop: Option<Arc<AtomicBool>>,
    discovery_generation: u64,
}

impl AscryApp {
    fn new() -> Self {
        let root = application_data_dir();
        let screen = if root.join("host-setup-pending").exists() {
            Screen::HostReadiness {
                capture_requested: false,
                input_requested: false,
            }
        } else {
            Screen::Home
        };
        let _ = migrate_legacy_profile(&root);
        let (events_tx, events_rx) = mpsc::channel();
        let computers = remembered_computers(&root);
        Self {
            root,
            screen,
            computers,
            events_tx,
            events_rx,
            host_decision: None,
            discovery_stop: None,
            discovery_generation: 0,
        }
    }

    #[cfg(target_os = "macos")]
    fn start_configured_host(&self) {
        let installed_host =
            home_dir().join("Applications/Ascry Host.app/Contents/MacOS/ascry-host");
        let config = self.root.join("host.conf");
        if (!is_macos_host_agent() && installed_host.exists())
            || !config.exists()
            || !ascry_capture::permission_granted()
            || !ascry_input::establish_permission_context()
        {
            return;
        }
        std::thread::spawn(move || {
            if let Err(error) = crate::serve_config(&config) {
                eprintln!("configured host stopped: {error}");
            }
        });
    }

    fn receive_events(&mut self, context: &egui::Context) {
        while let Ok(event) = self.events_rx.try_recv() {
            match event {
                Event::Discovered { generation, result }
                    if generation == self.discovery_generation
                        && matches!(self.screen, Screen::Discovering | Screen::Nearby(_)) =>
                {
                    self.screen = match result {
                        Ok(computers) => Screen::Nearby(computers),
                        Err(detail) => Screen::DiscoveryProblem(detail),
                    };
                }
                Event::Discovered { .. } => {}
                Event::ClientVerification { computer, phrase } => {
                    self.screen = Screen::ClientVerification { computer, phrase };
                }
                Event::ClientFinished { computer, result } => match result {
                    Ok(()) => {
                        self.computers = remembered_computers(&self.root);
                        self.screen = Screen::Paired(computer);
                    }
                    Err(detail) => {
                        self.screen = Screen::Problem {
                            title: "Couldn’t add this computer".into(),
                            detail,
                        };
                    }
                },
                Event::HostApproval { request, decision } => {
                    self.host_decision = Some(decision);
                    self.screen = Screen::HostApproval(request);
                }
                Event::HostFinished(Ok(())) => {
                    self.screen = Screen::Paired("This computer is ready".into());
                }
                Event::HostFinished(Err(detail)) => {
                    self.screen = Screen::Problem {
                        title: "Couldn’t allow access".into(),
                        detail,
                    };
                }
            }
            context.request_repaint();
        }
    }

    fn start_discovery(&mut self, context: &egui::Context) {
        self.stop_discovery();
        self.screen = Screen::Discovering;
        let sender = self.events_tx.clone();
        let context = context.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let generation = self.discovery_generation;
        self.discovery_stop = Some(Arc::clone(&stop));
        std::thread::spawn(move || {
            while !stop.load(Ordering::Acquire) {
                let result = crate::nearby::discover_all(Duration::from_secs(2))
                    .map_err(|error| error.to_string());
                let failed = result.is_err();
                if stop.load(Ordering::Acquire)
                    || sender
                        .send(Event::Discovered { generation, result })
                        .is_err()
                {
                    break;
                }
                context.request_repaint();
                if failed {
                    break;
                }
            }
        });
    }

    fn stop_discovery(&mut self) {
        self.discovery_generation = self.discovery_generation.wrapping_add(1);
        if let Some(stop) = self.discovery_stop.take() {
            stop.store(true, Ordering::Release);
        }
    }

    fn enter_address(&mut self) {
        self.stop_discovery();
        self.screen = Screen::PairByAddress {
            address: String::new(),
            error: None,
        };
    }

    fn start_client_pairing(&mut self, context: &egui::Context, name: &str, address: &str) {
        self.stop_discovery();
        let profile = unique_profile_path(&self.root, name);
        let device_name = local_device_name();
        let sender = self.events_tx.clone();
        let context = context.clone();
        let name = name.to_owned();
        let address = address.to_owned();
        self.screen = Screen::ClientVerification {
            computer: name.clone(),
            phrase: "Creating a secure connection…".into(),
        };
        std::thread::spawn(move || {
            let phrase_sender = sender.clone();
            let phrase_name = name.clone();
            let result = crate::pairing::client_nearby_with_verification(
                &profile,
                &device_name,
                &address,
                move |phrase| {
                    let _ = phrase_sender.send(Event::ClientVerification {
                        computer: phrase_name,
                        phrase,
                    });
                    context.request_repaint();
                },
            )
            .map_err(|error| error.to_string());
            let _ = sender.send(Event::ClientFinished {
                computer: name,
                result,
            });
        });
    }

    fn start_host_pairing(&mut self, context: &egui::Context) {
        self.stop_discovery();
        self.screen = Screen::HostWaiting;
        let root = self.root.clone();
        let sender = self.events_tx.clone();
        let context = context.clone();
        std::thread::spawn(move || {
            let config = root.join("host.conf");
            let result = (|| -> Result<(), Box<dyn Error>> {
                if !config.exists() {
                    crate::host_config::create_unpaired(&config)?;
                }
                crate::service::prepare_host(&config)?;
                crate::pairing::host_with_approval(
                    &config,
                    PAIR_ADDRESS,
                    HOST_ADDRESS,
                    &local_device_name(),
                    |request| {
                        let (decision_tx, decision_rx) = mpsc::channel();
                        if sender
                            .send(Event::HostApproval {
                                request,
                                decision: decision_tx,
                            })
                            .is_err()
                        {
                            return false;
                        }
                        context.request_repaint();
                        decision_rx.recv().unwrap_or(false)
                    },
                )
            })()
            .map_err(|error| error.to_string());
            let _ = sender.send(Event::HostFinished(result));
            context.request_repaint();
        });
    }

    fn begin_host_setup(&mut self, context: &egui::Context) {
        let _ = std::fs::write(self.root.join("host-setup-pending"), b"");
        #[cfg(target_os = "macos")]
        if !is_macos_host_agent() {
            if let Err(error) = crate::service::launch_macos_host_setup() {
                self.screen = Screen::Problem {
                    title: "Couldn’t prepare this Mac".into(),
                    detail: error.to_string(),
                };
                return;
            }
            std::process::exit(0);
        }
        self.screen = Screen::HostReadiness {
            capture_requested: false,
            input_requested: false,
        };
        self.advance_host_readiness(context);
    }

    fn advance_host_readiness(&mut self, context: &egui::Context) {
        let Screen::HostReadiness {
            capture_requested,
            input_requested,
        } = self.screen
        else {
            return;
        };
        let capture_ready = ascry_capture::permission_granted();
        let input_ready = ascry_input::permission_granted();
        if capture_ready && input_ready {
            let _ = std::fs::remove_file(self.root.join("host-setup-pending"));
            self.start_host_pairing(context);
            return;
        }
        let mut capture_requested = capture_requested;
        let mut input_requested = input_requested;
        if !capture_ready && !capture_requested {
            capture_requested = true;
            let _ = ascry_capture::request_permission();
        } else if capture_ready && !input_ready && !input_requested {
            input_requested = true;
            let _ = ascry_input::request_permission();
        }
        self.screen = Screen::HostReadiness {
            capture_requested,
            input_requested,
        };
    }

    fn decide_host_pairing(&mut self, allow: bool) {
        if let Some(decision) = self.host_decision.take() {
            let _ = decision.send(allow);
            if allow {
                self.screen = Screen::HostWaiting;
            } else {
                self.screen = Screen::Home;
            }
        }
    }
}

#[cfg(target_os = "macos")]
fn is_macos_host_agent() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|path| path.file_name().map(std::borrow::ToOwned::to_owned))
        .and_then(|name| name.to_str().map(str::to_owned))
        .as_deref()
        == Some("ascry-host")
}

impl eframe::App for AscryApp {
    fn update(&mut self, context: &egui::Context, _frame: &mut eframe::Frame) {
        self.receive_events(context);
        if matches!(self.screen, Screen::HostReadiness { .. }) {
            self.advance_host_readiness(context);
        }
        egui::CentralPanel::default().show(context, |ui| {
            ui.add_space(28.0);
            ui.horizontal(|ui| {
                ui.add_space(28.0);
                ui.vertical(|ui| {
                    ui.set_max_width(540.0);
                    ui.heading(RichText::new("Ascry").size(28.0));
                    ui.add_space(24.0);
                    self.show_screen(ui, context);
                });
            });
        });
    }
}

impl Drop for AscryApp {
    fn drop(&mut self) {
        self.stop_discovery();
        if let Some(decision) = self.host_decision.take() {
            let _ = decision.send(false);
        }
    }
}

impl AscryApp {
    #[allow(
        clippy::too_many_lines,
        reason = "screen states remain together while the first integrated flow is evaluated"
    )]
    fn show_screen(&mut self, ui: &mut egui::Ui, context: &egui::Context) {
        match &mut self.screen {
            Screen::Home => {
                ui.heading("Your computers");
                ui.label("Access the computers you own, wherever you are.");
                ui.add_space(18.0);
                for computer in &self.computers {
                    ui.group(|ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&computer.name).strong());
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.button("Connect").clicked() {
                                    match launch_connection(&computer.profile) {
                                        Ok(()) => {}
                                        Err(error) => {
                                            self.screen = Screen::Problem {
                                                title: "Couldn’t open this computer".into(),
                                                detail: error.to_string(),
                                            };
                                        }
                                    }
                                }
                            });
                        });
                    });
                }
                if self.computers.is_empty() {
                    ui.label(RichText::new("No computers added yet").color(Color32::GRAY));
                }
                ui.add_space(20.0);
                if ui.button("＋  Add a computer").clicked() {
                    self.screen = Screen::ChooseRole;
                }
            }
            Screen::ChooseRole => {
                ui.heading("Add a computer");
                ui.label("What would you like to do?");
                ui.add_space(20.0);
                if wide_button(ui, "Access another computer").clicked() {
                    self.start_discovery(context);
                }
                if wide_button(ui, "Allow access to this computer").clicked() {
                    self.begin_host_setup(context);
                }
                back_button(ui, &mut self.screen);
            }
            Screen::Discovering => {
                ui.heading("Looking for your computer…");
                ui.spinner();
                ui.label("Ascry is checking your nearby network.");
            }
            Screen::DiscoveryProblem(detail) => {
                ui.heading("Nearby search didn’t work");
                ui.label(detail.as_str());
                ui.label("You can enter the other computer’s address or try searching again.");
                if ui.button("Try again").clicked() {
                    self.start_discovery(context);
                }
            }
            Screen::Nearby(computers) => {
                ui.heading("Choose your computer");
                if computers.is_empty() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Still looking…");
                    });
                    ui.label("On the other computer, open Ascry and choose Add a computer, then Allow access to this computer.");
                } else {
                    ui.label("Ascry will keep looking for computers ready to allow access.");
                }
                ui.add_space(16.0);
                let mut selected = None;
                for (index, computer) in computers.iter().enumerate() {
                    if wide_button(ui, &computer.name).clicked() {
                        selected = Some(index);
                    }
                }
                if let Some(index) = selected {
                    let computer = computers.remove(index);
                    self.start_client_pairing(
                        context,
                        &computer.name,
                        &computer.pairing_address.to_string(),
                    );
                }
            }
            Screen::PairByAddress { address, error } => {
                ui.heading("Add a computer by address");
                ui.label("On that computer, open Ascry and choose Add a computer, then Allow access to this computer.");
                ui.add_space(12.0);
                ui.label("Computer name or IP address");
                let input = ui.add(
                    egui::TextEdit::singleline(address)
                        .hint_text("desktop.local or 192.168.1.10")
                        .desired_width(f32::INFINITY),
                );
                if let Some(error) = error.as_ref() {
                    ui.colored_label(Color32::RED, error);
                }
                let connect = ui.button("Pair").clicked()
                    || (input.lost_focus()
                        && ui.input(|input| input.key_pressed(egui::Key::Enter)));
                if connect {
                    match pairing_endpoint(address) {
                        Ok(endpoint) => {
                            let name = address.trim().to_owned();
                            self.start_client_pairing(context, &name, &endpoint);
                        }
                        Err(detail) => *error = Some(detail),
                    }
                } else if ui.link("Back to nearby computers").clicked() {
                    self.start_discovery(context);
                }
            }
            Screen::ClientVerification { computer, phrase } => {
                ui.heading(format!("Connecting to {computer}"));
                ui.label("Check that these words appear on both computers:");
                phrase_card(ui, phrase);
                ui.label("Waiting for the other computer to allow access…");
                ui.spinner();
            }
            Screen::HostReadiness { .. } => {
                let capture_ready = ascry_capture::permission_granted();
                let input_ready = ascry_input::permission_granted();
                ui.heading("Finish preparing this computer");
                ui.label("Before you leave this computer, Ascry needs permission to show and control its desktop.");
                ui.add_space(16.0);
                readiness_row(ui, "Screen Recording", capture_ready);
                readiness_row(ui, "Remote Control", input_ready);
                ui.add_space(16.0);
                if ui.button("Check again").clicked() {
                    self.screen = Screen::HostReadiness {
                        capture_requested: capture_ready,
                        input_requested: input_ready,
                    };
                }
                #[cfg(target_os = "macos")]
                if !capture_ready || !input_ready {
                    ui.label(
                        "After turning the requested permission on, restart Ascry to continue.",
                    );
                    if ui.button("Restart Ascry to continue").clicked()
                        && let Err(error) = crate::macos_login::restart_application()
                    {
                        self.screen = Screen::Problem {
                            title: "Couldn’t restart Ascry".into(),
                            detail: error.to_string(),
                        };
                    }
                }
                ui.label("Ascry will continue automatically when both are allowed.");
            }
            Screen::HostWaiting => {
                ui.heading("This computer is ready");
                ui.label("On your other computer, choose this computer from the nearby list.");
                ui.add_space(16.0);
                ui.spinner();
                ui.label("Waiting for a pairing request…");
            }
            Screen::HostApproval(request) => {
                let name = request.device_name.clone();
                let phrase = request.verification_phrase.clone();
                ui.heading(format!("Allow {name}?"));
                ui.label("Check that these words appear on both computers:");
                phrase_card(ui, &phrase);
                ui.label("Only allow access if the words match exactly.");
                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    if ui.button("Allow").clicked() {
                        self.decide_host_pairing(true);
                    }
                    if ui.button("Don’t allow").clicked() {
                        self.decide_host_pairing(false);
                    }
                });
            }
            Screen::Paired(computer) => {
                ui.heading("Computer added");
                ui.label(format!("{computer} is now remembered by Ascry."));
                ui.add_space(16.0);
                if ui.button("Done").clicked() {
                    self.screen = Screen::Home;
                }
            }
            Screen::Problem { title, detail } => {
                ui.heading(title.as_str());
                ui.label(detail.as_str());
                ui.add_space(16.0);
                if ui.button("Back").clicked() {
                    self.screen = Screen::Home;
                }
            }
        }
        if matches!(
            self.screen,
            Screen::Discovering | Screen::Nearby(_) | Screen::DiscoveryProblem(_)
        ) {
            ui.add_space(18.0);
            if ui
                .link("Can’t see your computer? Enter its address")
                .clicked()
            {
                self.enter_address();
            }
            ui.add_space(10.0);
            if ui.link("Back").clicked() {
                self.stop_discovery();
                self.screen = Screen::Home;
            }
        }
    }
}

fn wide_button(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.add_sized(
        [ui.available_width().min(500.0), 48.0],
        egui::Button::new(text),
    )
}

fn phrase_card(ui: &mut egui::Ui, phrase: &str) {
    ui.add_space(12.0);
    egui::Frame::group(ui.style())
        .inner_margin(18.0)
        .show(ui, |ui| {
            ui.label(RichText::new(phrase).size(22.0).strong());
        });
    ui.add_space(12.0);
}

fn readiness_row(ui: &mut egui::Ui, label: &str, ready: bool) {
    ui.horizontal(|ui| {
        ui.label(if ready { "✓" } else { "○" });
        ui.label(label);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(if ready { "Allowed" } else { "Needs permission" });
        });
    });
}

fn back_button(ui: &mut egui::Ui, screen: &mut Screen) {
    ui.add_space(12.0);
    if ui.link("Back").clicked() {
        *screen = Screen::Home;
    }
}

fn application_data_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    return home_dir().join("Library/Application Support/Ascry");
    #[cfg(target_os = "windows")]
    return std::env::var_os("APPDATA")
        .map_or_else(home_dir, PathBuf::from)
        .join("Ascry");
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    return std::env::var_os("XDG_CONFIG_HOME")
        .map_or_else(|| home_dir().join(".config"), PathBuf::from)
        .join("ascry");
}

fn home_dir() -> PathBuf {
    std::env::var_os(if cfg!(target_os = "windows") {
        "USERPROFILE"
    } else {
        "HOME"
    })
    .map_or_else(|| PathBuf::from("."), PathBuf::from)
}

fn local_device_name() -> String {
    crate::local_device_name()
        .unwrap_or_else(|| "my-device".into())
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '-' || character == '_' {
                character
            } else {
                '-'
            }
        })
        .take(63)
        .collect()
}

fn pairing_endpoint(input: &str) -> Result<String, String> {
    let input = input.trim();
    if input.is_empty() {
        return Err("Enter the other computer’s name or IP address.".into());
    }
    if let Ok(address) = input.parse::<std::net::IpAddr>() {
        return Ok(std::net::SocketAddr::new(address, 4950).to_string());
    }
    if let Ok(address) = input.parse::<std::net::SocketAddr>() {
        return if address.port() == 0 {
            Err("The pairing port must be between 1 and 65535.".into())
        } else {
            Ok(address.to_string())
        };
    }
    let (host, port) = match input.split_once(':') {
        Some((host, port)) => {
            let port = port
                .parse::<u16>()
                .ok()
                .filter(|port| *port > 0)
                .ok_or("Use a computer name or IP address, optionally followed by :port.")?;
            (host, port)
        }
        None => (input, 4950),
    };
    if host.is_empty()
        || !host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
    {
        return Err("Use a computer name or IP address, without a URL or spaces.".into());
    }
    Ok(format!("{host}:{port}"))
}

fn remembered_computers(root: &Path) -> Vec<RememberedComputer> {
    let profiles = root.join("computers");
    let Ok(entries) = std::fs::read_dir(profiles) else {
        return Vec::new();
    };
    let mut computers: Vec<_> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            let (name, profile) = if path.is_dir() {
                (
                    path.file_name()?.to_str()?.to_owned(),
                    path.join("client.conf"),
                )
            } else if path
                .extension()
                .is_some_and(|extension| extension == "conf")
            {
                (path.file_stem()?.to_str()?.to_owned(), path)
            } else {
                return None;
            };
            profile
                .exists()
                .then_some(RememberedComputer { name, profile })
        })
        .collect();
    computers.sort_by(|left, right| left.name.cmp(&right.name));
    computers
}

fn unique_profile_path(root: &Path, name: &str) -> PathBuf {
    let mut safe_name: String = name
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '-' || character == '_' {
                character
            } else {
                '-'
            }
        })
        .collect();
    if safe_name.is_empty() {
        "computer".clone_into(&mut safe_name);
    }
    let directory = root.join("computers");
    let base = directory.join(&safe_name);
    if !base.exists() {
        return base.join("client.conf");
    }
    (2..10_000)
        .map(|suffix| directory.join(format!("{safe_name}-{suffix}")))
        .find(|path| !path.exists())
        .unwrap_or_else(|| directory.join(format!("{safe_name}-{}", std::process::id())))
        .join("client.conf")
}

fn migrate_legacy_profile(root: &Path) -> Result<(), Box<dyn Error>> {
    let profiles = root.join("computers");
    let Ok(entries) = std::fs::read_dir(&profiles) else {
        return Ok(());
    };
    let legacy: Vec<_> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "conf")
        })
        .collect();
    let shared_identity = profiles.join("client.key");
    if legacy.len() != 1 || !shared_identity.exists() {
        return Ok(());
    }
    let source = &legacy[0];
    let name = source.file_stem().ok_or("legacy profile has no name")?;
    let destination = profiles.join(name);
    if destination.exists() {
        return Ok(());
    }
    std::fs::create_dir(&destination)?;
    let identity_destination = destination.join("client.key");
    std::fs::rename(&shared_identity, &identity_destination)?;
    if let Err(error) = std::fs::rename(source, destination.join("client.conf")) {
        let _ = std::fs::rename(identity_destination, shared_identity);
        return Err(error.into());
    }
    Ok(())
}

fn launch_connection(profile: &Path) -> Result<(), Box<dyn Error>> {
    #[cfg(target_os = "macos")]
    if std::env::current_exe()?
        .ancestors()
        .nth(3)
        .is_some_and(|path| path.extension().is_some_and(|ext| ext == "app"))
    {
        return crate::stream::launch_viewer(profile);
    }
    std::process::Command::new(std::env::current_exe()?)
        .arg("connect")
        .arg(profile)
        .spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{
        migrate_legacy_profile, pairing_endpoint, remembered_computers, unique_profile_path,
    };

    fn test_app() -> super::AscryApp {
        let (events_tx, events_rx) = std::sync::mpsc::channel();
        super::AscryApp {
            root: std::path::PathBuf::new(),
            screen: super::Screen::Discovering,
            computers: Vec::new(),
            events_tx,
            events_rx,
            host_decision: None,
            discovery_stop: None,
            discovery_generation: 1,
        }
    }

    #[test]
    fn discovery_failure_keeps_address_entry_available_and_ignores_cancelled_results() {
        use super::{Event, Screen};
        let mut app = test_app();
        let context = eframe::egui::Context::default();
        app.events_tx
            .send(Event::Discovered {
                generation: 1,
                result: Err("both transports unavailable".into()),
            })
            .unwrap();
        app.receive_events(&context);
        assert!(matches!(app.screen, Screen::DiscoveryProblem(_)));
        app.enter_address();
        app.events_tx
            .send(Event::Discovered {
                generation: 1,
                result: Err("late error".into()),
            })
            .unwrap();
        app.receive_events(&context);
        assert!(matches!(app.screen, Screen::PairByAddress { .. }));
        // A result from the cancelled worker must not replace a new search.
        app.screen = Screen::Discovering;
        app.events_tx
            .send(Event::Discovered {
                generation: 1,
                result: Ok(Vec::new()),
            })
            .unwrap();
        app.receive_events(&context);
        assert!(matches!(app.screen, Screen::Discovering));
        app.events_tx
            .send(Event::Discovered {
                generation: app.discovery_generation,
                result: Ok(Vec::new()),
            })
            .unwrap();
        app.receive_events(&context);
        assert!(matches!(app.screen, Screen::Nearby(_)));
    }

    #[test]
    fn pairing_addresses_support_dns_and_ipv6_without_accepting_urls() {
        assert_eq!(
            pairing_endpoint(" desktop.example.lan ").unwrap(),
            "desktop.example.lan:4950"
        );
        assert_eq!(pairing_endpoint("192.168.1.2").unwrap(), "192.168.1.2:4950");
        assert_eq!(pairing_endpoint("::1").unwrap(), "[::1]:4950");
        assert_eq!(pairing_endpoint("[::1]:5555").unwrap(), "[::1]:5555");
        for invalid in ["", "https://mini.lan", "mini lan", "mini:0", "mini:65536"] {
            assert!(pairing_endpoint(invalid).is_err());
        }
    }

    #[test]
    fn each_computer_gets_an_independent_identity_directory() {
        let root = std::env::temp_dir().join(format!("ascry-gui-profiles-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        assert_eq!(
            unique_profile_path(&root, "Resident host"),
            root.join("computers/Resident-host/client.conf")
        );
        fs::create_dir_all(root.join("computers/Resident-host")).unwrap();
        assert_eq!(
            unique_profile_path(&root, "Resident host"),
            root.join("computers/Resident-host-2/client.conf")
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn migrates_the_single_legacy_profile_without_changing_relative_identity() {
        let root = std::env::temp_dir().join(format!("ascry-gui-migration-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let profiles = root.join("computers");
        fs::create_dir_all(&profiles).unwrap();
        fs::write(profiles.join("client.key"), b"private identity").unwrap();
        fs::write(profiles.join("linux.conf"), b"identity = client.key\n").unwrap();
        migrate_legacy_profile(&root).unwrap();
        assert_eq!(
            fs::read(profiles.join("linux/client.key")).unwrap(),
            b"private identity"
        );
        let computers = remembered_computers(&root);
        assert_eq!(computers.len(), 1);
        assert_eq!(computers[0].name, "linux");
        assert_eq!(computers[0].profile, profiles.join("linux/client.conf"));
        fs::remove_dir_all(root).unwrap();
    }
}
