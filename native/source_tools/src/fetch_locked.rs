//! Fetch SHA-256-locked artifacts and safely extract locked archives.
//!
//! Replaces `scripts/fetch_locked.py` with a single Rust implementation inside
//! `narwhal-source-tools fetch-locked`.

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
};

pub const DEFAULT_LOCK_REL: &str = "packaging/linux-x86_64.lock.json";
pub const DEV_LOCK_REL: &str = "packaging/linux-x86_64-dev.lock.json";
pub const SNAPSHOT_SDK_REL: &str = "packaging/linux-x86_64-snapshot-sdk.json";
pub const ARTIFACT_MARKER_NAME: &str = ".narwhal3d-artifact.json";
/// Safety cap on any single locked download (2 GiB).
pub const MAX_DOWNLOAD_BYTES: u64 = 2 * 1024 * 1024 * 1024;

pub const EXPECTED_LOCKS: [(&str, &str, &str); 6] = [
    (
        "appimagetool",
        "https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage",
        "ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0",
    ),
    (
        "appimage-runtime",
        "https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64",
        "2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d",
    ),
    (
        "blender-runtime",
        "https://download.blender.org/release/Blender5.2/blender-5.2.2-linux-x64.tar.xz",
        "84098912789dc450e95697c4184fb8a90acbe5111c2ba4aede3fecb57806a168",
    ),
    (
        "rhino3dm",
        "https://files.pythonhosted.org/packages/68/e4/d2835c98ada8c69e3ec478e7568bd9391df7b677826e5c72b9f648195a3d/rhino3dm-8.35.0-cp313-cp313-manylinux_2_27_x86_64.manylinux_2_28_x86_64.whl",
        "783db09d49cbe632b1c26cfc96e5b3910d82a4c9dc07b8d174f212a61229c7a4",
    ),
    (
        "cadquery-ocp-novtk",
        "https://files.pythonhosted.org/packages/83/a8/752777f38c5bd8cb6e239f4639f3a64a704b5812f3247b0a11f2ecb48900/cadquery_ocp_novtk-8.0.1.0.0-cp313-cp313-manylinux_2_28_x86_64.whl",
        "1702dfc8f5bdcb916ce65ea0c6314fe453cc78a6a3d49a044fb3062d47b0ef9f",
    ),
    (
        "cadquery-ocp-proxy",
        "https://files.pythonhosted.org/packages/15/36/4a8dbfdf4ab61a7841c36398615c6ab3d3c932d4254b978963690650feea/cadquery_ocp_proxy-8.0.1.0.0-py3-none-any.whl",
        "d6a6909a73d2300ca4581ff762ccf0137993ac75c57a2dc82e12bffa3a12b680",
    ),
];

pub const EXPECTED_DEV_LOCKS: [(&str, &str, &str); 3] = [
    (
        "cpython-source",
        "https://www.python.org/ftp/python/3.13.13/Python-3.13.13.tar.xz",
        "2ab91ff401783ccca64f75d10c882e957bdfd60e2bf5a72f8421793729b78a71",
    ),
    (
        "rhino3dm-sdist",
        "https://files.pythonhosted.org/packages/f6/0a/b60de8b663fb898b7a9bc7f8a3b93c5fa32733defccbafb70d0b0bad8e4b/rhino3dm-8.35.0.tar.gz",
        "8315ec0c177ad4c69e8cc4e6d331c584110e8e8cc9bad294f121f18b4b7ec81a",
    ),
    (
        "narwhal-appimage-runtime",
        "https://github.com/ContributionRich/Narwhal3D/releases/download/v0.4.10/Narwhal_3D-0.4.10-x86_64.AppImage",
        "bf0e5d29bc83ecfd017f21657e2e03f45cbd0f39049e1a3cf1c9af346b2e8451",
    ),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artifact {
    pub id: String,
    pub kind: String,
    pub version: String,
    pub filename: String,
    pub url: String,
    pub sha256: String,
    pub executable: bool,
    pub allowed_redirect_hosts: Vec<String>,
    pub archive_root: Option<String>,
}

#[derive(Debug, Clone)]
pub struct LoadedLock {
    pub data: Value,
    pub order: Vec<String>,
    pub by_id: BTreeMap<String, Artifact>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TarEntryKind {
    Regular,
    Directory,
    Symlink,
    Hardlink,
    CharDevice,
    BlockDevice,
    Fifo,
    Other(u8),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TarMember {
    pub name: String,
    pub kind: TarEntryKind,
    pub linkname: String,
}

pub fn repo_root() -> Result<PathBuf, String> {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .ok_or_else(|| "cannot resolve repository root".to_string())
}

/// Return the lowercase SHA-256 digest of a regular file.
pub fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// Return the cache path, outside the repository by default.
pub fn default_cache_dir() -> Result<PathBuf, String> {
    let base = if let Some(xdg) = env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
        PathBuf::from(xdg)
    } else if let Some(home) = env::var_os("HOME").filter(|v| !v.is_empty()) {
        PathBuf::from(home).join(".cache")
    } else if let Some(profile) = env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
        PathBuf::from(profile).join(".cache")
    } else {
        return Err("cannot determine cache directory (set XDG_CACHE_HOME or HOME)".to_string());
    };
    Ok(base.join("narwhal3d").join("artifacts"))
}

fn is_valid_artifact_id(s: &str) -> bool {
    let mut bytes = s.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn is_valid_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_valid_host(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
}

fn is_single_filename(s: &str) -> bool {
    if s.is_empty() || s == "." || s == ".." || s.contains('/') || s.contains('\\') {
        return false;
    }
    let mut comps = Path::new(s).components();
    matches!(comps.next(), Some(Component::Normal(_))) && comps.next().is_none()
}

#[derive(Debug, PartialEq, Eq)]
struct ParsedHttpsUrl<'a> {
    scheme: &'a str,
    host: &'a str,
    path: &'a str,
    has_query_or_fragment: bool,
}

fn split_url(url: &str) -> Option<ParsedHttpsUrl<'_>> {
    let (scheme, rest) = url.split_once("://")?;
    let has_query_or_fragment = rest.contains('?') || rest.contains('#');
    let authority_and_path = rest.split(['?', '#']).next().unwrap_or("");
    let (netloc, path) = match authority_and_path.find('/') {
        Some(idx) => (&authority_and_path[..idx], &authority_and_path[idx..]),
        None => (authority_and_path, ""),
    };
    if netloc.is_empty() || netloc.contains('@') || netloc.chars().any(char::is_whitespace) {
        return None;
    }
    let host = netloc.split(':').next().unwrap_or("");
    if host.is_empty() {
        return None;
    }
    Some(ParsedHttpsUrl {
        scheme,
        host,
        path,
        has_query_or_fragment,
    })
}

