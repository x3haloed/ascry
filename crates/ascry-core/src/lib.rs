//! Platform-neutral primitives shared by Ascry hosts and clients.

/// A desktop platform supported by Ascry's publication-ready target.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Platform {
    Linux,
    MacOs,
    Windows,
}

impl Platform {
    /// Returns the platform for the current build target.
    #[must_use]
    pub const fn current() -> Option<Self> {
        if cfg!(target_os = "linux") {
            Some(Self::Linux)
        } else if cfg!(target_os = "macos") {
            Some(Self::MacOs)
        } else if cfg!(target_os = "windows") {
            Some(Self::Windows)
        } else {
            None
        }
    }
}

impl std::fmt::Display for Platform {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Linux => "Linux",
            Self::MacOs => "macOS",
            Self::Windows => "Windows",
        })
    }
}

/// A role an Ascry desktop endpoint can perform.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EndpointRole {
    Client,
    Host,
}

/// Capabilities that are intentionally true for every supported desktop build.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DesktopCapabilities {
    pub platform: Platform,
    pub can_host: bool,
    pub can_connect: bool,
}

impl DesktopCapabilities {
    /// Returns the baseline contract for a supported desktop platform.
    #[must_use]
    pub const fn supported(platform: Platform) -> Self {
        Self {
            platform,
            can_host: true,
            can_connect: true,
        }
    }

    /// Reports whether this endpoint can perform a requested role.
    #[must_use]
    pub const fn supports(self, role: EndpointRole) -> bool {
        match role {
            EndpointRole::Client => self.can_connect,
            EndpointRole::Host => self.can_host,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{DesktopCapabilities, EndpointRole, Platform};

    const SUPPORTED_PLATFORMS: [Platform; 3] =
        [Platform::Linux, Platform::MacOs, Platform::Windows];

    #[test]
    fn every_supported_desktop_can_host_and_connect() {
        for platform in SUPPORTED_PLATFORMS {
            let capabilities = DesktopCapabilities::supported(platform);
            assert!(capabilities.supports(EndpointRole::Host));
            assert!(capabilities.supports(EndpointRole::Client));
        }
    }

    #[test]
    fn every_supported_desktop_pair_is_compatible() {
        for host in SUPPORTED_PLATFORMS {
            for client in SUPPORTED_PLATFORMS {
                assert!(DesktopCapabilities::supported(host).supports(EndpointRole::Host));
                assert!(DesktopCapabilities::supported(client).supports(EndpointRole::Client));
            }
        }
    }
}
