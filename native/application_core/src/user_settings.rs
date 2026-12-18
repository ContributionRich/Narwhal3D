// SPDX-License-Identifier: GPL-3.0-or-later
//! Settings-file path resolution, tolerant JSON read, and atomic temp+replace write.
//!
//! Replaces the retired `narwhal3d/user_settings.py` file I/O helpers. Only
//! Windows and Linux are supported; other platform identifiers are refused.

use crate::{MAX_OUTPUT_CAPACITY, MIN_OUTPUT_CAPACITY, contain, error, wire};
use narwhal_platform_host::Os;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};

pub const MAX_REQUEST_BYTES: usize = 16 * 1024 * 1024;
static USER_SETTINGS_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Platform {
    Windows,
    Linux,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    SettingsPath {
        #[serde(default)]
        platform: Option<String>,
        #[serde(default)]
        override_path: Option<String>,
        #[serde(default)]
        home: Option<String>,
        #[serde(default)]
        appdata: Option<String>,
        #[serde(default)]
        xdg_config_home: Option<String>,
    },
    ReadJson {
        path: String,
        #[serde(default)]
        for_write: bool,
    },
    AtomicWrite {
        path: String,
        data: Map<String, Value>,
    },
}

#[derive(Serialize)]
#[serde(untagged)]
enum Reply {
    Path { path: String },
    Data { data: Map<String, Value> },
    Ok {},
}

#[derive(Serialize)]
struct Success {
    status: &'static str,
    #[serde(flatten)]
    reply: Reply,
}

fn parse_platform(platform: Option<&str>) -> Result<Platform, &'static str> {
    match platform {
        None => {
            #[cfg(windows)]
            {
                Ok(Platform::Windows)
            }
            #[cfg(not(windows))]
            {
                Ok(Platform::Linux)
            }
        }
        Some("windows") | Some("win32") => Ok(Platform::Windows),
        Some("linux") => Ok(Platform::Linux),
        Some(_) => Err("unsupported_platform"),
    }
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

fn resolve_home(explicit: Option<&str>, platform: Platform) -> Option<PathBuf> {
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
        Platform::Linux => env_nonempty("HOME").map(PathBuf::from),
    }
}

fn expand_user(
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

fn resolve_settings_path(
    platform: Option<&str>,
    override_path: Option<&str>,
    home: Option<&str>,
    appdata: Option<&str>,
    xdg_config_home: Option<&str>,
) -> Result<PathBuf, &'static str> {
    let platform = parse_platform(platform)?;
    let home_dir = resolve_home(home, platform);
    let effective_override = match override_path {
        Some(value) => (!value.is_empty()).then(|| value.to_string()),
        None => env_nonempty("NARWHAL3D_SETTINGS_FILE"),
    };
    if let Some(override_str) = effective_override {
        return expand_user(&override_str, home_dir.as_deref(), platform);
    }
    // An explicit argument (even empty) replaces the environment variable.
    let given = |value: Option<&str>, name: &str| match value {
        Some(value) => Some(value.to_string()),
        None => env_nonempty(name),
    };
    let lookup = |key: &str| match key {
        "APPDATA" => given(appdata, "APPDATA"),
        "XDG_CONFIG_HOME" => given(xdg_config_home, "XDG_CONFIG_HOME"),
        "HOME" | "USERPROFILE" => home_dir
            .as_ref()
            .map(|home| home.to_string_lossy().into_owned()),
        _ => None,
    };
    let (os, folder) = match platform {
        Platform::Windows => (Os::Windows, "Narwhal3D"),
        Platform::Linux => (Os::Linux, "narwhal3d"),
    };
    let base = os.config_base(lookup).map_err(|_| "home_not_found")?;
    Ok(base.join(folder).join("preferences.json"))
}

fn io_error_code(err: &io::Error) -> &'static str {
    match err.kind() {
        io::ErrorKind::PermissionDenied => "permission_denied",
        _ => "io_error",
    }
}