fn percent_decode(input: &str) -> Result<String, String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).map_err(|e| format!("invalid UTF-8 in URL path: {e}"))
}

/// Load and strictly validate an artifact lock JSON file.
pub fn load_lock(path: &Path) -> Result<LoadedLock, String> {
    let text = fs::read_to_string(path)
        .map_err(|e| format!("cannot read lock {}: {e}", path.display()))?;
    let data: Value = serde_json::from_str(&text)
        .map_err(|e| format!("cannot read lock {}: {e}", path.display()))?;

    if data.get("schema").and_then(Value::as_i64) != Some(1) {
        return Err("unsupported lock schema (expected 1)".to_string());
    }
    if data.get("product").and_then(Value::as_str) != Some("Narwhal 3D") {
        return Err("lock product must be 'Narwhal 3D'".to_string());
    }
    if data.get("platform").and_then(Value::as_str) != Some("linux-x86_64") {
        return Err("lock platform must be linux-x86_64".to_string());
    }
    let Some(artifacts) = data.get("artifacts").and_then(Value::as_array) else {
        return Err("lock must contain a non-empty artifacts list".to_string());
    };
    if artifacts.is_empty() {
        return Err("lock must contain a non-empty artifacts list".to_string());
    }

    let mut order = Vec::with_capacity(artifacts.len());
    let mut by_id: BTreeMap<String, Artifact> = BTreeMap::new();
    let mut filenames: BTreeSet<String> = BTreeSet::new();

    for (index, item) in artifacts.iter().enumerate() {
        let Some(obj) = item.as_object() else {
            return Err(format!("artifact {index} is not an object"));
        };
        let Some(artifact_id) = obj.get("id").and_then(Value::as_str) else {
            return Err(format!("artifact {index} has an invalid id"));
        };
        if !is_valid_artifact_id(artifact_id) {
            return Err(format!("artifact {index} has an invalid id"));
        }
        if by_id.contains_key(artifact_id) {
            return Err(format!("duplicate artifact id: {artifact_id}"));
        }

        let Some(filename) = obj.get("filename").and_then(Value::as_str) else {
            return Err(format!("artifact {artifact_id} has an invalid filename"));
        };
        if !is_single_filename(filename) {
            return Err(format!("artifact {artifact_id} has an invalid filename"));
        }
        if !filenames.insert(filename.to_string()) {
            return Err(format!("duplicate artifact filename: {filename}"));
        }

        let Some(version) = obj.get("version").and_then(Value::as_str) else {
            return Err(format!("artifact {artifact_id} has no immutable version"));
        };
        if version.is_empty() {
            return Err(format!("artifact {artifact_id} has no immutable version"));
        }

        let Some(url) = obj.get("url").and_then(Value::as_str) else {
            return Err(format!("artifact {artifact_id} has no URL"));
        };
        let Some(parsed) = split_url(url) else {
            return Err(format!(
                "artifact {artifact_id} must use a query-free, fragment-free HTTPS URL"
            ));
        };
        if parsed.scheme != "https" || parsed.has_query_or_fragment {
            return Err(format!(
                "artifact {artifact_id} must use a query-free, fragment-free HTTPS URL"
            ));
        }
        let decoded_path = percent_decode(parsed.path)?;
        let remote_name = decoded_path
            .rsplit('/')
            .find(|seg| !seg.is_empty())
            .unwrap_or("");
        if remote_name != filename {
            return Err(format!(
                "artifact {artifact_id} URL filename does not match lock filename"
            ));
        }
        if !filename.contains(version) && !parsed.path.split('/').any(|seg| seg == version) {
            return Err(format!(
                "artifact {artifact_id} version is absent from its filename and URL path"
            ));
        }

        let Some(expected_sha) = obj.get("sha256").and_then(Value::as_str) else {
            return Err(format!("artifact {artifact_id} has an invalid SHA-256"));
        };
        if !is_valid_sha256(expected_sha) {
            return Err(format!("artifact {artifact_id} has an invalid SHA-256"));
        }

        let Some(kind) = obj.get("kind").and_then(Value::as_str) else {
            return Err(format!("artifact {artifact_id} has an unsupported kind"));
        };
        if !matches!(
            kind,
            "wheel" | "sdist" | "tar.xz" | "appimage" | "appimage-runtime"
        ) {
            return Err(format!("artifact {artifact_id} has an unsupported kind"));
        }

        let executable = obj.get("executable").and_then(Value::as_bool) == Some(true);
        if kind == "appimage" && !executable {
            return Err(format!(
                "AppImage artifact {artifact_id} must be marked executable"
            ));
        }

        let mut redirect_hosts = Vec::new();
        if let Some(raw_hosts) = obj.get("allowed_redirect_hosts") {
            let Some(arr) = raw_hosts.as_array() else {
                return Err(format!(
                    "artifact {artifact_id} has invalid allowed_redirect_hosts"
                ));
            };
            for entry in arr {
                let Some(host) = entry.as_str() else {
                    return Err(format!(
                        "artifact {artifact_id} has invalid allowed_redirect_hosts"
                    ));
                };
                if !is_valid_host(host) {
                    return Err(format!(
                        "artifact {artifact_id} has invalid allowed_redirect_hosts"
                    ));
                }
                redirect_hosts.push(host.to_string());
            }
        }
        if !matches!(kind, "appimage" | "appimage-runtime") && !redirect_hosts.is_empty() {
            return Err("only locked AppImage artifacts may declare redirect hosts".to_string());
        }

        let archive_root = if kind == "tar.xz" {
            let Some(root) = obj.get("archive_root").and_then(Value::as_str) else {
                return Err(format!("archive {artifact_id} has an invalid archive_root"));
            };
            if !is_single_filename(root) {
                return Err(format!("archive {artifact_id} has an invalid archive_root"));
            }
            Some(root.to_string())
        } else {
            None
        };

        order.push(artifact_id.to_string());
        by_id.insert(
            artifact_id.to_string(),
            Artifact {
                id: artifact_id.to_string(),
                kind: kind.to_string(),
                version: version.to_string(),
                filename: filename.to_string(),
                url: url.to_string(),
                sha256: expected_sha.to_string(),
                executable,
                allowed_redirect_hosts: redirect_hosts,
                archive_root,
            },
        );
    }

    Ok(LoadedLock { data, order, by_id })
}

