use std::error::Error;
use std::net::ToSocketAddrs as _;
use std::path::Path;
use std::time::Instant;

pub fn host(config_path: &Path) -> Result<(), Box<dyn Error>> {
    let config = super::host_config::load(config_path)?;
    let identity = super::identity::load(&config.identity_path)?;
    let resolved: Vec<_> = config.bind_address.to_socket_addrs()?.collect();
    if resolved.is_empty() {
        return Err("host bind address did not resolve".into());
    }
    let capture_started = Instant::now();
    let frame = ascry_capture::capture_physical_console(config.display.as_deref()).map_err(
        |error| -> Box<dyn Error> {
            #[cfg(target_os = "macos")]
            {
                format!(
                    "doctor host could not capture in this process; the installed Ascry Host may have different macOS privacy permissions: {error}"
                )
                .into()
            }
            #[cfg(not(target_os = "macos"))]
            {
                error
            }
        },
    )?;
    let capture_elapsed = capture_started.elapsed();
    let _input = ascry_input::open_physical_console(config.display.as_deref())?;

    println!("Ascry host diagnostic: ready");
    println!(
        "host_public_key: {}",
        super::identity::encode_key(identity.public_key())
    );
    println!("authorized_devices: {}", config.authorized_clients.len());
    for client in &config.authorized_clients {
        println!("authorized_device: {}", client.name);
    }
    println!("bind: {}", config.bind_address);
    println!("resolved_bind_addresses: {}", resolved.len());
    println!("target_fps: {}", config.target_fps);
    println!(
        "log: {}",
        config
            .log_path
            .as_deref()
            .map_or("disabled".into(), |path| path.display().to_string())
    );
    println!(
        "display: {}",
        config.display.as_deref().unwrap_or("system default")
    );
    println!("capture_dimensions: {}x{}", frame.width, frame.height);
    println!("capture_ms: {:.2}", capture_elapsed.as_secs_f64() * 1_000.0);
    println!("input_backend: available");
    Ok(())
}

pub fn client(config_path: &Path) -> Result<(), Box<dyn Error>> {
    let config = super::client_config::load(config_path)?;
    let identity = super::identity::load(&config.identity_path)?;
    let resolved: Vec<_> = config.address.to_socket_addrs()?.collect();
    if resolved.is_empty() {
        return Err("client host address did not resolve".into());
    }

    println!("Ascry client diagnostic: ready");
    println!(
        "client_public_key: {}",
        super::identity::encode_key(identity.public_key())
    );
    println!(
        "expected_host_key: {}",
        super::identity::encode_key(&config.expected_host)
    );
    println!("address: {}", config.address);
    println!("resolved_addresses: {}", resolved.len());
    println!("reconnect_seconds: {}", config.reconnect_seconds);
    for address in resolved {
        println!("resolved_address: {address}");
    }
    if let Some(tunnel) = &config.ssh_tunnel {
        println!("ssh_tunnel: enabled");
        println!("ssh_target: {}", tunnel.target);
        println!("ssh_destination: {}", tunnel.destination);
        println!(
            "ssh_identity: {}",
            tunnel
                .identity_path
                .as_deref()
                .map_or("SSH configuration/default".into(), |path| path
                    .display()
                    .to_string())
        );
    } else {
        println!("ssh_tunnel: disabled");
    }
    Ok(())
}