/// Tolerant JSON object read matching the retired `user_settings._read_json`.
///
/// Missing files always return `{}`. Malformed UTF-8, invalid JSON, recursion
/// overflows, and non-object JSON values return `{}`. Other I/O errors (such as
/// unreadable permissions or a directory at the settings path) return `{}` for
/// display (`for_write == false`), but refuse with an error when `for_write` is
/// `true` so a save never clobbers an unreadable settings file.
pub(crate) fn read_json(path: &Path, for_write: bool) -> Result<Map<String, Value>, &'static str> {
    if path.as_os_str().is_empty() {
        return Err("invalid_path");
    }
    let raw = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) => {
            if err.kind() == io::ErrorKind::NotFound {
                return Ok(Map::new());
            }
            if for_write {
                return Err(io_error_code(&err));
            }
            return Ok(Map::new());
        }
    };
    let Ok(text) = std::str::from_utf8(&raw) else {
        return Ok(Map::new());
    };
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(map)) => Ok(map),
        _ => Ok(Map::new()),
    }
}

struct TempGuard {
    path: Option<PathBuf>,
}

impl TempGuard {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }
    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for TempGuard {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = fs::remove_file(path);
        }
    }
}

#[cfg(windows)]
fn atomic_replace(source: &Path, target: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;

    const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
    const MOVEFILE_WRITE_THROUGH: u32 = 0x8;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(existing: *const u16, replacement: *const u16, flags: u32) -> i32;
    }

    let source: Vec<u16> = source.as_os_str().encode_wide().chain(Some(0)).collect();
    let target: Vec<u16> = target.as_os_str().encode_wide().chain(Some(0)).collect();
    let succeeded = unsafe {
        MoveFileExW(
            source.as_ptr(),
            target.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if succeeded == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
fn atomic_replace(source: &Path, target: &Path) -> io::Result<()> {
    fs::rename(source, target)
}

#[cfg(unix)]
fn sync_directory(path: &Path) {
    if let Ok(directory) = File::open(path) {
        let _ = directory.sync_all();
    }
}

#[cfg(not(unix))]
fn sync_directory(_path: &Path) {}

fn create_sibling_temp(parent: &Path, target_name: &str) -> io::Result<(PathBuf, File)> {
    let pid = std::process::id();
    for _ in 0..64 {
        let seq = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!("{target_name}.tmp.{pid}.{seq}"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate unique sibling temporary file",
    ))
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WriteFault {
    None,
    MidWrite,
    Fsync,
    Replace,
}

fn atomic_write_bytes(path: &Path, bytes: &[u8], #[cfg(test)] fault: WriteFault) -> io::Result<()> {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing file name"))?;
    let parent = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    fs::create_dir_all(parent)?;
    let (tmp_path, mut file) = create_sibling_temp(parent, file_name)?;
    let mut guard = TempGuard::new(tmp_path.clone());
    #[cfg(test)]
    if fault == WriteFault::MidWrite {
        let half = bytes.len() / 2;
        file.write_all(&bytes[..half])?;
        file.flush()?;
        drop(file);
        return Err(io::Error::other("injected mid-write failure"));
    }
    file.write_all(bytes)?;
    file.flush()?;
    #[cfg(test)]
    if fault == WriteFault::Fsync {
        drop(file);
        return Err(io::Error::other("injected fsync failure"));
    }
    file.sync_all()?;
    drop(file);
    #[cfg(test)]
    if fault == WriteFault::Replace {
        return Err(io::Error::other("injected replace failure"));
    }
    atomic_replace(&tmp_path, path)?;
    guard.disarm();
    sync_directory(parent);
    Ok(())
}

pub(crate) fn atomic_write(path: &Path, data: &Map<String, Value>) -> Result<(), &'static str> {
    if path.as_os_str().is_empty() {
        return Err("invalid_path");
    }
    let bytes = serde_json::to_vec(data).map_err(|_| "invalid_json")?;
    #[cfg(test)]
    let result = atomic_write_bytes(path, &bytes, WriteFault::None);
    #[cfg(not(test))]
    let result = atomic_write_bytes(path, &bytes);
    result.map_err(|err| io_error_code(&err))
}

pub(crate) fn dispatch(input: &[u8], lock: &Mutex<()>) -> Vec<u8> {
    let text = match std::str::from_utf8(input) {
        Ok(text) => text,
        Err(_) => return error("invalid_utf8"),
    };
    let request: Request = match serde_json::from_str(text) {
        Ok(request) => request,
        Err(err) => return error(wire::error_code(&err)),
    };
    let _guard = match lock.lock() {
        Ok(guard) => guard,
        Err(_) => return error("registry_poisoned"),
    };
    let reply = match request {
        Request::SettingsPath {
            platform,
            override_path,
            home,
            appdata,
            xdg_config_home,
        } => resolve_settings_path(
            platform.as_deref(),
            override_path.as_deref(),
            home.as_deref(),
            appdata.as_deref(),
            xdg_config_home.as_deref(),
        )
        .map(|path| Reply::Path {
            path: path.to_string_lossy().into_owned(),
        }),
        Request::ReadJson { path, for_write } => {
            read_json(Path::new(&path), for_write).map(|data| Reply::Data { data })
        }
        Request::AtomicWrite { path, data } => {
            atomic_write(Path::new(&path), &data).map(|()| Reply::Ok {})
        }
    };
    match reply {
        Ok(reply) => {
            let mut bytes = Vec::with_capacity(MIN_OUTPUT_CAPACITY);
            serde_json::to_writer(
                &mut bytes,
                &Success {
                    status: "ok",
                    reply,
                },
            )
            .expect("closed user_settings reply schema serializes infallibly to Vec");
            bytes
        }
        Err(code) => error(code),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn narwhal_user_settings_abi() -> u32 {
    1
}

/// Submit one UTF-8 JSON user-settings request; no NUL terminator is read or written.
///
/// # Safety
/// Non-null input must address `length` readable bytes and output must address
/// `capacity` writable bytes for the duration of the call. The caller must prevent
/// concurrent access to these buffers. Buffers may overlap: parsing owns its
/// request before the final copy. No pointer is retained.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_user_settings_json(
    input: *const u8,
    length: usize,
    output: *mut u8,
    capacity: usize,
) -> isize {
    if output.is_null() || capacity > MAX_OUTPUT_CAPACITY {
        return -1;
    }
    let bytes = contain(|| {
        if capacity < MIN_OUTPUT_CAPACITY {
            return error("output_too_small");
        }
        if input.is_null() {
            return error("null_input");
        }
        if length > MAX_REQUEST_BYTES {
            return error("request_too_large");
        }
        // SAFETY: caller contract and descriptor bounds checked above.
        let input = unsafe { std::slice::from_raw_parts(input, length) };
        dispatch(input, USER_SETTINGS_LOCK.get_or_init(|| Mutex::new(())))
    });
    let required = bytes.len();
    if required <= capacity {
        // SAFETY: output contract; input borrow has ended and source is an owned Vec.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, required);
        }
    }
    required as isize
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    struct ScratchDir(PathBuf);
    impl ScratchDir {
        fn new(label: &str) -> Self {
            let seq = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "narwhal-user-settings-unit-{}-{label}-{seq}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for ScratchDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn valid_json_round_trips_and_creates_parent_dirs() {
        let root = ScratchDir::new("roundtrip");
        let path = root
            .0
            .join("nested")
            .join("config")
            .join("preferences.json");
        assert!(read_json(&path, false).unwrap().is_empty());
        assert!(read_json(&path, true).unwrap().is_empty());
        assert!(!path.exists());

        let mut data = Map::new();
        data.insert("autosave_minutes".into(), json!(30));
        data.insert("recent_limit".into(), json!(5));
        data.insert("default_print_size".into(), json!("A4"));
        data.insert("future".into(), json!({"version": 2}));
        atomic_write(&path, &data).unwrap();

        let loaded = read_json(&path, false).unwrap();
        assert_eq!(loaded, data);
        let entries: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(entries, vec![path]);
    }

    #[test]
    fn truncated_corrupt_non_object_and_invalid_utf8_read_as_empty_for_display() {
        let root = ScratchDir::new("corrupt");
        let path = root.0.join("preferences.json");
        let deeply_nested = vec![b'['; 2000];
        let cases: &[&[u8]] = &[
            b"{ not valid json at all",
            b"{\"theme\":\"dar",
            b"[1, 2, 3]",
            b"null",
            b"true",
            b"42",
            b"\"text\"",
            b"\xff",
            &deeply_nested,
        ];
        for raw in cases {
            fs::write(&path, raw).unwrap();
            assert!(
                read_json(&path, false).unwrap().is_empty(),
                "for_write=false must return empty object"
            );
            assert!(
                read_json(&path, true).unwrap().is_empty(),
                "matches original user_settings._read_json lines 65-67"
            );
        }
    }

    #[test]
    fn unreadable_target_reads_empty_for_display_but_refuses_for_write() {
        let root = ScratchDir::new("unreadable");
        // A directory at the settings path produces a non-NotFound OS error on
        // both Windows and Linux without needing OS-specific chmod tricks.
        let dir_as_file = root.0.join("preferences.json");
        fs::create_dir(&dir_as_file).unwrap();
        let sentinel = dir_as_file.join("keep.txt");
        fs::write(&sentinel, b"untouched").unwrap();

        assert!(read_json(&dir_as_file, false).unwrap().is_empty());
        let err = read_json(&dir_as_file, true).unwrap_err();
        assert!(
            err == "permission_denied" || err == "io_error",
            "unexpected error code: {err}"
        );
        assert_eq!(fs::read(&sentinel).unwrap(), b"untouched");
    }

    #[test]
    fn atomic_write_failures_leave_original_intact_and_clean_sibling_temps() {
        let root = ScratchDir::new("faults");
        let path = root.0.join("preferences.json");
        let original = br#"{"theme":"dark","recent_limit":22}"#;
        atomic_write_bytes(&path, original, WriteFault::None).unwrap();
        assert_eq!(fs::read(&path).unwrap(), original);

        let updated = br#"{"theme":"light","recent_limit":99}"#;
        for fault in [WriteFault::MidWrite, WriteFault::Fsync, WriteFault::Replace] {
            let err = atomic_write_bytes(&path, updated, fault).unwrap_err();
            assert!(
                err.to_string().contains("injected"),
                "expected injected fault error for {fault:?}, got {err}"
            );
            assert_eq!(
                fs::read(&path).unwrap(),
                original,
                "old file must stay intact after {fault:?}"
            );
            let entries: Vec<_> = fs::read_dir(&root.0)
                .unwrap()
                .map(|e| e.unwrap().path())
                .collect();
            assert_eq!(
                entries,
                vec![path.clone()],
                "sibling temp must be removed after {fault:?}"
            );
        }

        atomic_write_bytes(&path, updated, WriteFault::None).unwrap();
        assert_eq!(fs::read(&path).unwrap(), updated);
    }

    #[test]
    fn settings_path_ignores_relative_xdg_and_falls_back_without_appdata() {
        let home = "/tmp/fake-home";
        assert_eq!(
            resolve_settings_path(Some("linux"), Some(""), Some(home), Some(""), Some("rel"))
                .unwrap(),
            PathBuf::from(home).join(".config/narwhal3d/preferences.json")
        );
        assert_eq!(
            resolve_settings_path(Some("windows"), Some(""), Some("C:/U"), Some(""), Some(""))
                .unwrap(),
            PathBuf::from("C:/U")
                .join("AppData")
                .join("Roaming")
                .join("Narwhal3D")
                .join("preferences.json")
        );
    }

    #[test]
    fn settings_path_resolves_windows_and_linux_and_refuses_darwin() {
        let home = "/tmp/fake-home";
        assert_eq!(
            resolve_settings_path(Some("linux"), Some(""), Some(home), Some(""), Some("")).unwrap(),
            PathBuf::from(home)
                .join(".config")
                .join("narwhal3d")
                .join("preferences.json")
        );
        assert_eq!(
            resolve_settings_path(
                Some("linux"),
                Some(""),
                Some(home),
                Some(""),
                Some("/tmp/xdg")
            )
            .unwrap(),
            PathBuf::from("/tmp/xdg")
                .join("narwhal3d")
                .join("preferences.json")
        );
        assert_eq!(
            resolve_settings_path(Some("windows"), Some(""), Some(home), Some(""), Some(""))
                .unwrap(),
            PathBuf::from(home)
                .join("AppData")
                .join("Roaming")
                .join("Narwhal3D")
                .join("preferences.json")
        );
        assert_eq!(
            resolve_settings_path(
                Some("windows"),
                Some(""),
                Some(home),
                Some("/tmp/roaming"),
                Some("")
            )
            .unwrap(),
            PathBuf::from("/tmp/roaming")
                .join("Narwhal3D")
                .join("preferences.json")
        );
        assert_eq!(
            resolve_settings_path(
                Some("linux"),
                Some("~/custom/prefs.json"),
                Some(home),
                Some("/unused"),
                Some("/unused")
            )
            .unwrap(),
            PathBuf::from(home).join("custom/prefs.json")
        );
        assert_eq!(
            resolve_settings_path(Some("darwin"), Some(""), Some(home), Some(""), Some(""))
                .unwrap_err(),
            "unsupported_platform"
        );
    }

    #[test]
    fn poisoned_mutex_fails_closed() {
        let lock = Mutex::new(());
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let _guard = lock.lock().unwrap();
            panic!("test-only user_settings poison");
        }));
        assert_eq!(
            dispatch(br#"{"op":"settings_path"}"#, &lock),
            error("registry_poisoned")
        );
    }
}