struct TempFileGuard {
    path: PathBuf,
    armed: bool,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

struct TempDirGuard {
    path: PathBuf,
    armed: bool,
}

impl TempDirGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

static TEMP_SERIAL: AtomicU64 = AtomicU64::new(0);

fn next_temp_suffix() -> u64 {
    TEMP_SERIAL.fetch_add(1, Ordering::Relaxed)
}

#[cfg(unix)]
fn set_mode(path: &Path, executable: bool) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let mode = if executable { 0o755 } else { 0o644 };
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
        .map_err(|e| format!("cannot chmod {}: {e}", path.display()))
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _executable: bool) -> Result<(), String> {
    Ok(())
}

/// Validate that `final_url` either matches the locked URL or redirects only to an allowed HTTPS host.
pub fn validate_final_url(artifact: &Artifact, final_url: &str) -> Result<(), String> {
    if final_url == artifact.url {
        return Ok(());
    }
    let Some(parsed) = split_url(final_url) else {
        return Err(format!(
            "artifact {} redirected to a non-locked host: {final_url}",
            artifact.id
        ));
    };
    let host_lower = parsed.host.to_ascii_lowercase();
    if parsed.scheme != "https"
        || !artifact
            .allowed_redirect_hosts
            .iter()
            .any(|allowed| allowed == &host_lower)
    {
        return Err(format!(
            "artifact {} redirected to a non-locked host: {final_url}",
            artifact.id
        ));
    }
    Ok(())
}

pub const MAX_REDIRECT_HOPS: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HopOutcome {
    Downloaded,
    Redirect(String),
}

/// Follow redirects hop-by-hop in Rust, validating every redirect target against the
/// artifact's HTTPS + `allowed_redirect_hosts` policy *before* connecting to it.
pub fn download_with_redirect_policy<F>(
    artifact: &Artifact,
    dest: &Path,
    mut fetch_hop: F,
) -> Result<String, String>
where
    F: FnMut(&str, &Path) -> Result<HopOutcome, String>,
{
    let mut current_url = artifact.url.clone();
    for hop in 0..=MAX_REDIRECT_HOPS {
        let _ = fs::remove_file(dest);
        match fetch_hop(&current_url, dest)? {
            HopOutcome::Downloaded => return Ok(current_url),
            HopOutcome::Redirect(next_url) => {
                if artifact.allowed_redirect_hosts.is_empty() {
                    return Err(format!(
                        "artifact {} redirected to a non-locked host: {next_url}",
                        artifact.id
                    ));
                }
                validate_final_url(artifact, &next_url)?;
                if hop == MAX_REDIRECT_HOPS {
                    return Err(format!(
                        "artifact {} exceeded maximum redirects ({MAX_REDIRECT_HOPS})",
                        artifact.id
                    ));
                }
                current_url = next_url;
            }
        }
    }
    Err(format!(
        "artifact {} exceeded maximum redirects ({MAX_REDIRECT_HOPS})",
        artifact.id
    ))
}

fn curl_hop(url: &str, dest: &Path) -> Result<HopOutcome, String> {
    let output = Command::new("curl")
        .args([
            "--silent",
            "--show-error",
            "--proto",
            "=https",
            "--connect-timeout",
            "60",
            "--max-time",
            "600",
            "--max-filesize",
            &MAX_DOWNLOAD_BYTES.to_string(),
            "--user-agent",
            "Narwhal3D-locked-fetch/1",
            "--write-out",
            "%{http_code}\n%{redirect_url}",
            "--output",
        ])
        .arg(dest)
        .arg("--")
        .arg(url)
        .output()
        .map_err(|e| format!("failed to execute curl for {url}: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("curl failed for {url}: {}", stderr.trim()));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut lines = stdout.lines();
    let code_str = lines.next().unwrap_or("").trim();
    let code: u16 = code_str
        .parse()
        .map_err(|_| format!("curl returned invalid HTTP status {code_str:?} for {url}"))?;
    let redirect_url = lines.next().unwrap_or("").trim().to_string();

    if (300..400).contains(&code) {
        if redirect_url.is_empty() {
            return Err(format!(
                "HTTP {code} redirect for {url} lacked a target URL"
            ));
        }
        return Ok(HopOutcome::Redirect(redirect_url));
    }
    if !(200..300).contains(&code) {
        return Err(format!("curl failed for {url}: HTTP {code}"));
    }
    Ok(HopOutcome::Downloaded)
}

/// Return a verified cached artifact, downloading atomically via `downloader` if needed.
///
/// `downloader(url, temp_path)` must write the downloaded bytes to `temp_path` and return
/// the final effective URL.
pub fn fetch_artifact_with<F>(
    artifact: &Artifact,
    cache_dir: &Path,
    offline: bool,
    downloader: F,
) -> Result<PathBuf, String>
where
    F: FnOnce(&str, &Path) -> Result<String, String>,
{
    fs::create_dir_all(cache_dir)
        .map_err(|e| format!("cannot create cache dir {}: {e}", cache_dir.display()))?;
    let destination = cache_dir.join(&artifact.filename);

    match fs::symlink_metadata(&destination) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.file_type().is_file() {
                return Err(format!(
                    "cache path is not a regular file: {}",
                    destination.display()
                ));
            }
            let actual = sha256_file(&destination)?;
            if actual == artifact.sha256 {
                set_mode(&destination, artifact.executable)?;
                return Ok(destination);
            }
            if offline {
                return Err(format!(
                    "cached {} has SHA-256 {actual}, expected {}; offline mode cannot replace it",
                    artifact.id, artifact.sha256
                ));
            }
            fs::remove_file(&destination)
                .map_err(|e| format!("cannot remove stale cache {}: {e}", destination.display()))?;
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            if offline {
                return Err(format!(
                    "artifact {} is not cached: {}",
                    artifact.id,
                    destination.display()
                ));
            }
        }
        Err(err) => {
            return Err(format!(
                "cannot inspect cache path {}: {err}",
                destination.display()
            ));
        }
    }

    let temp_name = format!(
        ".{}.{}.{}.part",
        artifact.filename,
        std::process::id(),
        next_temp_suffix()
    );
    let temp_path = cache_dir.join(temp_name);
    let mut guard = TempFileGuard::new(temp_path.clone());

    let final_url = downloader(&artifact.url, &temp_path)?;
    validate_final_url(artifact, &final_url)?;

    let meta = fs::symlink_metadata(&temp_path)
        .map_err(|e| format!("downloaded temp file missing: {e}"))?;
    if meta.len() > MAX_DOWNLOAD_BYTES {
        return Err(format!(
            "downloaded {} exceeds max size ({} bytes)",
            artifact.id,
            meta.len()
        ));
    }

    if let Ok(file) = File::open(&temp_path) {
        let _ = file.sync_all();
    }

    let actual = sha256_file(&temp_path)?;
    if actual != artifact.sha256 {
        return Err(format!(
            "downloaded {} has SHA-256 {actual}, expected {}",
            artifact.id, artifact.sha256
        ));
    }

    set_mode(&temp_path, artifact.executable)?;
    fs::rename(&temp_path, &destination).map_err(|e| {
        format!(
            "cannot atomically install {} to {}: {e}",
            temp_path.display(),
            destination.display()
        )
    })?;
    guard.disarm();
    Ok(destination)
}

