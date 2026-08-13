use ascry_core::{DesktopCapabilities, EndpointRole, Platform};

use std::fs::File;
use std::io::{BufWriter, Write as _};
use std::path::Path;
use std::time::Instant;

mod stream;

fn main() {
    let mut arguments = std::env::args_os();
    let _executable = arguments.next();
    match arguments.next().as_deref() {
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
        Some(command) if command == std::ffi::OsStr::new("serve") => {
            let bind_address = arguments
                .next()
                .and_then(|value| value.into_string().ok())
                .unwrap_or_else(|| "127.0.0.1:4949".into());
            let target_fps = arguments
                .next()
                .and_then(|value| value.to_str()?.parse().ok())
                .unwrap_or(30);
            if let Err(error) = stream::serve(&bind_address, target_fps) {
                eprintln!("host failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        Some(command) if command == std::ffi::OsStr::new("view") => {
            let address = arguments
                .next()
                .and_then(|value| value.into_string().ok())
                .unwrap_or_else(|| "127.0.0.1:4949".into());
            if let Err(error) = stream::view(&address) {
                eprintln!("viewer failed: {error}");
                std::process::exit(1);
            }
            return;
        }
        Some(command) => {
            eprintln!("unknown command: {}", command.to_string_lossy());
            std::process::exit(2);
        }
        None => {}
    }

    let Some(platform) = Platform::current() else {
        eprintln!("Ascry does not support this platform yet.");
        std::process::exit(1);
    };

    let capabilities = DesktopCapabilities::supported(platform);
    println!("Ascry platform probe");
    println!("platform: {platform}");
    println!("host: {}", capabilities.supports(EndpointRole::Host));
    println!("client: {}", capabilities.supports(EndpointRole::Client));
}

fn benchmark_capture(frame_count: u32) -> Result<(), Box<dyn std::error::Error>> {
    if frame_count == 0 {
        return Err("frame count must be greater than zero".into());
    }

    let started = Instant::now();
    let mut captured_megabits = 0.0;
    let mut checksum = 0_u64;
    for _ in 0..frame_count {
        let frame = ascry_capture::capture_physical_console(None)?;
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
