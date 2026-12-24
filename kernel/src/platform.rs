//! Layer 0: platform detection and honest capability declarations.

#[derive(Debug, Clone, PartialEq)]
pub struct PlatformInfo {
    pub os: &'static str,
    pub arch: &'static str,
    pub pointer_width: u32,
    pub termux: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Support {
    Supported,
    SupportedWithLimitations(&'static str),
    Optional(&'static str),
    Unsupported(&'static str),
}

impl Support {
    pub fn label(&self) -> &'static str {
        match self {
            Support::Supported => "supported",
            Support::SupportedWithLimitations(_) => "supported_with_limitations",
            Support::Optional(_) => "optional",
            Support::Unsupported(_) => "unsupported",
        }
    }

    pub fn note(&self) -> &'static str {
        match self {
            Support::Supported => "",
            Support::SupportedWithLimitations(n) | Support::Optional(n) | Support::Unsupported(n) => n,
        }
    }
}

/// New files opened with `options` get mode 0600 where the platform has file modes (elsewhere: unchanged).
pub fn owner_only_file(options: &mut std::fs::OpenOptions) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    #[cfg(not(unix))]
    {
        let _ = options;
    }
}

/// Restricts an existing directory to its owner (0700) where the platform has file modes.
pub fn owner_only_dir(dir: &std::path::Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Ok(())
    }
}

/// Creates a symbolic link at `link` pointing to `target`. Platform adapter: the only place
/// that touches `std::os`. On Windows this needs a privilege or developer mode and may fail.
pub fn create_symlink(target: &std::path::Path, link: &std::path::Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link)
    }
    #[cfg(windows)]
    {
        if target.is_dir() {
            std::os::windows::fs::symlink_dir(target, link)
        } else {
            std::os::windows::fs::symlink_file(target, link)
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (target, link);
        Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "symlinks are not supported on this platform"))
    }
}

pub fn detect() -> PlatformInfo {
    let prefix = std::env::var("PREFIX").unwrap_or_default();
    PlatformInfo {
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
        pointer_width: (std::mem::size_of::<usize>() * 8) as u32,
        termux: cfg!(target_os = "android") || prefix.contains("com.termux"),
    }
}

/// Capability declarations for what the Phase 1 kernel actually implements.
/// Nothing is declared `Supported` unless it exists and has been exercised.
pub fn capability(name: &str, _p: &PlatformInfo) -> Support {
    match name {
        "event_bus" | "config" | "identity" | "module_registry" => Support::Supported,
        "process_isolation" => Support::Optional(
            "an opt-in sandbox exists for the shell tool only (Linux Bubblewrap, macOS Seatbelt), off by default; whether it works here is a probed fact, see `nexdra-host capabilities`",
        ),
        "tool_execution" => Support::Supported,
        _ => Support::Unsupported("unknown capability"),
    }
}

pub const KNOWN_CAPABILITIES: [&str; 6] = ["event_bus", "config", "identity", "module_registry", "process_isolation", "tool_execution"];

/// Operating-system family, for per-user directory conventions. The only place that asks the compiler which OS this is.
pub fn os_family() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_current_platform() {
        let p = detect();
        assert!(!p.os.is_empty() && !p.arch.is_empty());
        assert!(p.pointer_width == 32 || p.pointer_width == 64);
    }

    #[test]
    fn nothing_is_declared_supported_that_is_only_optional() {
        let p = detect();
        assert!(matches!(capability("process_isolation", &p), Support::Optional(_)), "a declaration, never Supported: the probed answer lives in the capability registry");
        assert_eq!(capability("tool_execution", &p), Support::Supported);
        assert!(matches!(capability("made_up", &p), Support::Unsupported(_)));
        assert_eq!(capability("event_bus", &p), Support::Supported);
    }
}