/// Return a verified cached artifact, downloading atomically with `curl` if needed.
pub fn fetch_artifact(
    artifact: &Artifact,
    cache_dir: &Path,
    offline: bool,
) -> Result<PathBuf, String> {
    fetch_artifact_with(artifact, cache_dir, offline, |_, dest| {
        download_with_redirect_policy(artifact, dest, curl_hop)
    })
}

fn posix_dirname(path: &str) -> &str {
    match path.rfind('/') {
        Some(0) => "/",
        Some(idx) => &path[..idx],
        None => "",
    }
}

fn posix_join(base: &str, name: &str) -> String {
    if name.starts_with('/') || base.is_empty() {
        name.to_string()
    } else if base.ends_with('/') {
        format!("{base}{name}")
    } else {
        format!("{base}/{name}")
    }
}

fn posix_normpath(path: &str) -> String {
    let mut stack: Vec<&str> = Vec::new();
    for part in path.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            if let Some(&top) = stack.last() {
                if top != ".." {
                    stack.pop();
                    continue;
                }
            }
            stack.push("..");
        } else {
            stack.push(part);
        }
    }
    if stack.is_empty() {
        ".".to_string()
    } else {
        stack.join("/")
    }
}

/// Normalize an archive path and reject absolute, backslash, or escaping paths.
pub fn normalized_archive_path(name: &str, base: &str) -> Result<String, String> {
    if name.is_empty() || name.contains('\\') {
        return Err(format!("unsafe archive path: {name:?}"));
    }
    let candidate = if base.is_empty() {
        name.to_string()
    } else {
        posix_join(base, name)
    };
    if candidate.starts_with('/') {
        return Err(format!("absolute archive path: {name:?}"));
    }
    let normalized = posix_normpath(&candidate);
    if normalized.is_empty()
        || normalized == "."
        || normalized == ".."
        || normalized.split('/').any(|part| part == "..")
    {
        return Err(format!("escaping archive path: {name:?}"));
    }
    Ok(normalized)
}

fn read_exact_or_eof<R: Read>(reader: &mut R, buf: &mut [u8]) -> Result<bool, String> {
    let mut filled = 0;
    while filled < buf.len() {
        let n = reader
            .read(&mut buf[filled..])
            .map_err(|e| format!("failed reading tar stream: {e}"))?;
        if n == 0 {
            if filled == 0 {
                return Ok(false);
            }
            return Err("unexpected EOF in tar stream".to_string());
        }
        filled += n;
    }
    Ok(true)
}

fn trim_tar_str(raw: &[u8]) -> Result<String, String> {
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    let s =
        std::str::from_utf8(&raw[..end]).map_err(|e| format!("non-UTF-8 tar header field: {e}"))?;
    Ok(s.to_string())
}

fn parse_tar_number(raw: &[u8]) -> Result<u64, String> {
    if raw.is_empty() {
        return Ok(0);
    }
    // GNU base-256 extension: high bit set on first byte.
    if raw[0] & 0x80 != 0 {
        let mut val: u64 = u64::from(raw[0] & 0x7f);
        for &b in &raw[1..] {
            val = val
                .checked_mul(256)
                .ok_or_else(|| "tar numeric field overflow".to_string())?
                | u64::from(b);
        }
        return Ok(val);
    }
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    let text = std::str::from_utf8(&raw[..end])
        .map_err(|e| format!("invalid tar octal field: {e}"))?
        .trim();
    if text.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(text, 8).map_err(|e| format!("invalid tar octal number {text:?}: {e}"))
}

fn verify_tar_checksum(block: &[u8; 512]) -> Result<(), String> {
    let expected = parse_tar_number(&block[148..156])?;
    let mut unsigned_sum: u64 = 0;
    let mut signed_sum: i64 = 0;
    for (idx, &b) in block.iter().enumerate() {
        let effective = if (148..156).contains(&idx) { b' ' } else { b };
        unsigned_sum += u64::from(effective);
        signed_sum += i64::from(effective as i8);
    }
    if expected == unsigned_sum || (signed_sum >= 0 && expected == signed_sum as u64) {
        Ok(())
    } else {
        Err(format!(
            "tar header checksum mismatch (header={expected}, computed={unsigned_sum})"
        ))
    }
}

fn parse_pax_records(data: &[u8]) -> Result<BTreeMap<String, String>, String> {
    let mut out = BTreeMap::new();
    let mut pos = 0;
    while pos < data.len() {
        let Some(sp_rel) = data[pos..].iter().position(|&b| b == b' ') else {
            return Err("malformed PAX extended header record".to_string());
        };
        let len_str = std::str::from_utf8(&data[pos..pos + sp_rel])
            .map_err(|_| "invalid UTF-8 in PAX record length".to_string())?;
        let rec_len: usize = len_str
            .parse()
            .map_err(|_| format!("invalid PAX record length {len_str:?}"))?;
        if rec_len <= sp_rel + 1 || rec_len > data.len().saturating_sub(pos) {
            return Err("PAX record length out of bounds".to_string());
        }
        let body = &data[pos + sp_rel + 1..pos + rec_len];
        let body = body.strip_suffix(b"\n").unwrap_or(body);
        if let Some(eq) = body.iter().position(|&b| b == b'=') {
            let key = std::str::from_utf8(&body[..eq])
                .map_err(|_| "invalid UTF-8 in PAX key".to_string())?;
            let val = std::str::from_utf8(&body[eq + 1..])
                .map_err(|_| "invalid UTF-8 in PAX value".to_string())?;
            out.insert(key.to_string(), val.to_string());
        }
        pos += rec_len;
    }
    Ok(out)
}

