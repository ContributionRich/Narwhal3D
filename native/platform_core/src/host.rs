// SPDX-License-Identifier: GPL-3.0-or-later
//! One place for platform choices: shared library names, data and config
//! folders, and available memory. Only Linux and Windows are supported; every
//! other target gets an explicit `Unsupported` error, never a guessed fallback.

use std::fmt;
use std::path::PathBuf;

/// A supported host operating system.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Linux,
    Windows,
}

/// Returned when the running target has no implementation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlatformError {
    Unsupported(&'static str),
    Missing(String),
}

impl fmt::Display for PlatformError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(what) => write!(f, "{what} is not supported on this platform"),
            Self::Missing(what) => write!(f, "{what} is not available"),
        }
    }
}

impl std::error::Error for PlatformError {}

impl Os {
    /// The operating system this binary was built for.
    pub fn current() -> Result<Self, PlatformError> {
        if cfg!(target_os = "linux") {
            Ok(Self::Linux)
        } else if cfg!(windows) {
            Ok(Self::Windows)
        } else {
            Err(PlatformError::Unsupported("this operating system"))
        }
    }

    /// File name of a shared library with the given stem.
    pub fn shared_library_name(self, stem: &str) -> String {
        match self {
            Self::Linux => format!("lib{stem}.so"),
            Self::Windows => format!("{stem}.dll"),
        }
    }

    /// Per-user data folder for `app`, from the given environment lookup.
    pub fn data_dir(
        self,
        app: &str,
        env: impl Fn(&str) -> Option<String>,
    ) -> Result<PathBuf, PlatformError> {
        self.user_dir(app, env, "XDG_DATA_HOME", ".local/share", "LOCALAPPDATA")
    }

    /// Per-user config folder for `app`, from the given environment lookup.
    pub fn config_dir(
        self,
        app: &str,
        env: impl Fn(&str) -> Option<String>,
    ) -> Result<PathBuf, PlatformError> {
        self.user_dir(app, env, "XDG_CONFIG_HOME", ".config", "APPDATA")
    }

    fn user_dir(
        self,
        app: &str,
        env: impl Fn(&str) -> Option<String>,
        xdg: &str,
        home_rel: &str,
        win: &str,
    ) -> Result<PathBuf, PlatformError> {
        let set = |k: &str| env(k).filter(|v| !v.is_empty());
        let base = match self {
            Self::Linux => match set(xdg) {
                Some(v) if v.starts_with('/') => PathBuf::from(v),
                _ => PathBuf::from(set("HOME").ok_or(PlatformError::Missing("HOME".into()))?)
                    .join(home_rel),
            },
            Self::Windows => PathBuf::from(set(win).ok_or(PlatformError::Missing(win.into()))?),
        };
        Ok(base.join(app))
    }
}

/// Parses `MemAvailable` (kB) from Linux `/proc/meminfo` text into bytes.
pub fn parse_meminfo_available(text: &str) -> Option<u64> {
    text.lines().find_map(|line| {
        let rest = line.strip_prefix("MemAvailable:")?;
        let kb: u64 = rest.trim().strip_suffix("kB")?.trim().parse().ok()?;
        kb.checked_mul(1024)
    })
}

/// Bytes of memory currently available to new work.
pub fn available_memory() -> Result<u64, PlatformError> {
    #[cfg(target_os = "linux")]
    {
        let text = std::fs::read_to_string("/proc/meminfo")
            .map_err(|e| PlatformError::Missing(format!("memory information ({e})")))?;
        parse_meminfo_available(&text).ok_or(PlatformError::Missing("MemAvailable".into()))
    }
    #[cfg(windows)]
    {
        #[repr(C)]
        struct MemoryStatusEx {
            length: u32,
            load: u32,
            total_phys: u64,
            avail_phys: u64,
            total_page: u64,
            avail_page: u64,
            total_virtual: u64,
            avail_virtual: u64,
            avail_extended: u64,
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GlobalMemoryStatusEx(buffer: *mut MemoryStatusEx) -> i32;
        }
        let mut status = MemoryStatusEx {
            length: std::mem::size_of::<MemoryStatusEx>() as u32,
            load: 0,
            total_phys: 0,
            avail_phys: 0,
            total_page: 0,
            avail_page: 0,
            total_virtual: 0,
            avail_virtual: 0,
            avail_extended: 0,
        };
        // SAFETY: `status` is a correctly sized, initialised MEMORYSTATUSEX.
        if unsafe { GlobalMemoryStatusEx(&mut status) } == 0 {
            return Err(PlatformError::Missing("memory information".into()));
        }
        Ok(status.avail_phys)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Err(PlatformError::Unsupported("available memory"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |k| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.to_string())
        }
    }

    #[test]
    fn current_os_is_supported_here() {
        let os = Os::current().unwrap();
        assert_eq!(os == Os::Linux, cfg!(target_os = "linux"));
    }

    #[test]
    fn library_names() {
        assert_eq!(Os::Linux.shared_library_name("narwhal"), "libnarwhal.so");
        assert_eq!(Os::Windows.shared_library_name("narwhal"), "narwhal.dll");
    }

    #[test]
    fn linux_folders_follow_xdg_then_home() {
        let e = [("HOME", "/h"), ("XDG_DATA_HOME", "/d")];
        assert_eq!(
            Os::Linux.data_dir("app", env(&e)).unwrap(),
            PathBuf::from("/d/app")
        );
        let e = [("HOME", "/h"), ("XDG_CONFIG_HOME", "relative")];
        assert_eq!(
            Os::Linux.config_dir("app", env(&e)).unwrap(),
            PathBuf::from("/h/.config/app")
        );
        let e = [("HOME", "/h"), ("XDG_DATA_HOME", "")];
        assert_eq!(
            Os::Linux.data_dir("app", env(&e)).unwrap(),
            PathBuf::from("/h/.local/share/app")
        );
        assert_eq!(
            Os::Linux.data_dir("app", env(&[])),
            Err(PlatformError::Missing("HOME".into()))
        );
    }

    #[test]
    fn windows_folders_use_appdata() {
        let e = [("LOCALAPPDATA", r"C:\L"), ("APPDATA", r"C:\R")];
        assert_eq!(
            Os::Windows.data_dir("app", env(&e)).unwrap(),
            PathBuf::from(r"C:\L").join("app")
        );
        assert_eq!(
            Os::Windows.config_dir("app", env(&e)).unwrap(),
            PathBuf::from(r"C:\R").join("app")
        );
        assert!(Os::Windows
            .config_dir("app", env(&[("HOME", "/h")]))
            .is_err());
    }

    #[test]
    fn meminfo_parsing() {
        let t = "MemTotal: 100 kB\nMemFree: 5 kB\nMemAvailable:   2048 kB\n";
        assert_eq!(parse_meminfo_available(t), Some(2048 * 1024));
        assert_eq!(parse_meminfo_available("MemFree: 5 kB\n"), None);
        assert_eq!(parse_meminfo_available("MemAvailable: x kB\n"), None);
    }

    #[test]
    fn available_memory_is_reported() {
        assert!(available_memory().unwrap() > 0);
    }

    #[test]
    fn errors_name_the_missing_piece() {
        assert_eq!(
            PlatformError::Unsupported("available memory").to_string(),
            "available memory is not supported on this platform"
        );
    }
}
