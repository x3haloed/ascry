use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write as _};
use std::path::Path;
use std::time::Instant;

mod client_config;
mod diagnostics;
mod gui;
mod hardware;
mod host_config;
mod identity;
#[cfg(target_os = "linux")]
mod linux_console;
#[cfg(target_os = "macos")]
mod macos_capture_policy;
#[cfg(target_os = "macos")]
mod macos_decode;
#[cfg(target_os = "macos")]
mod macos_display_power;
#[cfg(target_os = "macos")]
mod macos_h264;
#[cfg(target_os = "macos")]
mod macos_login;
mod nearby;
mod network;
mod pairing;
mod service;
mod stream;
#[cfg(any(target_os = "windows", test))]
mod windows_console;
#[cfg(target_os = "windows")]
mod windows_h264;

#[allow(
    clippy::too_many_lines,
    clippy::needless_return,
    reason = "the temporary CLI dispatcher will move to the alpha UI boundary"
)]
fn main() {
    let mut arguments = std::env::args_os();
    let executable = arguments.next();
    #[cfg(not(target_os = "macos"))]
    let _ = executable;
    #[cfg(target_os = "macos")]
    if arguments.len() == 0
        && executable
            .as_deref()
            .and_then(|path| Path::new(path).file_name())
            .and_then(|name| name.to_str())
            == Some("ascry-host")
    {
        if let Err(error) = run_macos_host_agent() {
            eprintln!("host agent stopped: {error}");
            std::process::exit(1);
        }
        return;
    }
    match arguments.next().as_deref() {
        None => {
            if let Err(error) = gui::run() {
                eprintln!("application failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("gui") => {
            if let Err(error) = gui::run() {
                eprintln!("application failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("platform-probe") => {
            let platform = ascry_core::Platform::current().expect("desktop platform is supported");
            let capabilities = ascry_core::DesktopCapabilities::implemented(platform);
            println!("Ascry platform probe");
            println!("platform: {}", capabilities.platform);
            println!("host: {}", capabilities.can_host);
            println!("client: {}", capabilities.can_connect);
            return;
        }
        #[cfg(target_os = "macos")]
        Some(command) if command == std::ffi::OsStr::new("register-login-item") => {
            if let Err(error) = macos_login::register() {
                eprintln!("login item registration failed: {error}");
                std::process::exit(1);
            }
            println!("host_agent_enabled: true");
            return;
        }
        #[cfg(target_os = "macos")]
        Some(command) if command == std::ffi::OsStr::new("host-agent-status") => {
            match macos_login::status() {
                Ok(status) => println!("host_agent_status: {status}"),
                Err(error) => {
                    eprintln!("host agent status failed: {error}");
                    std::process::exit(1);
                }
            }
            return;
        }
        #[cfg(target_os = "macos")]
        Some(command) if command == std::ffi::OsStr::new("unregister-host-agent") => {
            if let Err(error) = macos_login::unregister() {
                eprintln!("host agent unregistration failed: {error}");
                std::process::exit(1);
            }
            println!("host_agent_unregistered: true");
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("capture") => {
            let output = arguments.next().unwrap_or_else(|| "ascry-frame.ppm".into());
            if let Err(error) = capture(Path::new(&output)) {
                eprintln!("capture failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("benchmark-capture") => {
            let frame_count = arguments
                .next()
                .and_then(|value| value.to_str()?.parse().ok())
                .unwrap_or(120);
            if let Err(error) = benchmark_capture(frame_count) {
                eprintln!("capture benchmark failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("benchmark-d3d11-capture") => {
            let frame_count = parse_benchmark_argument(&mut arguments, 120);
            if let Err(error) = benchmark_d3d11_capture(frame_count) {
                eprintln!("D3D11 capture benchmark failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("benchmark-capture-conversion") => {
            let frame_count = parse_benchmark_argument(&mut arguments, 120);
            if let Err(error) = hardware::benchmark_capture_conversion(frame_count) {
                eprintln!("hardware capture conversion benchmark failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("benchmark-media") => {
            let width = parse_benchmark_argument(&mut arguments, 1920);
            let height = parse_benchmark_argument(&mut arguments, 1080);
            let frame_count = parse_benchmark_argument(&mut arguments, 120);
            if let Err(error) = benchmark_media(width, height, frame_count) {
                eprintln!("media benchmark failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("benchmark-h264") => {
            let width = parse_benchmark_argument(&mut arguments, 1920);
            let height = parse_benchmark_argument(&mut arguments, 1080);
            let frame_count = parse_benchmark_argument(&mut arguments, 120);
            let bitrate = arguments
                .next()
                .and_then(|value| value.to_str()?.parse().ok())
                .unwrap_or(20_000_000);
            if let Err(error) = benchmark_h264(width, height, frame_count, bitrate) {
                eprintln!("H.264 benchmark failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("probe-hardware-codecs") => {
            if let Err(error) = hardware::probe_video_encoders() {
                eprintln!("hardware codec probe failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("benchmark-hardware-h264") => {
            let width = parse_benchmark_argument(&mut arguments, 1920);
            let height = parse_benchmark_argument(&mut arguments, 1080);
            let frame_count = parse_benchmark_argument(&mut arguments, 120);
            let bitrate = arguments
                .next()
                .and_then(|value| value.to_str()?.parse().ok())
                .unwrap_or(20_000_000);
            if let Err(error) = hardware::benchmark_h264(width, height, frame_count, bitrate) {
                eprintln!("hardware H.264 benchmark failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("serve") => {
            let Some(identity_path) = arguments.next() else {
                exit_with_usage("serve requires IDENTITY_PATH and AUTHORIZED_CLIENT_KEY");
            };
            let Some(authorized_client) =
                arguments.next().and_then(|value| value.into_string().ok())
            else {
                exit_with_usage("serve requires an authorized client public key");
            };
            let bind_address = arguments
                .next()
                .and_then(|value| value.into_string().ok())
                .unwrap_or_else(|| "127.0.0.1:4949".into());
            let target_fps = arguments
                .next()
                .and_then(|value| value.to_str()?.parse().ok())
                .unwrap_or(30);
            let result = identity::load(Path::new(&identity_path)).and_then(|identity| {
                let authorized_client = identity::parse_public(&authorized_client)?;
                let authorized_clients = [stream::AuthorizedPeer {
                    name: "command-line-client",
                    key: &authorized_client,
                }];
                stream::serve(
                    &bind_address,
                    target_fps,
                    &identity,
                    stream::Authorization::Fixed(&authorized_clients),
                    None,
                    None,
                    ascry_protocol::MediaMode::AdaptiveQoi,
                )
            });
            if let Err(error) = result {
                eprintln!("host failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("host-init") => {
            let Some(config_path) = arguments.next() else {
                exit_with_usage("host-init requires CONFIG_PATH CLIENT_NAME CLIENT_PUBLIC_KEY");
            };
            let Some(client_name) = arguments.next().and_then(|value| value.into_string().ok())
            else {
                exit_with_usage("host-init requires a client device name");
            };
            let Some(client_key) = arguments.next().and_then(|value| value.into_string().ok())
            else {
                exit_with_usage("host-init requires a client public key");
            };
            let result = identity::parse_public(&client_key).and_then(|client_key| {
                host_config::create(Path::new(&config_path), &client_name, &client_key)
            });
            match result {
                Ok(identity) => println!("{}", identity::encode_key(identity.public_key())),
                Err(error) => {
                    eprintln!("host initialization failed: {error}");
                    std::process::exit(1);
                }
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("client-init") => {
            let Some(config_path) = arguments.next() else {
                exit_with_usage("client-init requires CONFIG_PATH HOST_PUBLIC_KEY ADDRESS");
            };
            let Some(host_key) = arguments.next().and_then(|value| value.into_string().ok()) else {
                exit_with_usage("client-init requires the host public key");
            };
            let Some(address) = arguments.next().and_then(|value| value.into_string().ok()) else {
                exit_with_usage("client-init requires a host address");
            };
            let result = identity::parse_public(&host_key).and_then(|host_key| {
                client_config::create(Path::new(&config_path), &host_key, &address)
            });
            match result {
                Ok(identity) => println!("{}", identity::encode_key(identity.public_key())),
                Err(error) => {
                    eprintln!("client initialization failed: {error}");
                    std::process::exit(1);
                }
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("client-init-ssh") => {
            let Some(config_path) = arguments.next() else {
                exit_with_usage(
                    "client-init-ssh requires CONFIG_PATH HOST_PUBLIC_KEY LOCAL_ADDRESS SSH_TARGET SSH_DESTINATION [SSH_IDENTITY]",
                );
            };
            let Some(host_key) = arguments.next().and_then(|value| value.into_string().ok()) else {
                exit_with_usage("client-init-ssh requires the host public key");
            };
            let Some(local_address) = arguments.next().and_then(|value| value.into_string().ok())
            else {
                exit_with_usage("client-init-ssh requires a local loopback address");
            };
            let Some(ssh_target) = arguments.next().and_then(|value| value.into_string().ok())
            else {
                exit_with_usage("client-init-ssh requires an SSH target");
            };
            let Some(ssh_destination) = arguments.next().and_then(|value| value.into_string().ok())
            else {
                exit_with_usage("client-init-ssh requires an SSH destination");
            };
            let ssh_identity = arguments.next();
            let result = identity::parse_public(&host_key).and_then(|host_key| {
                client_config::create_ssh(
                    Path::new(&config_path),
                    &host_key,
                    &local_address,
                    &ssh_target,
                    &ssh_destination,
                    ssh_identity.as_deref().map(Path::new),
                )
            });
            match result {
                Ok(identity) => println!("{}", identity::encode_key(identity.public_key())),
                Err(error) => {
                    eprintln!("SSH client initialization failed: {error}");
                    std::process::exit(1);
                }
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("pair-host") => {
            let Some(config_path) = arguments.next() else {
                exit_with_usage("pair-host requires HOST_CONFIG PAIR_ADDRESS HOST_ADDRESS");
            };
            let Some(pair_address) = arguments.next().and_then(|value| value.into_string().ok())
            else {
                exit_with_usage("pair-host requires a pairing listener address");
            };
            let Some(host_address) = arguments.next().and_then(|value| value.into_string().ok())
            else {
                exit_with_usage("pair-host requires the routine host address");
            };
            let device_name = arguments
                .next()
                .and_then(|value| value.into_string().ok())
                .or_else(local_device_name)
                .unwrap_or_else(|| "This computer".into());
            if let Err(error) = pairing::host(
                Path::new(&config_path),
                &pair_address,
                &host_address,
                &device_name,
            ) {
                eprintln!("pairing host failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("discover") => {
            let wait_ms = arguments
                .next()
                .and_then(|value| value.to_str()?.parse().ok())
                .unwrap_or(1_000);
            match nearby::discover_all(std::time::Duration::from_millis(wait_ms)) {
                Ok(computers) if computers.is_empty() => println!("nearby_status: none found"),
                Ok(computers) => {
                    for computer in computers {
                        println!(
                            "nearby_computer: {} {}",
                            computer.pairing_address, computer.name
                        );
                    }
                }
                Err(error) => {
                    eprintln!("nearby discovery failed: {error}");
                    std::process::exit(1);
                }
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("discover-udp") => {
            let Some(destination) = arguments.next().and_then(|value| value.into_string().ok())
            else {
                exit_with_usage("discover-udp requires DESTINATION [WAIT_MS]");
            };
            let wait_ms = arguments
                .next()
                .and_then(|value| value.to_str()?.parse().ok())
                .unwrap_or(1_000);
            match nearby::discover_udp(&destination, std::time::Duration::from_millis(wait_ms)) {
                Ok(computers) if computers.is_empty() => println!("nearby_status: none found"),
                Ok(computers) => {
                    for computer in computers {
                        println!(
                            "nearby_computer: {} {}",
                            computer.pairing_address, computer.name
                        );
                    }
                }
                Err(error) => {
                    eprintln!("nearby UDP diagnostic failed: {error}");
                    std::process::exit(1);
                }
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("pair") => {
            let Some(config_path) = arguments.next() else {
                exit_with_usage("pair requires CLIENT_CONFIG DEVICE_NAME INVITATION");
            };
            let Some(device_name) = arguments.next().and_then(|value| value.into_string().ok())
            else {
                exit_with_usage("pair requires a device name");
            };
            let Some(invitation) = arguments.next().and_then(|value| value.into_string().ok())
            else {
                exit_with_usage("pair requires an invitation");
            };
            if let Err(error) = pairing::client(Path::new(&config_path), &device_name, &invitation)
            {
                eprintln!("pairing failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("pair-nearby") => {
            let Some(config_path) = arguments.next() else {
                exit_with_usage("pair-nearby requires CLIENT_CONFIG DEVICE_NAME PAIR_ADDRESS");
            };
            let Some(device_name) = arguments.next().and_then(|value| value.into_string().ok())
            else {
                exit_with_usage("pair-nearby requires a device name");
            };
            let Some(pairing_address) = arguments.next().and_then(|value| value.into_string().ok())
            else {
                exit_with_usage("pair-nearby requires a pairing address");
            };
            if let Err(error) =
                pairing::client_nearby(Path::new(&config_path), &device_name, &pairing_address)
            {
                eprintln!("nearby pairing failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("host-revoke") => {
            let Some(config_path) = arguments.next() else {
                exit_with_usage("host-revoke requires HOST_CONFIG DEVICE_NAME");
            };
            let Some(device_name) = arguments.next().and_then(|value| value.into_string().ok())
            else {
                exit_with_usage("host-revoke requires a device name");
            };
            let result = host_config::revoke_client(Path::new(&config_path), &device_name)
                .and_then(|()| service::reload_host_authorization());
            match result {
                Ok(()) => println!("revoked {device_name} and reloaded the installed host"),
                Err(error) => {
                    eprintln!("host revocation failed: {error}");
                    std::process::exit(1);
                }
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("doctor") => {
            let operation = arguments.next();
            let Some(config_path) = arguments.next() else {
                exit_with_usage("doctor requires host|client and CONFIG_PATH");
            };
            let result = match operation.as_deref() {
                Some(operation) if operation == std::ffi::OsStr::new("host") => {
                    diagnostics::host(Path::new(&config_path))
                }
                Some(operation) if operation == std::ffi::OsStr::new("client") => {
                    diagnostics::client(Path::new(&config_path))
                }
                _ => exit_with_usage("doctor requires host|client and CONFIG_PATH"),
            };
            if let Err(error) = result {
                eprintln!("diagnostic failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("install-host") => {
            let Some(config_path) = arguments.next() else {
                exit_with_usage("install-host requires CONFIG_PATH");
            };
            if let Err(error) = service::install(Path::new(&config_path)) {
                eprintln!("host installation failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("install-client") => {
            let Some(config_path) = arguments.next() else {
                exit_with_usage("install-client requires CLIENT_CONFIG_PATH LAUNCHER_NAME");
            };
            let Some(name) = arguments.next().and_then(|value| value.into_string().ok()) else {
                exit_with_usage("install-client requires a launcher name");
            };
            if let Err(error) = service::install_client(Path::new(&config_path), &name) {
                eprintln!("client installation failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("upgrade-installed") => {
            if let Err(error) = service::upgrade_installed(false) {
                eprintln!("installed application upgrade failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("upgrade-host") => {
            if let Err(error) = service::upgrade_installed(true) {
                eprintln!("installed host upgrade failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        #[cfg(any(target_os = "linux", target_os = "windows"))]
        Some(command) if command == std::ffi::OsStr::new("install-console-host") => {
            let Some(config) = arguments.next() else {
                exit_with_usage("install-console-host requires CONFIG_PATH");
            };
            #[cfg(target_os = "linux")]
            let result = linux_console::install(Path::new(&config));
            #[cfg(target_os = "windows")]
            let result = windows_console::install(Path::new(&config));
            if let Err(error) = result {
                eprintln!("console installation failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        #[cfg(any(target_os = "linux", target_os = "windows"))]
        Some(command) if command == std::ffi::OsStr::new("supervise-console") => {
            #[cfg(target_os = "linux")]
            let result = linux_console::supervise();
            #[cfg(target_os = "windows")]
            let result = windows_console::supervise();
            if let Err(error) = result {
                eprintln!("console supervisor failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        #[cfg(any(target_os = "linux", target_os = "windows"))]
        Some(command) if command == std::ffi::OsStr::new("serve-console-session") => {
            let Some(config) = arguments.next() else {
                exit_with_usage("serve-console-session requires CONFIG_PATH");
            };
            #[cfg(target_os = "linux")]
            let result = linux_console::session(Path::new(&config));
            #[cfg(target_os = "windows")]
            let result = windows_console::session(Path::new(&config));
            if let Err(error) = result {
                eprintln!("console session failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("serve-config") => {
            let Some(config_path) = arguments.next() else {
                exit_with_usage("serve-config requires CONFIG_PATH");
            };
            let result = serve_config(Path::new(&config_path));
            if let Err(error) = result {
                eprintln!("host failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("view") => {
            let Some(identity_path) = arguments.next() else {
                exit_with_usage("view requires IDENTITY_PATH and EXPECTED_HOST_KEY");
            };
            let Some(expected_host) = arguments.next().and_then(|value| value.into_string().ok())
            else {
                exit_with_usage("view requires the expected host public key");
            };
            let address = arguments
                .next()
                .and_then(|value| value.into_string().ok())
                .unwrap_or_else(|| "127.0.0.1:4949".into());
            let result = identity::load(Path::new(&identity_path)).and_then(|identity| {
                let expected_host = identity::parse_public(&expected_host)?;
                stream::view(&address, &identity, &expected_host)
            });
            if let Err(error) = result {
                eprintln!("viewer failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        Some(command)
            if command == std::ffi::OsStr::new("connect")
                || command == std::ffi::OsStr::new("drive") =>
        {
            let Some(config_path) = arguments.next() else {
                exit_with_usage("connect requires CLIENT_CONFIG_PATH");
            };
            let output_directory = if command == std::ffi::OsStr::new("drive") {
                Some(arguments.next().unwrap_or_else(|| {
                    exit_with_usage("drive requires CLIENT_CONFIG_PATH NEW_OUTPUT_DIRECTORY")
                }))
            } else {
                None
            };
            let result = client_config::load(Path::new(&config_path)).and_then(|config| {
                let identity = identity::load(&config.identity_path)?;
                let _tunnel = match &config.ssh_tunnel {
                    Some(tunnel) => Some(network::SshTunnel::start(
                        &config.address,
                        &tunnel.target,
                        &tunnel.destination,
                        tunnel.identity_path.as_deref(),
                    )?),
                    None => None,
                };
                if let Some(directory) = &output_directory {
                    return stream::drive(
                        &config.address,
                        &identity,
                        &config.expected_host,
                        Path::new(directory),
                    );
                }
                stream::view_reconnecting(
                    &config.address,
                    &identity,
                    &config.expected_host,
                    std::time::Duration::from_secs(config.reconnect_seconds),
                )
            });
            if let Err(error) = result {
                eprintln!("connection failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("input-probe") => {
            let Some(identity_path) = arguments.next() else {
                exit_with_usage("input-probe requires IDENTITY_PATH EXPECTED_HOST_KEY ADDRESS X Y");
            };
            let Some(expected_host) = arguments.next().and_then(|value| value.into_string().ok())
            else {
                exit_with_usage("input-probe requires the expected host public key");
            };
            let Some(address) = arguments.next().and_then(|value| value.into_string().ok()) else {
                exit_with_usage("input-probe requires a host address");
            };
            let Some(x) = arguments
                .next()
                .and_then(|value| value.to_str()?.parse().ok())
            else {
                exit_with_usage("input-probe requires X as an unsigned 16-bit integer");
            };
            let Some(y) = arguments
                .next()
                .and_then(|value| value.to_str()?.parse().ok())
            else {
                exit_with_usage("input-probe requires Y as an unsigned 16-bit integer");
            };
            let result = identity::load(Path::new(&identity_path)).and_then(|identity| {
                let expected_host = identity::parse_public(&expected_host)?;
                stream::probe_pointer(&address, &identity, &expected_host, x, y)
            });
            if let Err(error) = result {
                eprintln!("input probe failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("key-probe") => {
            let Some(identity_path) = arguments.next() else {
                exit_with_usage(
                    "key-probe requires IDENTITY_PATH EXPECTED_HOST_KEY ADDRESS HID_USAGE",
                );
            };
            let Some(expected_host) = arguments.next().and_then(|value| value.into_string().ok())
            else {
                exit_with_usage("key-probe requires the expected host public key");
            };
            let Some(address) = arguments.next().and_then(|value| value.into_string().ok()) else {
                exit_with_usage("key-probe requires a host address");
            };
            let Some(usage) = arguments
                .next()
                .and_then(|value| value.to_str()?.parse().ok())
            else {
                exit_with_usage("key-probe requires an unsigned 16-bit HID usage");
            };
            let result = identity::load(Path::new(&identity_path)).and_then(|identity| {
                let expected_host = identity::parse_public(&expected_host)?;
                stream::probe_key(&address, &identity, &expected_host, usage)
            });
            if let Err(error) = result {
                eprintln!("key probe failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("remote-capture") => {
            let Some(identity_path) = arguments.next() else {
                exit_with_usage(
                    "remote-capture requires IDENTITY_PATH EXPECTED_HOST_KEY ADDRESS OUTPUT",
                );
            };
            let Some(expected_host) = arguments.next().and_then(|value| value.into_string().ok())
            else {
                exit_with_usage("remote-capture requires the expected host public key");
            };
            let Some(address) = arguments.next().and_then(|value| value.into_string().ok()) else {
                exit_with_usage("remote-capture requires a host address");
            };
            let Some(output) = arguments.next() else {
                exit_with_usage("remote-capture requires an output path");
            };
            let result = identity::load(Path::new(&identity_path)).and_then(|identity| {
                let expected_host = identity::parse_public(&expected_host)?;
                let frame = stream::capture_remote(&address, &identity, &expected_host)?;
                write_rgb_ppm_new(Path::new(&output), frame.width, frame.height, &frame.rgb)?;
                println!(
                    "captured authenticated remote console {}x{} to {}",
                    frame.width,
                    frame.height,
                    Path::new(&output).display()
                );
                Ok(())
            });
            if let Err(error) = result {
                eprintln!("remote capture failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("key-chord-probe") => {
            let Some(identity_path) = arguments.next() else {
                exit_with_usage(
                    "key-chord-probe requires IDENTITY_PATH EXPECTED_HOST_KEY ADDRESS MODIFIER_USAGE KEY_USAGE",
                );
            };
            let Some(expected_host) = arguments.next().and_then(|value| value.into_string().ok())
            else {
                exit_with_usage("key-chord-probe requires the expected host public key");
            };
            let Some(address) = arguments.next().and_then(|value| value.into_string().ok()) else {
                exit_with_usage("key-chord-probe requires a host address");
            };
            let Some(modifier_usage) = arguments
                .next()
                .and_then(|value| value.to_str()?.parse().ok())
            else {
                exit_with_usage("key-chord-probe requires an unsigned modifier HID usage");
            };
            let Some(key_usage) = arguments
                .next()
                .and_then(|value| value.to_str()?.parse().ok())
            else {
                exit_with_usage("key-chord-probe requires an unsigned key HID usage");
            };
            let result = identity::load(Path::new(&identity_path)).and_then(|identity| {
                let expected_host = identity::parse_public(&expected_host)?;
                stream::probe_key_chord(
                    &address,
                    &identity,
                    &expected_host,
                    modifier_usage,
                    key_usage,
                )
            });
            if let Err(error) = result {
                eprintln!("key chord probe failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("text-probe") => {
            let Some(identity_path) = arguments.next() else {
                exit_with_usage("text-probe requires IDENTITY_PATH EXPECTED_HOST_KEY ADDRESS TEXT");
            };
            let Some(expected_host) = arguments.next().and_then(|value| value.into_string().ok())
            else {
                exit_with_usage("text-probe requires the expected host public key");
            };
            let Some(address) = arguments.next().and_then(|value| value.into_string().ok()) else {
                exit_with_usage("text-probe requires a host address");
            };
            let Some(text) = arguments.next().and_then(|value| value.into_string().ok()) else {
                exit_with_usage("text-probe requires printable ASCII text");
            };
            let result = identity::load(Path::new(&identity_path)).and_then(|identity| {
                let expected_host = identity::parse_public(&expected_host)?;
                stream::probe_text(&address, &identity, &expected_host, &text)
            });
            if let Err(error) = result {
                eprintln!("text probe failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("clipboard-paste-probe") => {
            let Some(identity_path) = arguments.next() else {
                exit_with_usage(
                    "clipboard-paste-probe requires IDENTITY_PATH EXPECTED_HOST_KEY ADDRESS TEXT [--dismiss-overlay]",
                );
            };
            let Some(expected_host) = arguments.next().and_then(|value| value.into_string().ok())
            else {
                exit_with_usage("clipboard-paste-probe requires the expected host public key");
            };
            let Some(address) = arguments.next().and_then(|value| value.into_string().ok()) else {
                exit_with_usage("clipboard-paste-probe requires a host address");
            };
            let Some(text) = arguments.next().and_then(|value| value.into_string().ok()) else {
                exit_with_usage("clipboard-paste-probe requires UTF-8 text");
            };
            let dismiss_overlay = match arguments.next().as_deref() {
                None => false,
                Some(value) if value == std::ffi::OsStr::new("--dismiss-overlay") => true,
                Some(_) => exit_with_usage(
                    "clipboard-paste-probe accepts only the optional --dismiss-overlay flag",
                ),
            };
            if arguments.next().is_some() {
                exit_with_usage("clipboard-paste-probe received unexpected trailing arguments");
            }
            let result = identity::load(Path::new(&identity_path)).and_then(|identity| {
                let expected_host = identity::parse_public(&expected_host)?;
                stream::probe_clipboard_text(
                    &address,
                    &identity,
                    &expected_host,
                    &text,
                    dismiss_overlay,
                )
            });
            if let Err(error) = result {
                eprintln!("clipboard paste probe failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("input-video-probe") => {
            let Some(identity_path) = arguments.next() else {
                exit_with_usage(
                    "input-video-probe requires IDENTITY_PATH EXPECTED_HOST_KEY ADDRESS X Y",
                );
            };
            let Some(expected_host) = arguments.next().and_then(|value| value.into_string().ok())
            else {
                exit_with_usage("input-video-probe requires the expected host public key");
            };
            let Some(address) = arguments.next().and_then(|value| value.into_string().ok()) else {
                exit_with_usage("input-video-probe requires a host address");
            };
            let Some(x) = arguments
                .next()
                .and_then(|value| value.to_str()?.parse().ok())
            else {
                exit_with_usage("input-video-probe requires X as an unsigned 16-bit integer");
            };
            let Some(y) = arguments
                .next()
                .and_then(|value| value.to_str()?.parse().ok())
            else {
                exit_with_usage("input-video-probe requires Y as an unsigned 16-bit integer");
            };
            let result = identity::load(Path::new(&identity_path)).and_then(|identity| {
                let expected_host = identity::parse_public(&expected_host)?;
                stream::probe_pointer_during_video(&address, &identity, &expected_host, x, y)
            });
            if let Err(error) = result {
                eprintln!("input/video probe failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("stream-benchmark") => {
            let Some(identity_path) = arguments.next() else {
                exit_with_usage(
                    "stream-benchmark requires IDENTITY_PATH EXPECTED_HOST_KEY ADDRESS [FRAMES] [BITRATE_KBPS] [FINAL_BITRATE_KBPS] [FPS]",
                );
            };
            let Some(expected_host) = arguments.next().and_then(|value| value.into_string().ok())
            else {
                exit_with_usage("stream-benchmark requires the expected host public key");
            };
            let Some(address) = arguments.next().and_then(|value| value.into_string().ok()) else {
                exit_with_usage("stream-benchmark requires a host address");
            };
            let frames = arguments
                .next()
                .and_then(|value| value.to_str()?.parse().ok())
                .unwrap_or(120);
            let target_bitrate_kbps = arguments
                .next()
                .and_then(|value| value.to_str()?.parse().ok())
                .unwrap_or(20_000);
            let final_bitrate_kbps = arguments
                .next()
                .and_then(|value| value.to_str()?.parse().ok());
            let maximum_fps = match arguments.next() {
                Some(value) => match value.to_str().and_then(|value| value.parse::<u8>().ok()) {
                    Some(value @ 2..=60) => value,
                    _ => exit_with_usage("benchmark FPS must be an integer in 2..=60"),
                },
                None => 60,
            };
            let result = identity::load(Path::new(&identity_path)).and_then(|identity| {
                let expected_host = identity::parse_public(&expected_host)?;
                stream::benchmark(
                    &address,
                    &identity,
                    &expected_host,
                    stream::BenchmarkSettings {
                        frame_count: frames,
                        target_bitrate_kbps,
                        final_bitrate_kbps,
                        adaptive: false,
                        maximum_fps,
                    },
                )
            });
            if let Err(error) = result {
                eprintln!("stream benchmark failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("stream-adaptation-benchmark") => {
            let Some(identity_path) = arguments.next() else {
                exit_with_usage(
                    "stream-adaptation-benchmark requires IDENTITY_PATH EXPECTED_HOST_KEY ADDRESS [FRAMES]",
                );
            };
            let Some(expected_host) = arguments.next().and_then(|value| value.into_string().ok())
            else {
                exit_with_usage(
                    "stream-adaptation-benchmark requires the expected host public key",
                );
            };
            let Some(address) = arguments.next().and_then(|value| value.into_string().ok()) else {
                exit_with_usage("stream-adaptation-benchmark requires a host address");
            };
            let frames = arguments
                .next()
                .and_then(|value| value.to_str()?.parse().ok())
                .unwrap_or(120);
            let result = identity::load(Path::new(&identity_path)).and_then(|identity| {
                let expected_host = identity::parse_public(&expected_host)?;
                stream::benchmark(
                    &address,
                    &identity,
                    &expected_host,
                    stream::BenchmarkSettings {
                        frame_count: frames,
                        target_bitrate_kbps: 20_000,
                        final_bitrate_kbps: None,
                        adaptive: true,
                        maximum_fps: 60,
                    },
                )
            });
            if let Err(error) = result {
                eprintln!("stream adaptation benchmark failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("ssh-tunnel-watch") => {
            let Some(local_address) = arguments.next().and_then(|value| value.into_string().ok())
            else {
                exit_with_usage(
                    "ssh-tunnel-watch requires LOCAL_ADDRESS SSH_TARGET SSH_DESTINATION [SSH_IDENTITY]",
                );
            };
            let Some(ssh_target) = arguments.next().and_then(|value| value.into_string().ok())
            else {
                exit_with_usage("ssh-tunnel-watch requires an SSH target");
            };
            let Some(ssh_destination) = arguments.next().and_then(|value| value.into_string().ok())
            else {
                exit_with_usage("ssh-tunnel-watch requires an SSH destination");
            };
            let ssh_identity = arguments.next();
            if let Err(error) = network::watch_ssh_tunnel(
                &local_address,
                &ssh_target,
                &ssh_destination,
                ssh_identity.as_deref().map(Path::new),
            ) {
                eprintln!("SSH tunnel supervisor failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("throttle-once") => {
            let Some(local_address) = arguments.next().and_then(|value| value.into_string().ok())
            else {
                exit_with_usage(
                    "throttle-once requires LOCAL_ADDRESS DESTINATION DOWNSTREAM_KBPS [RECOVERY_KBPS RECOVERY_AFTER_SECONDS]",
                );
            };
            let Some(destination) = arguments.next().and_then(|value| value.into_string().ok())
            else {
                exit_with_usage("throttle-once requires a destination");
            };
            let Some(downstream_kbps) = arguments
                .next()
                .and_then(|value| value.to_str()?.parse().ok())
            else {
                exit_with_usage("throttle-once requires an integer downstream rate");
            };
            let recovery = match (arguments.next(), arguments.next()) {
                (None, None) => None,
                (Some(rate), Some(seconds)) => {
                    let Some(rate) = rate.to_str().and_then(|value| value.parse().ok()) else {
                        exit_with_usage("throttle-once recovery rate must be an integer");
                    };
                    let Some(seconds) = seconds.to_str().and_then(|value| value.parse().ok())
                    else {
                        exit_with_usage("throttle-once recovery time must be integer seconds");
                    };
                    Some((rate, std::time::Duration::from_secs(seconds)))
                }
                _ => exit_with_usage(
                    "throttle-once recovery requires both RECOVERY_KBPS and RECOVERY_AFTER_SECONDS",
                ),
            };
            if let Err(error) =
                network::throttle_once(&local_address, &destination, downstream_kbps, recovery)
            {
                eprintln!("throttle failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("identity") => {
            let operation = arguments.next();
            let Some(path) = arguments.next() else {
                exit_with_usage("identity requires create|show and IDENTITY_PATH");
            };
            let result = match operation.as_deref() {
                Some(operation) if operation == std::ffi::OsStr::new("create") => {
                    identity::create(Path::new(&path))
                }
                Some(operation) if operation == std::ffi::OsStr::new("show") => {
                    identity::load(Path::new(&path))
                }
                _ => exit_with_usage("identity requires create or show"),
            };
            match result {
                Ok(identity) => println!("{}", identity::encode_key(identity.public_key())),
                Err(error) => {
                    eprintln!("identity operation failed: {error}");
                    std::process::exit(1);
                }
            }
            return;
        }
        Some(command) => {
            eprintln!("unknown command: {}", command.to_string_lossy());
            std::process::exit(2);
        }
    }
}

#[cfg(target_os = "macos")]
fn run_macos_host_agent() -> Result<(), Box<dyn std::error::Error>> {
    let home = std::env::var_os("HOME").ok_or("HOME is not available")?;
    let root = Path::new(&home).join("Library/Application Support/Ascry");
    let config = root.join("host.conf");
    if !config.exists() {
        return Err("Ascry Host has not been prepared yet".into());
    }
    if !ascry_capture::permission_granted() || !ascry_input::establish_permission_context() {
        return Err("Ascry Host needs Screen Recording and Remote Control permission".into());
    }
    std::fs::write(root.join("host-agent.pid"), std::process::id().to_string())?;
    serve_config(&config)
}

pub(crate) fn serve_config(config_path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    serve_config_on_display(config_path, None)
}

fn serve_config_on_display(
    config_path: &Path,
    display: Option<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut config = host_config::load(config_path)?;
    if display.is_some() {
        config.display = display;
    }
    if let Some(frames) = config.startup_capture_conversion_frames {
        let report = hardware::capture_conversion_report(frames)?;
        println!("startup capture conversion diagnostic\n{report}");
        if let Some(log_path) = &config.log_path {
            let mut log = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(log_path)?;
            writeln!(log, "startup capture conversion diagnostic\n{report}")?;
            log.flush()?;
        }
    }
    let identity = identity::load(&config.identity_path)?;
    stream::serve(
        &config.bind_address,
        config.target_fps,
        &identity,
        stream::Authorization::Configuration(config_path),
        config.display.as_deref(),
        config.log_path.as_deref(),
        config.media_mode,
    )
}

fn exit_with_usage(message: &str) -> ! {
    eprintln!("{message}");
    std::process::exit(2);
}

fn local_device_name() -> Option<String> {
    ["COMPUTERNAME", "HOSTNAME"]
        .into_iter()
        .find_map(|name| std::env::var(name).ok())
        .filter(|name| !name.is_empty())
        .or_else(|| {
            let output = std::process::Command::new("hostname").output().ok()?;
            if !output.status.success() {
                return None;
            }
            let name = String::from_utf8(output.stdout).ok()?;
            let name = name.trim();
            (!name.is_empty()).then(|| name.to_owned())
        })
}

fn benchmark_capture(frame_count: u32) -> Result<(), Box<dyn std::error::Error>> {
    if frame_count == 0 {
        return Err("frame count must be greater than zero".into());
    }

    let started = Instant::now();
    let mut captured_megabits = 0.0;
    let mut checksum = 0_u64;
    let mut capture = ascry_capture::open_physical_console(None)?;
    println!("backend: {}", capture.backend_name());
    for _ in 0..frame_count {
        let frame = capture.capture()?;
        captured_megabits += f64::from(u32::try_from(frame.rgb.len())?) * 8.0 / 1_000_000.0;
        checksum = frame
            .rgb
            .iter()
            .fold(checksum, |sum, byte| sum.wrapping_add(u64::from(*byte)));
    }
    let elapsed = started.elapsed();
    let frames_per_second = f64::from(frame_count) / elapsed.as_secs_f64();
    let raw_megabits_per_second = captured_megabits / elapsed.as_secs_f64();

    println!("frames: {frame_count}");
    println!("elapsed_ms: {:.2}", elapsed.as_secs_f64() * 1_000.0);
    println!("frames_per_second: {frames_per_second:.2}");
    println!("raw_megabits_per_second: {raw_megabits_per_second:.2}");
    println!("checksum: {checksum:016x}");
    Ok(())
}

fn benchmark_d3d11_capture(frame_count: u16) -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(not(target_os = "windows"))]
    return {
        let _ = frame_count;
        Err("D3D11 capture benchmarking is available only on Windows".into())
    };

    #[cfg(target_os = "windows")]
    {
        if frame_count == 0 {
            return Err("D3D11 capture frame count must be greater than zero".into());
        }
        let mut capture = ascry_capture::open_d3d11_physical_console()?;
        let backend = capture.backend_name();
        let started = std::time::Instant::now();
        let mut changed = 0_u16;
        let mut dimensions = None;
        for _ in 0..frame_count {
            let frame = capture.capture_d3d11()?;
            dimensions = Some((frame.width, frame.height));
            changed += u16::from(frame.changed);
            std::hint::black_box((&frame.device, &frame.texture));
        }
        let elapsed = started.elapsed();
        let (width, height) = dimensions.ok_or("D3D11 capture produced no frame")?;
        println!("capture_backend: {backend}");
        println!("dimensions: {width}x{height}");
        println!("frames: {frame_count}");
        println!("changed_frames: {changed}");
        println!(
            "capture_fps: {:.2}",
            f64::from(frame_count) / elapsed.as_secs_f64()
        );
        println!("elapsed_ms: {:.2}", elapsed.as_secs_f64() * 1_000.0);
        Ok(())
    }
}

fn parse_benchmark_argument(arguments: &mut std::env::ArgsOs, default: u16) -> u16 {
    arguments
        .next()
        .and_then(|value| value.to_str()?.parse().ok())
        .unwrap_or(default)
}

fn benchmark_media(
    width: u16,
    height: u16,
    frame_count: u16,
) -> Result<(), Box<dyn std::error::Error>> {
    use ascry_media::{AdaptiveQoiEncoder, QoiDecoder};

    benchmark_codec(
        "adaptive-qoi",
        width,
        height,
        frame_count,
        &mut AdaptiveQoiEncoder::default(),
        &mut QoiDecoder,
    )
}

fn benchmark_h264(
    width: u16,
    height: u16,
    frame_count: u16,
    bitrate: u32,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut encoder = ascry_media::H264Encoder::new(bitrate, 60)?;
    let mut decoder = ascry_media::H264Decoder::new()?;
    benchmark_codec(
        "openh264",
        width,
        height,
        frame_count,
        &mut encoder,
        &mut decoder,
    )
}

fn benchmark_codec(
    codec: &str,
    width: u16,
    height: u16,
    frame_count: u16,
    encoder: &mut dyn ascry_media::VideoEncoder,
    decoder: &mut dyn ascry_media::VideoDecoder,
) -> Result<(), Box<dyn std::error::Error>> {
    use ascry_media::RawFrame;

    if width == 0 || height == 0 || frame_count == 0 {
        return Err("width, height, and frame count must be greater than zero".into());
    }
    let pixel_count = usize::from(width)
        .checked_mul(usize::from(height))
        .ok_or("benchmark dimensions overflow")?;
    let mut encoded_megabits = 0.0;
    let mut encode_times = Vec::with_capacity(usize::from(frame_count));
    let mut decode_times = Vec::with_capacity(usize::from(frame_count));
    let mut decoded_frames = 0_u16;
    let benchmark_started = Instant::now();
    for frame_index in 0..frame_count {
        let mut rgb = Vec::with_capacity(pixel_count * 3);
        for pixel in 0..pixel_count {
            let x = pixel % usize::from(width);
            let y = pixel / usize::from(width);
            let phase = usize::from(frame_index) * 13;
            rgb.push(u8::try_from((x + phase) & 0xff)?);
            rgb.push(u8::try_from((y * 3 + phase * 2) & 0xff)?);
            rgb.push(u8::try_from(((x ^ y) + phase * 5) & 0xff)?);
        }
        let encode_started = Instant::now();
        let update = encoder.encode(RawFrame { width, height, rgb })?;
        encode_times.push(encode_started.elapsed());
        encoded_megabits += f64::from(u32::try_from(update.payload.len())?) * 8.0 / 1_000_000.0;
        let decode_started = Instant::now();
        let presented = decoder.decode(update.codec, width, height, &update.payload)?;
        if !matches!(presented, ascry_media::DecodedUpdate::Unchanged) {
            decoded_frames = decoded_frames.saturating_add(1);
        }
        decode_times.push(decode_started.elapsed());
    }
    let elapsed = benchmark_started.elapsed();
    encode_times.sort_unstable();
    decode_times.sort_unstable();
    let percentile = |samples: &[std::time::Duration], numerator: usize| {
        let index = (samples.len() - 1) * numerator / 100;
        samples[index].as_secs_f64() * 1_000.0
    };
    let frames = f64::from(frame_count);
    let seconds_at_sixty_fps = frames / 60.0;
    let wire_mbps_at_sixty_fps = encoded_megabits / seconds_at_sixty_fps;
    println!("scenario: deterministic-full-motion");
    println!("codec: {codec}");
    println!("dimensions: {width}x{height}");
    println!("frames: {frame_count}");
    println!("benchmark_fps: {:.2}", frames / elapsed.as_secs_f64());
    println!(
        "decoded_update_fps: {:.2}",
        f64::from(decoded_frames) / elapsed.as_secs_f64()
    );
    println!(
        "skipped_frames: {}",
        frame_count.saturating_sub(decoded_frames)
    );
    println!("encode_ms_p50: {:.2}", percentile(&encode_times, 50));
    println!("encode_ms_p95: {:.2}", percentile(&encode_times, 95));
    println!("decode_ms_p50: {:.2}", percentile(&decode_times, 50));
    println!("decode_ms_p95: {:.2}", percentile(&decode_times, 95));
    println!("wire_mbps_at_60fps: {wire_mbps_at_sixty_fps:.2}");
    println!(
        "meets_60fps_encode_budget: {}",
        percentile(&encode_times, 95) <= 16.67
    );
    println!(
        "meets_60fps_decode_budget: {}",
        percentile(&decode_times, 95) <= 16.67
    );
    Ok(())
}

fn capture(output: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let frame = ascry_capture::capture_physical_console(None)?;
    let mut file = BufWriter::new(File::create(output)?);
    write!(file, "P6\n{} {}\n255\n", frame.width, frame.height)?;
    file.write_all(&frame.rgb)?;
    file.flush()?;
    println!(
        "captured {}x{} physical console to {}",
        frame.width,
        frame.height,
        output.display()
    );
    Ok(())
}

fn write_rgb_ppm_new(
    output: &Path,
    width: u16,
    height: u16,
    rgb: &[u8],
) -> Result<(), Box<dyn std::error::Error>> {
    let expected = usize::from(width)
        .checked_mul(usize::from(height))
        .and_then(|pixels| pixels.checked_mul(3))
        .ok_or("remote frame dimensions overflow")?;
    if rgb.len() != expected {
        return Err("remote frame RGB length does not match its dimensions".into());
    }
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output)?;
    let mut file = BufWriter::new(file);
    write!(file, "P6\n{width} {height}\n255\n")?;
    file.write_all(rgb)?;
    file.flush()?;
    Ok(())
}