fn skip_exact<R: Read>(reader: &mut R, mut remaining: u64) -> Result<(), String> {
    let mut buf = [0u8; 8192];
    while remaining > 0 {
        let want = (remaining as usize).min(buf.len());
        let n = reader
            .read(&mut buf[..want])
            .map_err(|e| format!("failed skipping tar payload: {e}"))?;
        if n == 0 {
            return Err("unexpected EOF while skipping tar payload".to_string());
        }
        remaining -= n as u64;
    }
    Ok(())
}

/// Parse all member headers from an uncompressed POSIX/ustar/PAX/GNU tar stream.
pub fn parse_tar_members<R: Read>(mut reader: R) -> Result<Vec<TarMember>, String> {
    let mut members = Vec::new();
    let mut block = [0u8; 512];
    let mut pax_global: BTreeMap<String, String> = BTreeMap::new();
    let mut pax_next: BTreeMap<String, String> = BTreeMap::new();
    let mut gnu_long_name: Option<String> = None;
    let mut gnu_long_link: Option<String> = None;
    let mut consecutive_zeros: u8 = 0;

    while read_exact_or_eof(&mut reader, &mut block)? {
        if block.iter().all(|&b| b == 0) {
            consecutive_zeros += 1;
            if consecutive_zeros == 2 {
                // Drain remaining stream to EOF (prevents xz SIGPIPE) and reject non-zero trailing data.
                let mut tail = [0u8; 8192];
                loop {
                    let n = reader
                        .read(&mut tail)
                        .map_err(|e| format!("failed draining tar tail: {e}"))?;
                    if n == 0 {
                        break;
                    }
                    if tail[..n].iter().any(|&b| b != 0) {
                        return Err(
                            "tar stream contains non-zero trailing data after EOF markers"
                                .to_string(),
                        );
                    }
                }
                break;
            }
            continue;
        }
        consecutive_zeros = 0;
        verify_tar_checksum(&block)?;

        let typeflag = block[156];
        let header_size = parse_tar_number(&block[124..136])?;

        if matches!(typeflag, b'L' | b'K' | b'x' | b'g') {
            if header_size > 16 * 1024 * 1024 {
                return Err("tar metadata header exceeds 16 MiB safety limit".to_string());
            }
            let padded_meta = header_size
                .checked_add(511)
                .map(|v| (v / 512) * 512)
                .ok_or_else(|| "tar member size overflow".to_string())?;
            let mut payload = vec![0u8; header_size as usize];
            reader
                .read_exact(&mut payload)
                .map_err(|e| format!("failed reading tar metadata payload: {e}"))?;
            let pad = padded_meta - header_size;
            if pad > 0 {
                skip_exact(&mut reader, pad)?;
            }
            match typeflag {
                b'L' => {
                    let s = trim_tar_str(&payload)?;
                    gnu_long_name = Some(s);
                }
                b'K' => {
                    let s = trim_tar_str(&payload)?;
                    gnu_long_link = Some(s);
                }
                b'x' => {
                    let rec = parse_pax_records(&payload)?;
                    pax_next.extend(rec);
                }
                b'g' => {
                    let rec = parse_pax_records(&payload)?;
                    pax_global.extend(rec);
                }
                _ => {}
            }
            continue;
        }

        let mut size = header_size;
        if let Some(pax_size) = pax_next
            .get("size")
            .or_else(|| pax_global.get("size"))
            .and_then(|s| s.parse::<u64>().ok())
        {
            size = pax_size;
        }
        let padded_size = size
            .checked_add(511)
            .map(|v| (v / 512) * 512)
            .ok_or_else(|| "tar member size overflow".to_string())?;

        let header_name = trim_tar_str(&block[0..100])?;
        let header_prefix = if &block[257..263] == b"ustar\0" {
            trim_tar_str(&block[345..500])?
        } else {
            String::new()
        };
        let mut name = if header_prefix.is_empty() {
            header_name
        } else {
            format!("{header_prefix}/{header_name}")
        };
        let mut linkname = trim_tar_str(&block[157..257])?;

        if let Some(long_name) = gnu_long_name.take() {
            name = long_name;
        }
        if let Some(long_link) = gnu_long_link.take() {
            linkname = long_link;
        }
        if let Some(p) = pax_next.get("path").or_else(|| pax_global.get("path")) {
            name = p.clone();
        }
        if let Some(l) = pax_next
            .get("linkpath")
            .or_else(|| pax_global.get("linkpath"))
        {
            linkname = l.clone();
        }
        pax_next.clear();

        let kind = match typeflag {
            b'0' | 0 => TarEntryKind::Regular,
            b'1' => TarEntryKind::Hardlink,
            b'2' => TarEntryKind::Symlink,
            b'3' => TarEntryKind::CharDevice,
            b'4' => TarEntryKind::BlockDevice,
            b'5' => TarEntryKind::Directory,
            b'6' => TarEntryKind::Fifo,
            other => TarEntryKind::Other(other),
        };

        members.push(TarMember {
            name,
            kind,
            linkname,
        });

        if padded_size > 0 {
            skip_exact(&mut reader, padded_size)?;
        }
    }

    Ok(members)
}

/// Reject traversal, escaping links, devices, and unexpected top-level entries.
pub fn validate_tar_members(members: &[TarMember], archive_root: &str) -> Result<(), String> {
    for member in members {
        let path = normalized_archive_path(&member.name, "")?;
        let first = path.split('/').next().unwrap_or("");
        if first != archive_root {
            return Err(format!(
                "archive member is outside locked root {archive_root:?}: {:?}",
                member.name
            ));
        }
        match member.kind {
            TarEntryKind::CharDevice | TarEntryKind::BlockDevice | TarEntryKind::Fifo => {
                return Err(format!(
                    "archive contains a special device entry: {:?}",
                    member.name
                ));
            }
            TarEntryKind::Symlink => {
                let base = posix_dirname(&path);
                let target = normalized_archive_path(&member.linkname, base)?;
                let target_first = target.split('/').next().unwrap_or("");
                if target_first != archive_root {
                    return Err(format!(
                        "archive symlink escapes locked root: {:?}",
                        member.name
                    ));
                }
            }
            TarEntryKind::Hardlink => {
                let target = normalized_archive_path(&member.linkname, "")?;
                let target_first = target.split('/').next().unwrap_or("");
                if target_first != archive_root {
                    return Err(format!(
                        "archive hard link escapes locked root: {:?}",
                        member.name
                    ));
                }
            }
            TarEntryKind::Regular | TarEntryKind::Directory => {}
            TarEntryKind::Other(flag) => {
                return Err(format!(
                    "archive contains unsupported entry type {flag:#x}: {:?}",
                    member.name
                ));
            }
        }
    }
    Ok(())
}

