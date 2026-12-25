// SPDX-License-Identifier: GPL-3.0-or-later
//! Where the app keeps its preferences file and its data folder. One implementation, used by
//! application_core (user settings ABI) and host_document (AutoSave options), so the two
//! can never disagree. Windows, Linux and macOS are supported; macOS follows the
//! Linux XDG/`HOME` conventions, matching platform_host and the welcome launcher.
#![forbid(unsafe_code)]
use std::path::{Path, PathBuf};

/// The platforms whose layout is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Windows,
    Linux,
    Macos,
}

impl Platform {
    /// The platform this build runs on.
    pub fn current() -> Self {
        if cfg!(windows) {
            Platform::Windows
        } else if cfg!(target_os = "macos") {
            Platform::Macos
        } else {
            Platform::Linux
        }
    }
}

/// An environment variable, `None` when unset or empty.
pub fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// The home folder: `explicit` when given (empty: none), else the platform's variables.
pub fn resolve_home(explicit: Option<&str>, platform: Platform) -> Option<PathBuf> {
    if let Some(value) = explicit {
        return (!value.is_empty()).then(|| PathBuf::from(value));
    }
    match platform {
        Platform::Windows => {
            if let Some(profile) = env_nonempty("USERPROFILE") {
                return Some(PathBuf::from(profile));
            }
            if let (Some(drive), Some(path)) = (env_nonempty("HOMEDRIVE"), env_nonempty("HOMEPATH"))
            {
                return Some(PathBuf::from(format!("{drive}{path}")));
            }
            env_nonempty("HOME").map(PathBuf::from)
        }
        Platform::Linux | Platform::Macos => env_nonempty("HOME").map(PathBuf::from),
    }
}

/// `~` / `~/...` (and `~\...` on Windows) expanded against `home`.
pub fn expand_user(
    raw: &str,
    home: Option<&Path>,
    platform: Platform,
) -> Result<PathBuf, &'static str> {
    if raw == "~" {
        return home.map(Path::to_path_buf).ok_or("home_not_found");
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        let base = home.ok_or("home_not_found")?;
        return Ok(base.join(rest));
    }
    if platform == Platform::Windows
        && let Some(rest) = raw.strip_prefix("~\\")
    {
        let base = home.ok_or("home_not_found")?;
        return Ok(base.join(rest));
    }
    Ok(PathBuf::from(raw))
}

/// The preferences file: `NARWHAL3D_SETTINGS_FILE` (or `override_path`), else
/// `%APPDATA%\Narwhal3D\preferences.json` on Windows or
/// `$XDG_CONFIG_HOME/narwhal3d/preferences.json` (default `~/.config`) on Linux and macOS. Each
/// `Option` argument overrides its environment variable when given (empty: unset).
pub fn settings_path(
    platform: Platform,
    override_path: Option<&str>,
    home: Option<&str>,
    appdata: Option<&str>,
    xdg_config_home: Option<&str>,
) -> Result<PathBuf, &'static str> {
    let home_dir = resolve_home(home, platform);
    let effective_override = match override_path {
        Some(value) => (!value.is_empty()).then(|| value.to_string()),
        None => env_nonempty("NARWHAL3D_SETTINGS_FILE"),
    };
    if let Some(override_str) = effective_override {
        return expand_user(&override_str, home_dir.as_deref(), platform);
    }
    match platform {
        Platform::Windows => {
            let explicit_appdata = match appdata {
                Some(value) => (!value.is_empty()).then(|| PathBuf::from(value)),
                None => env_nonempty("APPDATA").map(PathBuf::from),
            };
            let base = match explicit_appdata {
                Some(path) => path,
                None => home_dir
                    .ok_or("home_not_found")?
                    .join("AppData")
                    .join("Roaming"),
            };
            Ok(base.join("Narwhal3D").join("preferences.json"))
        }
        Platform::Linux | Platform::Macos => {
            let explicit_xdg = match xdg_config_home {
                Some(value) => (!value.is_empty()).then(|| PathBuf::from(value)),
                None => env_nonempty("XDG_CONFIG_HOME").map(PathBuf::from),
            };
            // The XDG spec says a relative value must be ignored.
            let base = match explicit_xdg.filter(|p| p.is_absolute()) {
                Some(path) => path,
                None => home_dir.ok_or("home_not_found")?.join(".config"),
            };
            Ok(base.join("narwhal3d").join("preferences.json"))
        }
    }
}

