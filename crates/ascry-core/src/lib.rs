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

/// Endpoint roles currently implemented for a desktop build.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DesktopCapabilities {
    pub platform: Platform,
    pub can_host: bool,
    pub can_connect: bool,
}

impl DesktopCapabilities {
    /// Returns capabilities supported by the current implementation.
    #[must_use]
    pub const fn implemented(platform: Platform) -> Self {
        match platform {
            Platform::Linux => Self {
                platform,
                can_host: true,
                can_connect: true,
            },
            Platform::MacOs => Self {
                platform,
                can_host: false,
                can_connect: true,
            },
            Platform::Windows => Self {
                platform,
                can_host: false,
                can_connect: false,
            },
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

    #[test]
    fn capability_matrix_matches_available_backends() {
        let linux = DesktopCapabilities::implemented(Platform::Linux);
        assert!(linux.supports(EndpointRole::Host));
        assert!(linux.supports(EndpointRole::Client));

        let macos = DesktopCapabilities::implemented(Platform::MacOs);
        assert!(!macos.supports(EndpointRole::Host));
        assert!(macos.supports(EndpointRole::Client));

        let windows = DesktopCapabilities::implemented(Platform::Windows);
        assert!(!windows.supports(EndpointRole::Host));
        assert!(!windows.supports(EndpointRole::Client));
    }
}