/// Parse and validate all members from an uncompressed tar stream.
pub fn validate_tar_stream<R: Read>(
    reader: R,
    archive_root: &str,
) -> Result<Vec<TarMember>, String> {
    let members = parse_tar_members(reader)?;
    validate_tar_members(&members, archive_root)?;
    Ok(members)
}

fn validate_xz_tar_archive(archive_path: &Path, archive_root: &str) -> Result<(), String> {
    let mut child = Command::new("xz")
        .args(["-dc"])
        .arg(archive_path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            format!(
                "failed to launch xz to inspect {}: {e}",
                archive_path.display()
            )
        })?;

    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("xz stdout pipe unavailable".to_string());
    };

    let parse_res = validate_tar_stream(stdout, archive_root);
    if parse_res.is_err() {
        let _ = child.kill();
    }
    let output = child
        .wait_with_output()
        .map_err(|e| format!("failed waiting for xz: {e}"))?;

    parse_res?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "xz decompression failed for {}: {}",
            archive_path.display(),
            stderr.trim()
        ));
    }
    Ok(())
}

/// Safely and atomically extract a locked single-root `.tar.xz` archive.
pub fn extract_locked_archive(
    artifact: &Artifact,
    archive_path: &Path,
    destination: &Path,
) -> Result<(), String> {
    let Some(archive_root) = artifact.archive_root.as_deref() else {
        return Err(format!(
            "artifact {} has no locked archive_root",
            artifact.id
        ));
    };

    if destination.exists() {
        let marker_path = destination.join(ARTIFACT_MARKER_NAME);
        let text = fs::read_to_string(&marker_path).map_err(|_| {
            format!(
                "existing extraction lacks valid provenance: {}",
                destination.display()
            )
        })?;
        let provenance: Value = serde_json::from_str(&text).map_err(|_| {
            format!(
                "existing extraction lacks valid provenance: {}",
                destination.display()
            )
        })?;
        if provenance.get("artifact_id").and_then(Value::as_str) == Some(artifact.id.as_str())
            && provenance.get("sha256").and_then(Value::as_str) == Some(artifact.sha256.as_str())
        {
            return Ok(());
        }
        return Err(format!(
            "existing extraction does not match the current lock: {}",
            destination.display()
        ));
    }

    let Some(parent) = destination.parent() else {
        return Err(format!(
            "destination has no parent directory: {}",
            destination.display()
        ));
    };
    fs::create_dir_all(parent)
        .map_err(|e| format!("cannot create parent directory {}: {e}", parent.display()))?;

    // Validate every member name, type, and link target BEFORE extracting anything.
    validate_xz_tar_archive(archive_path, archive_root)?;

    let dest_name = destination
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("extract");
    let temp_dir = parent.join(format!(
        ".{dest_name}.{}.{}",
        std::process::id(),
        next_temp_suffix()
    ));
    fs::create_dir(&temp_dir)
        .map_err(|e| format!("cannot create staging dir {}: {e}", temp_dir.display()))?;
    let _guard = TempDirGuard::new(temp_dir.clone());

    let mut tar_cmd = Command::new("tar");
    tar_cmd
        .arg("-xJf")
        .arg(archive_path)
        .arg("-C")
        .arg(&temp_dir);
    #[cfg(unix)]
    tar_cmd.arg("--no-same-owner");
    let output = tar_cmd
        .output()
        .map_err(|e| format!("failed to run tar for {}: {e}", archive_path.display()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "tar extraction failed for {}: {}",
            archive_path.display(),
            stderr.trim()
        ));
    }

    let extracted_root = temp_dir.join(archive_root);
    let root_meta = fs::symlink_metadata(&extracted_root)
        .map_err(|_| "archive did not produce its locked top-level directory".to_string())?;
    if !root_meta.file_type().is_dir() || root_meta.file_type().is_symlink() {
        return Err("archive did not produce its locked top-level directory".to_string());
    }

    let marker_data = json!({
        "artifact_id": artifact.id,
        "filename": artifact.filename,
        "schema": 1,
        "sha256": artifact.sha256,
    });
    let mut marker_text = serde_json::to_string_pretty(&marker_data)
        .map_err(|e| format!("cannot serialize artifact marker: {e}"))?;
    marker_text.push('\n');
    let mut marker_file = File::create(extracted_root.join(ARTIFACT_MARKER_NAME))
        .map_err(|e| format!("cannot write provenance marker: {e}"))?;
    marker_file
        .write_all(marker_text.as_bytes())
        .map_err(|e| format!("cannot write provenance marker: {e}"))?;
    let _ = marker_file.sync_all();

    fs::rename(&extracted_root, destination).map_err(|e| {
        format!(
            "cannot atomically place extracted archive at {}: {e}",
            destination.display()
        )
    })?;
    Ok(())
}

fn expand_tilde(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Some(home) = env::var_os("HOME").or_else(|| env::var_os("USERPROFILE")) {
            return PathBuf::from(home).join(rest);
        }
    } else if path == "~" {
        if let Some(home) = env::var_os("HOME").or_else(|| env::var_os("USERPROFILE")) {
            return PathBuf::from(home);
        }
    }
    PathBuf::from(path)
}

fn absolutize(path: &Path) -> Result<PathBuf, String> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(env::current_dir()
            .map_err(|e| format!("cannot read current directory: {e}"))?
            .join(path))
    }
}

/// Parse repeated `ARTIFACT_ID=DESTINATION` extraction arguments.
pub fn parse_extract_specs(values: &[String]) -> Result<BTreeMap<String, PathBuf>, String> {
    let mut result = BTreeMap::new();
    for value in values {
        let Some((artifact_id, destination)) = value.split_once('=') else {
            return Err(format!(
                "invalid --extract value {value:?}; expected ARTIFACT_ID=DESTINATION"
            ));
        };
        if artifact_id.is_empty() || destination.is_empty() {
            return Err(format!(
                "invalid --extract value {value:?}; expected ARTIFACT_ID=DESTINATION"
            ));
        }
        if result.contains_key(artifact_id) {
            return Err(format!("duplicate extraction request: {artifact_id}"));
        }
        let expanded = expand_tilde(destination);
        result.insert(artifact_id.to_string(), absolutize(&expanded)?);
    }
    Ok(result)
}