/// The app's data folder (narwhal3d file_commands._data_dir): `NARWHAL3D_DATA_DIR`, else
/// `~/.local/share/narwhal3d`.
pub fn data_dir() -> PathBuf {
    data_dir_from(
        env_nonempty("NARWHAL3D_DATA_DIR").as_deref(),
        resolve_home(None, Platform::current()).as_deref(),
    )
}

/// [`data_dir`] from explicit inputs.
pub fn data_dir_from(data_dir: Option<&str>, home: Option<&Path>) -> PathBuf {
    match data_dir {
        Some(d) if !d.is_empty() => PathBuf::from(d),
        _ => home
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".local")
            .join("share")
            .join("narwhal3d"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_and_windows_layouts() {
        assert_eq!(
            settings_path(Platform::Linux, Some(""), Some("/h"), Some(""), Some("")).unwrap(),
            PathBuf::from("/h/.config/narwhal3d/preferences.json")
        );
        assert_eq!(
            settings_path(Platform::Linux, Some(""), Some("/h"), Some(""), Some("/x")).unwrap(),
            PathBuf::from("/x/narwhal3d/preferences.json")
        );
        assert_eq!(
            settings_path(Platform::Linux, Some("~/p.json"), Some("/h"), None, None).unwrap(),
            PathBuf::from("/h/p.json")
        );
        assert_eq!(
            settings_path(
                Platform::Windows,
                Some(""),
                Some("C:/u"),
                Some(""),
                Some("")
            )
            .unwrap(),
            PathBuf::from("C:/u")
                .join("AppData")
                .join("Roaming")
                .join("Narwhal3D")
                .join("preferences.json")
        );
        assert_eq!(
            settings_path(
                Platform::Windows,
                Some(""),
                Some("C:/u"),
                Some("D:/a"),
                Some("")
            )
            .unwrap(),
            PathBuf::from("D:/a")
                .join("Narwhal3D")
                .join("preferences.json")
        );
        assert_eq!(
            settings_path(Platform::Linux, Some(""), Some(""), Some(""), Some("")),
            Err("home_not_found")
        );
        assert_eq!(
            settings_path(Platform::Macos, Some(""), Some("/h"), Some(""), Some("")).unwrap(),
            PathBuf::from("/h/.config/narwhal3d/preferences.json")
        );
        assert_eq!(
            settings_path(Platform::Macos, Some(""), Some("/h"), Some(""), Some("/x")).unwrap(),
            PathBuf::from("/x/narwhal3d/preferences.json")
        );
        assert_eq!(
            settings_path(
                Platform::Macos,
                Some(""),
                Some("/h"),
                Some(""),
                Some("relative")
            )
            .unwrap(),
            PathBuf::from("/h/.config/narwhal3d/preferences.json")
        );
        assert_eq!(
            settings_path(Platform::Macos, Some(""), Some(""), Some(""), Some("")),
            Err("home_not_found")
        );
        assert_eq!(
            Platform::current() == Platform::Macos,
            cfg!(target_os = "macos")
        );
    }

    #[test]
    fn data_folder() {
        assert_eq!(
            data_dir_from(Some("/d"), Some(Path::new("/h"))),
            PathBuf::from("/d")
        );
        assert_eq!(
            data_dir_from(Some(""), Some(Path::new("/h"))),
            PathBuf::from("/h/.local/share/narwhal3d")
        );
        assert_eq!(
            data_dir_from(None, Some(Path::new("/h"))),
            PathBuf::from("/h/.local/share/narwhal3d")
        );
    }
}
