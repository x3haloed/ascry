use ascry_core::{DesktopCapabilities, EndpointRole, Platform};

use std::fs::File;
use std::io::{BufWriter, Write as _};
use std::path::Path;

fn main() {
    let mut arguments = std::env::args_os();
    let _executable = arguments.next();
    if arguments.next().as_deref() == Some(std::ffi::OsStr::new("capture")) {
        let output = arguments.next().unwrap_or_else(|| "ascry-frame.ppm".into());
        if let Err(error) = capture(Path::new(&output)) {
            eprintln!("capture failed: {error}");
            std::process::exit(1);
        }
        return;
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