/// Exercise lock validation and archive traversal checks without networking.
pub fn self_check(
    root: &Path,
    default_lock_override: Option<&Path>,
    dev_lock_override: Option<&Path>,
) -> Result<(), String> {
    let default_lock_path = default_lock_override
        .map(Path::to_path_buf)
        .unwrap_or_else(|| root.join(DEFAULT_LOCK_REL));
    let loaded = load_lock(&default_lock_path)?;

    let expected_development_runtime = json!({
        "purpose": "development-bootstrap-only",
        "flavor": "official-blender-runtime",
        "blender_version": "5.2.2",
        "bundle_path": "tools/blender-5.2.2-linux-x64",
    });
    if loaded.data.get("runtime") != Some(&expected_development_runtime) {
        return Err("official Blender lock must remain development-bootstrap-only".to_string());
    }

    let expected_ids: BTreeSet<&str> = EXPECTED_LOCKS.iter().map(|(id, _, _)| *id).collect();
    let actual_ids: BTreeSet<&str> = loaded.by_id.keys().map(String::as_str).collect();
    if actual_ids != expected_ids {
        return Err(format!(
            "lock artifact ids differ from required set: {actual_ids:?}"
        ));
    }
    for (artifact_id, expected_url, expected_sha256) in EXPECTED_LOCKS {
        let Some(artifact) = loaded.by_id.get(artifact_id) else {
            return Err(format!("missing required artifact: {artifact_id}"));
        };
        if artifact.url != expected_url || artifact.sha256 != expected_sha256 {
            return Err(format!(
                "lock URL or SHA-256 changed for required artifact: {artifact_id}"
            ));
        }
    }
    for artifact_id in ["appimagetool", "appimage-runtime"] {
        let Some(artifact) = loaded.by_id.get(artifact_id) else {
            return Err(format!("missing required artifact: {artifact_id}"));
        };
        if artifact.allowed_redirect_hosts != ["release-assets.githubusercontent.com"] {
            return Err(format!("{artifact_id} redirect host policy changed"));
        }
    }

    let dev_lock_path = dev_lock_override
        .map(Path::to_path_buf)
        .unwrap_or_else(|| root.join(DEV_LOCK_REL));
    let dev_loaded = load_lock(&dev_lock_path)?;
    if dev_loaded.data.get("purpose").and_then(Value::as_str)
        != Some("development-native-inputs-only")
    {
        return Err("development native lock must stay development-only".to_string());
    }
    let expected_dev_ids: BTreeSet<&str> =
        EXPECTED_DEV_LOCKS.iter().map(|(id, _, _)| *id).collect();
    let actual_dev_ids: BTreeSet<&str> = dev_loaded.by_id.keys().map(String::as_str).collect();
    if actual_dev_ids != expected_dev_ids {
        return Err(format!("development lock ids differ: {actual_dev_ids:?}"));
    }
    for (artifact_id, expected_url, expected_sha256) in EXPECTED_DEV_LOCKS {
        let Some(artifact) = dev_loaded.by_id.get(artifact_id) else {
            return Err(format!("missing development artifact: {artifact_id}"));
        };
        if artifact.url != expected_url || artifact.sha256 != expected_sha256 {
            return Err(format!(
                "development lock URL or SHA-256 changed: {artifact_id}"
            ));
        }
    }

    if normalized_archive_path("root/bin/tool", "")? != "root/bin/tool" {
        return Err("self-check failed to normalize safe archive path".to_string());
    }
    for unsafe_path in [
        "../escape",
        "/absolute",
        "root/../../escape",
        "root\\escape",
    ] {
        if normalized_archive_path(unsafe_path, "").is_ok() {
            return Err(format!(
                "self-check accepted unsafe archive path: {unsafe_path:?}"
            ));
        }
    }
    Ok(())
}

/// Invoke `snapshot-package` binary for SDK source verification.
pub fn sdk_tool(root: &Path, action: &str, build: &Path, extra: &[&str]) -> Result<(), String> {
    let status = Command::new("cargo")
        .args(["run", "--offline", "--quiet", "--manifest-path"])
        .arg(root.join("native/source_tools/Cargo.toml"))
        .arg("--target-dir")
        .arg(root.join("artifacts/snapshot-packaging-target"))
        .args(["--bin", "snapshot-package", "--", action])
        .arg(build)
        .args(extra)
        .status()
        .map_err(|e| format!("SDK source verification failed: {e}"))?;
    if !status.success() {
        return Err(format!("SDK source verification failed (exit {status})"));
    }
    Ok(())
}

fn print_help() {
    println!(
        "Usage: narwhal-source-tools fetch-locked [OPTIONS] [ARTIFACT_IDS...]

Fetch immutable artifacts from a JSON lock and verify SHA-256 before use.

Options:
  --lock PATH               Artifact lock JSON (default: packaging/linux-x86_64.lock.json)
  --dev-lock PATH           Development lock JSON override (used with --self-check)
  --cache-dir PATH          Artifact cache directory (default: XDG cache outside repository)
  --offline                 Require already-cached verified artifacts
  --extract ID=DEST         Safely extract a selected locked tar.xz archive (repeatable)
  --sdk-source MODE         Required explicit SDK source when selecting rhino3dm (stock|snapshot)
  --sdk-build PATH          Local built SDK directory (wheel + build.json), never downloaded
  --sdk-legacy-evidence     Allow the exact pinned legacy build as packaging evidence only
  --self-check              Run local parser/security checks and exit
  -h, --help                Show this help"
    );
}

#[derive(Debug, Default)]
struct CliArgs {
    artifact_ids: Vec<String>,
    lock: Option<PathBuf>,
    dev_lock: Option<PathBuf>,
    cache_dir: Option<PathBuf>,
    offline: bool,
    extract: Vec<String>,
    sdk_source: Option<String>,
    sdk_build: Option<PathBuf>,
    sdk_legacy_evidence: bool,
    self_check: bool,
    help: bool,
}

