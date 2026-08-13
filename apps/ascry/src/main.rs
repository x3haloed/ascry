use ascry_core::{DesktopCapabilities, EndpointRole, Platform};

fn main() {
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