fn parse_cli(args: &[String]) -> Result<CliArgs, String> {
    let mut parsed = CliArgs::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                parsed.help = true;
                return Ok(parsed);
            }
            "--lock" => {
                i += 1;
                let v = args.get(i).ok_or("--lock requires a path")?;
                parsed.lock = Some(PathBuf::from(v));
            }
            "--dev-lock" => {
                i += 1;
                let v = args.get(i).ok_or("--dev-lock requires a path")?;
                parsed.dev_lock = Some(PathBuf::from(v));
            }
            "--cache-dir" => {
                i += 1;
                let v = args.get(i).ok_or("--cache-dir requires a path")?;
                parsed.cache_dir = Some(expand_tilde(v));
            }
            "--offline" => parsed.offline = true,
            "--extract" => {
                i += 1;
                let v = args
                    .get(i)
                    .ok_or("--extract requires ARTIFACT_ID=DESTINATION")?;
                parsed.extract.push(v.clone());
            }
            "--sdk-source" => {
                i += 1;
                let v = args.get(i).ok_or("--sdk-source requires stock|snapshot")?;
                if v != "stock" && v != "snapshot" {
                    return Err(format!(
                        "invalid --sdk-source {v:?}; expected 'stock' or 'snapshot'"
                    ));
                }
                parsed.sdk_source = Some(v.clone());
            }
            "--sdk-build" => {
                i += 1;
                let v = args.get(i).ok_or("--sdk-build requires a path")?;
                parsed.sdk_build = Some(PathBuf::from(v));
            }
            "--sdk-legacy-evidence" => parsed.sdk_legacy_evidence = true,
            "--self-check" => parsed.self_check = true,
            flag if flag.starts_with('-') => {
                return Err(format!("unknown argument: {flag}"));
            }
            id => parsed.artifact_ids.push(id.to_string()),
        }
        i += 1;
    }
    Ok(parsed)
}

pub fn run_cli(args: &[String]) -> Result<(), String> {
    let cli = parse_cli(args)?;
    if cli.help {
        print_help();
        return Ok(());
    }
    let root = repo_root()?;
    if cli.self_check {
        self_check(&root, cli.lock.as_deref(), cli.dev_lock.as_deref())?;
        println!("fetch-locked self-check: OK");
        return Ok(());
    }

    let lock_path = cli.lock.unwrap_or_else(|| root.join(DEFAULT_LOCK_REL));
    let lock_path = absolutize(&lock_path)?;
    let loaded = load_lock(&lock_path)?;
    let extracts = parse_extract_specs(&cli.extract)?;

    let mut selected_ids = if cli.artifact_ids.is_empty() {
        loaded.order.clone()
    } else {
        cli.artifact_ids.clone()
    };

    let mut unknown = BTreeSet::new();
    for id in selected_ids.iter().chain(extracts.keys()) {
        if !loaded.by_id.contains_key(id) {
            unknown.insert(id.clone());
        }
    }
    if !unknown.is_empty() {
        let joined = unknown.into_iter().collect::<Vec<_>>().join(", ");
        return Err(format!("unknown artifact ids: {joined}"));
    }

    let mut seen = BTreeSet::new();
    let mut deduped = Vec::new();
    for id in selected_ids.drain(..).chain(extracts.keys().cloned()) {
        if seen.insert(id.clone()) {
            deduped.push(id);
        }
    }
    selected_ids = deduped;

    if selected_ids.iter().any(|id| id == "rhino3dm") && cli.sdk_source.is_none() {
        return Err(
            "rhino3dm requires explicit --sdk-source stock|snapshot; no implicit stock fallback"
                .to_string(),
        );
    }
    if cli.sdk_source.as_deref() == Some("snapshot") && cli.sdk_build.is_none() {
        return Err(
            "snapshot SDK requires --sdk-build containing the local wheel and receipt".to_string(),
        );
    }
    if cli.sdk_source.as_deref() != Some("snapshot")
        && (cli.sdk_build.is_some() || cli.sdk_legacy_evidence)
    {
        return Err("built SDK options require --sdk-source snapshot".to_string());
    }

    if cli.sdk_source.as_deref() == Some("snapshot") {
        let Some(sdk_build) = cli.sdk_build.as_deref() else {
            return Err(
                "snapshot SDK requires --sdk-build containing the local wheel and receipt"
                    .to_string(),
            );
        };
        let sdk_build = absolutize(sdk_build)?;
        let extra: Vec<&str> = if cli.sdk_legacy_evidence {
            vec!["--legacy-evidence"]
        } else {
            Vec::new()
        };
        sdk_tool(&root, "check", &sdk_build, &extra)?;
    }

    let cache_dir = match cli.cache_dir {
        Some(path) => absolutize(&path)?,
        None => default_cache_dir()?,
    };

    let mut fetched: BTreeMap<String, PathBuf> = BTreeMap::new();
    for artifact_id in &selected_ids {
        if artifact_id == "rhino3dm" && cli.sdk_source.as_deref() == Some("snapshot") {
            let pins_text = fs::read_to_string(root.join(SNAPSHOT_SDK_REL))
                .map_err(|e| format!("cannot read snapshot SDK pins: {e}"))?;
            let pins: Value = serde_json::from_str(&pins_text)
                .map_err(|e| format!("cannot parse snapshot SDK pins: {e}"))?;
            let wheel = pins
                .get("wheel")
                .and_then(Value::as_str)
                .ok_or("snapshot SDK pins missing wheel filename")?;
            let Some(sdk_build) = cli.sdk_build.as_deref() else {
                return Err("snapshot SDK requires --sdk-build".to_string());
            };
            let wheel_path = absolutize(sdk_build)?.join(wheel);
            println!("{artifact_id}={}", wheel_path.display());
            fetched.insert(artifact_id.clone(), wheel_path);
            continue;
        }
        let Some(artifact) = loaded.by_id.get(artifact_id) else {
            return Err(format!("unknown artifact id: {artifact_id}"));
        };
        let path = fetch_artifact(artifact, &cache_dir, cli.offline)?;
        if artifact_id == "rhino3dm" {
            sdk_tool(&root, "check-stock", &cache_dir, &[])?;
        }
        println!("{artifact_id}={}", path.display());
        fetched.insert(artifact_id.clone(), path);
    }

    for (artifact_id, destination) in &extracts {
        let Some(artifact) = loaded.by_id.get(artifact_id) else {
            return Err(format!("unknown artifact id: {artifact_id}"));
        };
        if artifact.kind != "tar.xz" {
            return Err(format!(
                "artifact {artifact_id} is not an extractable tar.xz archive"
            ));
        }
        let Some(archive_path) = fetched.get(artifact_id) else {
            return Err(format!("artifact {artifact_id} was not fetched"));
        };
        extract_locked_archive(artifact, archive_path, destination)?;
        println!("extracted {artifact_id} -> {}", destination.display());
    }

    Ok(())
}

pub fn main(args: &[String]) -> i32 {
    match run_cli(args) {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("fetch-locked: error: {err}");
            2
        }
    }
}
