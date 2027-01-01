#![cfg_attr(windows, windows_subsystem = "windows")]
mod child_process;
// The environment name is shared by every target; only Linux configures a bundled C++ runtime.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod cxx_runtime;
mod desktop;

mod launch;
mod launch_env;
#[cfg(target_os = "linux")]
mod linux_recovery;
mod native_paths;
mod native_stacking;
mod recent_previews;
mod shutdown_approval;
mod theme;

use eframe::egui::{self, Color32, RichText, Stroke, Vec2};
use reqwest::blocking::{Client, Response};
use reqwest::redirect::Policy;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const READY_MARKER: &str = "[narwhal3d] first presentation released (ui-ready)";
// MEASURED: final welcome.css refinement, not its superseded base rules.
const WINDOW_SIZE: [f32; 2] = [640.0, 470.0];
/// The right column's content box (`side_content` in the layout: 205 - 20 - 20 px wide,
/// from 27 px under the header to 66 px above the footer).
#[cfg_attr(not(test), allow(dead_code))]
const SIDEBAR_SIZE: [f32; 2] = [165.0, 468.0 - 60.0 - 66.0 - 58.0 - 27.0];
/// Space between the version panel and the Tips heading (was 23: the Tips line was cut off).
const TIPS_GAP: f32 = 10.0;
const MIN_VISIBLE_SECONDS: f32 = 1.8;
const FADE_SECONDS: f32 = 0.38;
const ATTENTION_GRACE_SECONDS: f32 = 0.75;
const EXIT_PENDING: i32 = i32::MIN;
const SUBMIT_DELAY: Duration = Duration::from_millis(50);
const RELEASES_API: &str =
    "https://api.github.com/repos/ContributionRich/Narwhal3D/releases?per_page=20";
const RELEASES_PAGE: &str = "https://github.com/ContributionRich/Narwhal3D/releases";
const UPDATE_USER_AGENT: &str = concat!(
    "Narwhal3D-Welcome/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/ContributionRich/Narwhal3D)"
);
const API_RESPONSE_LIMIT: u64 = 2 * 1024 * 1024;
const DOWNLOAD_LIMIT: u64 = 2 * 1024 * 1024 * 1024;
// An API answer must never be allowed to be as large as a package download.
const _: () = assert!(API_RESPONSE_LIMIT < DOWNLOAD_LIMIT);
// MEASURED: a 4 s connect timeout failed 3 of 6 release checks on an ordinary home
// connection (connects took up to 2.9 s); 10 s passed 8 of 8. The check runs on a
// background thread after first paint, so a longer wait never blocks the window.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(180);
use narwhal_startup::request::{Request, NEW_UNITS};

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    New,
    Recent,
    Open,
    About,
}

enum RuntimeEvent {
    Ready,
    StartupRejected(String),
    Exited(i32),
    Failed(String),
    /// A runtime stderr line that explains a failure (`runtime_diagnostic`).
    Diagnostic(String),
}

/// The text the user should see if the runtime dies: its own `narwhal-host: ...` error
/// line (the runtime's fatal-error form), else any non-log line. Bracketed log lines
/// (`[narwhal-host] ...`) are progress, not reasons.
fn runtime_diagnostic(line: &str) -> Option<String> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('[') {
        return None;
    }
    Some(
        line.strip_prefix("narwhal-host: ")
            .unwrap_or(line)
            .to_owned(),
    )
}

/// The welcome's status line for a runtime that exited before it was ready.
fn closed_during_startup(code: i32, diagnostic: Option<&str>) -> String {
    match diagnostic {
        Some(reason) => format!("Narwhal could not start: {reason}"),
        None => format!("Narwhal closed during startup (status {code})"),
    }
}

#[cfg_attr(not(test), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UpdatePlatform {
    LinuxX86_64,
    WindowsX86_64,
    WindowsPortableExe,
    /// Installed by `Narwhal_3D-<v>-Windows-x86_64-Setup.exe`. OURS: the welcome only
    /// reports a newer installer; it never runs one (the user downloads it). macOS has no
    /// update platform at all: macOS builds are updated manually from the release page.
    WindowsSetup,
}

impl UpdatePlatform {
    fn current() -> Option<Self> {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        return Some(Self::LinuxX86_64);
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        return Some(windows_update_platform(
            std::env::var("NARWHAL3D_PACKAGE_FORMAT").ok().as_deref(),
        ));
        #[allow(unreachable_code)]
        None
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
struct ReleaseAsset {
    name: String,
    browser_download_url: String,
    digest: Option<String>,
    size: u64,
}

#[derive(Clone, Debug, Deserialize)]
struct GithubRelease {
    tag_name: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    body: String,
    html_url: String,
    #[serde(default)]
    draft: bool,
    assets: Vec<ReleaseAsset>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct AvailableRelease {
    version: String,
    title: String,
    notes: String,
    page_url: String,
    asset: ReleaseAsset,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UpdateStatus {
    Idle,
    Checking,
    Unavailable,
    Unsafe,
    Current,
    Available,
    Updating,
}

impl UpdateStatus {
    fn label(self) -> &'static str {
        match self {
            Self::Idle => "Update status not checked",
            Self::Checking => "Checking for updates…",
            Self::Unavailable => "Update check unavailable",
            Self::Unsafe => "Unable to check securely",
            Self::Current => "You're up to date",
            Self::Available => "Update available",
            Self::Updating => "Preparing update…",
        }
    }

    fn shows_releases(self) -> bool {
        matches!(self, Self::Unavailable | Self::Unsafe | Self::Available)
    }
}

struct UpdateCheck {
    status: UpdateStatus,
    release: Option<AvailableRelease>,
}

enum UpdateEvent {
    #[cfg(target_os = "linux")]
    Recovered(Result<(Option<LinuxImage>, Option<String>), String>),
    #[cfg(target_os = "linux")]
    Completed(Result<Option<String>, String>),
    Checked(Result<UpdateCheck, String>),
    DownloadProgress(u64),
    Installed(Result<PreparedUpdate, String>),
}

struct LaunchConfig {
    runtime: PathBuf,
    /// `--native-host`: `runtime` is narwhal-host, not Blender + bootstrap (P-H9).
    native: bool,
    bootstrap: PathBuf,
    forwarded: Vec<std::ffi::OsString>,
    request: PathBuf,
}

struct PendingRequest {
    temporary: PathBuf,
    action: String,
    publish_after: Instant,
}

impl PendingRequest {
    fn prepare(
        request: &Path,
        action: &str,
        argument: Option<&str>,
        now: Instant,
    ) -> std::io::Result<Self> {
        // Refuse before creating anything: the bridge must never receive a request it
        // cannot carry out exactly.
        let payload = Request::parse(action, argument)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidInput, error))?
            .payload();
        let temporary = request.with_extension("tmp");
        let mut file = fs::File::create(&temporary)?;
        file.write_all(payload.as_bytes())?;
        file.sync_all()?;
        Ok(Self {
            temporary,
            action: action.to_owned(),
            publish_after: now + SUBMIT_DELAY,
        })
    }

    fn is_due(&self, now: Instant) -> bool {
        now >= self.publish_after
    }

    fn publish(self, request: &Path) -> std::io::Result<String> {
        replace_request(&self.temporary, request)?;
        Ok(self.action)
    }
}

struct WelcomeApp {
    /// The runtime's last explanatory stderr line (shown if it exits during startup).
    last_diagnostic: Option<String>,
    theme: theme::Theme,
    tab: Tab,
    recent: Vec<PathBuf>,
    previews: recent_previews::RecentPreviews,
    request: PathBuf,
    events: Receiver<RuntimeEvent>,
    sender: Sender<RuntimeEvent>,
    update_events: Receiver<UpdateEvent>,
    update_sender: Sender<UpdateEvent>,
    launch: Option<LaunchConfig>,
    pending_request: Option<PendingRequest>,
    native_window: Option<native_stacking::NativeWindowId>,
    cancel_child: Arc<AtomicBool>,
    exit_code: Arc<AtomicI32>,
    started: Instant,
    first_paint: Option<Instant>,
    lifetime: WelcomeLifetime,
    hidden: bool,
    ready: bool,
    child_exited: bool,
    status: String,
    current_version: Option<String>,
    /// The "Installed version" line ([`build_identity`]).
    installed: Option<String>,
    update_check_started: bool,
    update_busy: bool,
    update_status: UpdateStatus,
    available_release: Option<AvailableRelease>,
    update_message: Option<String>,
    /// The [`Self::update_message`] that only explains why no update check runs (no
    /// installed version, a platform without updates): shown, but it never holds the
    /// welcome open the way a pending update or an error does.
    update_note: Option<String>,
    restart_ready: bool,
    #[cfg(target_os = "linux")]
    pending_image: Option<LinuxImage>,
    #[cfg(target_os = "linux")]
    recovery_pending: bool,
    restart_requested: bool,
    pending_restart: Option<Instant>,
    logo: egui::TextureHandle,
}

fn data_dir() -> PathBuf {
    if let Some(path) = std::env::var_os("NARWHAL3D_DATA_DIR") {
        return PathBuf::from(path);
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".local").join("share").join("narwhal3d")
}

fn request_path() -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "narwhal3d-welcome-{}-{stamp}.request",
        std::process::id()
    ))
}

fn parse_args_from(
    args: impl IntoIterator<Item = std::ffi::OsString>,
) -> Result<LaunchConfig, String> {
    let mut args = args.into_iter();
    let mut runtime = None;
    let mut bootstrap = None;
    let mut native = false;
    let mut forwarded = Vec::new();
    while let Some(arg) = args.next() {
        // Document arguments keep their exact OS bytes; only our own flags must be text.
        match arg.to_str() {
            Some("--runtime") => runtime = args.next().map(PathBuf::from),
            Some("--bootstrap") => bootstrap = args.next().map(PathBuf::from),
            Some("--native-host") => native = true,
            Some("--") => {
                forwarded.extend(args);
                break;
            }
            _ => {
                return Err(format!(
                    "unknown welcome argument: {}",
                    arg.to_string_lossy()
                ))
            }
        }
    }
    let bootstrap = match (native, bootstrap) {
        (true, None) => PathBuf::new(),
        (true, Some(_)) => return Err("--native-host takes no --bootstrap".into()),
        (false, b) => b.ok_or("--bootstrap is required")?,
    };
    Ok(LaunchConfig {
        runtime: runtime.ok_or("--runtime is required")?,
        native,
        bootstrap,
        forwarded,
        request: request_path(),
    })
}

fn parse_args() -> Result<LaunchConfig, String> {
    parse_args_from(std::env::args_os().skip(1))
}

fn recent_files_from(path: &Path) -> Vec<PathBuf> {
    narwhal_startup::recent_files::read_welcome_recent(path)
}

fn recent_files() -> Vec<PathBuf> {
    recent_files_from(&data_dir().join("recent.json"))
}

fn replace_request(temporary: &Path, request: &Path) -> std::io::Result<()> {
    // Unix rename replaces atomically. Windows rename refuses an existing destination, so remove
    // it first; the Python consumer treats that brief missing-path claim race as retryable.
    #[cfg(target_os = "windows")]
    match fs::remove_file(request) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    fs::rename(temporary, request)
}

fn is_ready_line(line: &str) -> bool {
    line == READY_MARKER
}

#[derive(Default)]
struct RuntimeReadiness {
    watchdog_presented: bool,
    continuous_metal: bool,
    layout_complete: bool,
    announced: bool,
}

impl RuntimeReadiness {
    fn observe(&mut self, line: &str) -> bool {
        self.watchdog_presented |= line == "[narwhal3d] first presentation released (watchdog)";
        self.layout_complete |= line == "[narwhal3d] layout presentation ready";
        self.continuous_metal |= line == "[narwhal3d] continuous presentation backend: METAL";
        // Metal does not withhold swap-buffer release and therefore never emits
        // OpenGL's release marker. Require actual backend identification AND layout.
        let ready = is_ready_line(line)
            || ((self.watchdog_presented || self.continuous_metal) && self.layout_complete);
        if ready && !self.announced {
            self.announced = true;
            true
        } else {
            false
        }
    }
}

fn progress_state(ready: bool, elapsed: Duration) -> (f32, bool) {
    if ready {
        (1.0, false)
    } else {
        (((elapsed.as_secs_f32() * 0.55) % 1.0).max(0.04), true)
    }
}

fn parse_version(value: &str) -> Option<[u64; 3]> {
    let value = value.trim().trim_start_matches(['v', 'V']);
    let core = value.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let version = [
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    ];
    (parts.next().is_none() && version[0] == 0 && matches!(version[1], 4 | 5)).then_some(version)
}

fn current_version() -> Result<String, String> {
    match std::env::var("NARWHAL3D_VERSION") {
        Ok(version) if parse_version(&version).is_some() => Ok(version),
        Ok(_) => Err("NARWHAL3D_VERSION must be a 0.4.x or 0.5.x version".to_owned()),
        Err(std::env::VarError::NotPresent) if cfg!(debug_assertions) => {
            Ok(env!("CARGO_PKG_VERSION").to_owned())
        }
        Err(std::env::VarError::NotPresent) => {
            Err("release launcher did not provide NARWHAL3D_VERSION".to_owned())
        }
        Err(std::env::VarError::NotUnicode(_)) => {
            Err("NARWHAL3D_VERSION is not valid Unicode".to_owned())
        }
    }
}

/// The installed build as the "Installed version" line shows it, read from files only,
/// exactly as today's app names its build (narwhal3d/ui.py `_build_identity`, MEASURED):
/// a packaged release reads the version and source revision stamped into its release
/// manifest; a source checkout reads `.git/HEAD` ("<8 hex> (source checkout)"); otherwise
/// the launcher's `NARWHAL3D_VERSION`. `None` only when none of these exist.
fn build_identity(root: Option<&Path>, env_version: Option<&str>) -> Option<String> {
    if let Some(root) = root {
        let manifests = [
            root.join("packaging").join("release-manifest.json"),
            root.join("windows-release-manifest.json"),
            root.parent()
                .map(|p| p.join("windows-release-manifest.json"))
                .unwrap_or_default(),
        ];
        for manifest in manifests {
            let Ok(text) = fs::read_to_string(&manifest) else {
                continue;
            };
            let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
                continue;
            };
            let identity = &value["identity"];
            let version = identity["version"]
                .as_str()
                .filter(|v| !v.is_empty())
                .or(env_version)
                .unwrap_or("?");
            let revision: String = match &identity["source_revision"] {
                serde_json::Value::String(r) => r.chars().take(8).collect(),
                serde_json::Value::Null => String::new(),
                other => other.to_string().chars().take(8).collect(),
            };
            return Some(format!("{version} {revision}").trim().to_owned());
        }
        if let Some(head) = checkout_head(&root.join(".git"), root) {
            let short: String = head.chars().take(8).collect();
            return Some(format!("{short} (source checkout)"));
        }
    }
    env_version.map(str::to_owned)
}

/// The commit id of a source checkout's HEAD, resolved from files (no `git` program,
/// owner rule 2026-12-14), as today's `_checkout_head` does: worktree `gitdir:` files,
/// loose refs in the worktree or common dir, then `packed-refs`.
fn checkout_head(git: &Path, root: &Path) -> Option<String> {
    let git = if git.is_file() {
        let text = fs::read_to_string(git).ok()?;
        root.join(text.split_once("gitdir:")?.1.trim())
    } else {
        git.to_path_buf()
    };
    let head = fs::read_to_string(git.join("HEAD")).ok()?;
    let head = head.trim();
    let Some(reference) = head.strip_prefix("ref:") else {
        return (!head.is_empty()).then(|| head.to_owned());
    };
    let reference = reference.trim();
    let common = fs::read_to_string(git.join("commondir"))
        .map(|c| git.join(c.trim()))
        .unwrap_or_else(|_| git.clone());
    for base in [&git, &common] {
        if let Ok(id) = fs::read_to_string(base.join(reference)) {
            return Some(id.trim().to_owned());
        }
    }
    let packed = fs::read_to_string(common.join("packed-refs")).ok()?;
    packed
        .lines()
        .find(|line| line.trim_end().ends_with(&format!(" {reference}")))
        .and_then(|line| line.split(' ').next())
        .map(str::to_owned)
}

/// The application root a launch belongs to: the nearest ancestor of the welcome
/// executable (then of the runtime) holding a release manifest or a `.git`.
fn application_root(runtime: &Path) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok();
    application_root_from([exe.as_deref(), Some(runtime)])
}

/// The first ancestor (6 levels) of `paths` that is a checkout or a packaged release. A
/// macOS app keeps its manifest in `Contents/Resources/packaging` (sealed by the bundle
/// signature), so for `Contents` the root is `Contents/Resources`.
/// MEASURED (0.5.0 DMG, macOS 14 VM): without it the welcome said "Not provided".
fn application_root_from<'a>(paths: impl IntoIterator<Item = Option<&'a Path>>) -> Option<PathBuf> {
    let found = paths
        .into_iter()
        .flatten()
        .flat_map(|p| p.ancestors().skip(1).take(6))
        .map(|dir| {
            let resources = dir.join("Resources");
            if resources
                .join("packaging")
                .join("release-manifest.json")
                .is_file()
            {
                resources
            } else {
                dir.to_path_buf()
            }
        })
        .find(|dir| {
            dir.join(".git").exists()
                || dir
                    .join("packaging")
                    .join("release-manifest.json")
                    .is_file()
                || dir.join("windows-release-manifest.json").is_file()
        });
    found
}

fn parse_sha256(value: &str) -> Option<[u8; 32]> {
    let hex = value.strip_prefix("sha256:")?;
    if hex.len() != 64 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let mut result = [0_u8; 32];
    for (index, slot) in result.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16).ok()?;
    }
    Some(result)
}

fn digest_matches(actual: &[u8; 32], expected: &[u8; 32]) -> bool {
    actual == expected
}

// Windows-only (and its tests): the Linux build has no package-format choice to make.
#[cfg(any(target_os = "windows", test))]
fn windows_update_platform(format: Option<&str>) -> UpdatePlatform {
    if format == Some("windows-portable-exe") {
        UpdatePlatform::WindowsPortableExe
    } else if format == Some("windows-setup") {
        UpdatePlatform::WindowsSetup
    } else {
        UpdatePlatform::WindowsX86_64
    }
}

#[cfg(any(target_os = "windows", test))]
fn validate_windows_update_format(format: Option<&str>) -> Result<(), String> {
    if format == Some("windows-portable-exe") {
        return Err("The ZIP updater cannot update a single-EXE package. The verified runtime cache was not modified.".to_owned());
    }
    if format == Some("windows-setup") {
        return Err("Installed copies are updated by downloading the new Setup.exe from the release page. Nothing was changed.".to_owned());
    }
    Ok(())
}

fn asset_matches_platform(name: &str, platform: UpdatePlatform) -> bool {
    let name = name.to_ascii_lowercase();
    match platform {
        UpdatePlatform::LinuxX86_64 => {
            name.ends_with("-x86_64.appimage") && name.starts_with("narwhal_3d-")
        }
        UpdatePlatform::WindowsX86_64 => {
            name.ends_with("-windows-x86_64.zip") && name.starts_with("narwhal_3d-")
        }
        UpdatePlatform::WindowsPortableExe => {
            name.ends_with("-windows-x86_64.exe") && name.starts_with("narwhal_3d-")
        }
        UpdatePlatform::WindowsSetup => {
            name.ends_with("-windows-x86_64-setup.exe") && name.starts_with("narwhal_3d-")
        }
    }
}

fn concise_text(value: &str, fallback: &str, limit: usize) -> String {
    let joined = value.split_whitespace().collect::<Vec<_>>().join(" ");
    let source = if joined.is_empty() { fallback } else { &joined };
    let mut result: String = source.chars().take(limit).collect();
    if source.chars().count() > limit {
        result.push('…');
    }
    result
}

fn release_page_url(value: &str) -> String {
    if value.starts_with("https://github.com/ContributionRich/Narwhal3D/releases/") {
        value.to_owned()
    } else {
        RELEASES_PAGE.to_owned()
    }
}

fn select_release(
    releases: &[GithubRelease],
    current: &str,
    platform: UpdatePlatform,
) -> Option<AvailableRelease> {
    let current = parse_version(current)?;
    releases
        .iter()
        .filter(|release| !release.draft)
        .filter_map(|release| {
            let version = parse_version(&release.tag_name)?;
            if version <= current {
                return None;
            }
            let asset = release.assets.iter().find(|asset| {
                asset_matches_platform(&asset.name, platform)
                    && asset.size > 0
                    && asset.size <= DOWNLOAD_LIMIT
                    && asset.digest.as_deref().and_then(parse_sha256).is_some()
            })?;
            Some((
                version,
                AvailableRelease {
                    version: release.tag_name.trim_start_matches(['v', 'V']).to_owned(),
                    title: concise_text(&release.name, &release.tag_name, 72),
                    notes: concise_text(&release.body, "See the release page for details.", 220),
                    page_url: release_page_url(&release.html_url),
                    asset: asset.clone(),
                },
            ))
        })
        .max_by_key(|(version, _)| *version)
        .map(|(_, release)| release)
}

fn read_limited(mut reader: impl Read, limit: u64) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    reader
        .by_ref()
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("could not read response: {error}"))?;
    if bytes.len() as u64 > limit {
        return Err(format!("response exceeds {limit} bytes"));
    }
    Ok(bytes)
}

fn trusted_production_host(host: Option<&str>) -> bool {
    matches!(
        host,
        Some("api.github.com")
            | Some("github.com")
            | Some("objects.githubusercontent.com")
            | Some("release-assets.githubusercontent.com")
    )
}

fn http_client(timeout: Duration, allow_insecure_override: bool) -> Result<Client, String> {
    let redirect = Policy::custom(move |attempt| {
        if attempt.previous().len() >= 5 {
            return attempt.stop();
        }
        if !allow_insecure_override
            && (attempt.url().scheme() != "https"
                || !trusted_production_host(attempt.url().host_str()))
        {
            return attempt.stop();
        }
        attempt.follow()
    });
    Client::builder()
        .user_agent(UPDATE_USER_AGENT)
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(timeout)
        .redirect(redirect)
        .build()
        .map_err(|error| format!("could not configure secure HTTP: {error}"))
}

// reqwest's top-level message ("error sending request") hides the cause; name every
// source (DNS, TLS, timeout) so a failed release check can be diagnosed from the log.
fn error_chain(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}

fn releases_api() -> (String, bool) {
    if cfg!(debug_assertions) {
        if let Ok(value) = std::env::var("NARWHAL3D_RELEASES_API") {
            if !value.trim().is_empty() {
                return (value, true);
            }
        }
    }
    (RELEASES_API.to_owned(), false)
}

// OURS: distinguish a successful comparison from an empty/unsupported/unsafe feed.
// Never offer an older usable asset when the newest release cannot be verified.
fn classify_update(
    releases: &[GithubRelease],
    current: &str,
    platform: UpdatePlatform,
    overridden: bool,
) -> UpdateCheck {
    let outcome = |status| UpdateCheck {
        status,
        release: None,
    };
    let Some(installed) = parse_version(current) else {
        return outcome(UpdateStatus::Unavailable);
    };
    let published: Vec<_> = releases.iter().filter(|release| !release.draft).collect();
    if published
        .iter()
        .any(|release| parse_version(&release.tag_name).is_none())
    {
        return outcome(UpdateStatus::Unavailable);
    }
    let Some(latest) = published
        .into_iter()
        .max_by_key(|release| parse_version(&release.tag_name))
    else {
        return outcome(UpdateStatus::Unavailable);
    };
    if parse_version(&latest.tag_name).is_some_and(|version| version <= installed) {
        return outcome(UpdateStatus::Current);
    }
    if !latest
        .assets
        .iter()
        .any(|asset| asset_matches_platform(&asset.name, platform))
    {
        return outcome(UpdateStatus::Unavailable);
    }
    match select_release(std::slice::from_ref(latest), current, platform) {
        Some(release) if trusted_asset_url(&release.asset.browser_download_url, overridden) => {
            UpdateCheck {
                status: UpdateStatus::Available,
                release: Some(release),
            }
        }
        _ => outcome(UpdateStatus::Unsafe),
    }
}

fn check_for_update(current: &str, platform: UpdatePlatform) -> Result<UpdateCheck, String> {
    let (api, overridden) = releases_api();
    let client = http_client(REQUEST_TIMEOUT, overridden)?;
    let response = client
        .get(&api)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .send()
        .map_err(|error| format!("release check failed: {}", error_chain(&error)))?;
    if !response.status().is_success() {
        return Err(format!("release service returned {}", response.status()));
    }
    if response
        .content_length()
        .is_some_and(|size| size > API_RESPONSE_LIMIT)
    {
        return Err("release response is too large".to_owned());
    }
    let bytes = read_limited(response, API_RESPONSE_LIMIT)?;
    let releases: Vec<GithubRelease> = serde_json::from_slice(&bytes)
        .map_err(|error| format!("invalid release response: {error}"))?;
    Ok(classify_update(&releases, current, platform, overridden))
}

fn trusted_asset_url(value: &str, overridden: bool) -> bool {
    let Ok(url) = reqwest::Url::parse(value) else {
        return false;
    };
    if overridden {
        return matches!(url.scheme(), "http" | "https");
    }
    url.scheme() == "https"
        && matches!(
            url.host_str(),
            Some("github.com")
                | Some("objects.githubusercontent.com")
                | Some("release-assets.githubusercontent.com")
        )
}

fn unique_stamp() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

fn write_new_download(
    destination: &Path,
    write: impl FnOnce(&mut fs::File) -> Result<(), String>,
) -> Result<(), String> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)
        .map_err(|error| format!("could not create update file: {error}"))?;
    let result = write(&mut file);
    drop(file);
    if result.is_err() {
        let _ = fs::remove_file(destination);
    }
    result
}

fn download_verified(
    asset: &ReleaseAsset,
    destination: &Path,
    progress: &dyn Fn(u64),
) -> Result<(), String> {
    let (_, overridden) = releases_api();
    if !trusted_asset_url(&asset.browser_download_url, overridden) {
        return Err("release asset URL is not trusted".to_owned());
    }
    if asset.size == 0 || asset.size > DOWNLOAD_LIMIT {
        return Err("release asset size is outside the safe limit".to_owned());
    }
    let expected = asset
        .digest
        .as_deref()
        .and_then(parse_sha256)
        .ok_or("release asset has no valid GitHub sha256 digest")?;
    let client = http_client(DOWNLOAD_TIMEOUT, overridden)?;
    write_new_download(destination, |file| {
        let mut response: Response = client
            .get(&asset.browser_download_url)
            .header("Accept", "application/octet-stream")
            .send()
            .map_err(|error| format!("download failed: {error}"))?;
        if !response.status().is_success() {
            return Err(format!("asset service returned {}", response.status()));
        }
        if response
            .content_length()
            .is_some_and(|size| size > DOWNLOAD_LIMIT || size != asset.size)
        {
            return Err("asset length does not match the signed release metadata".to_owned());
        }
        let mut hasher = Sha256::new();
        let mut total = 0_u64;
        let mut reported = 0;
        let mut buffer = [0_u8; 64 * 1024];
        loop {
            let count = response
                .read(&mut buffer)
                .map_err(|error| format!("download read failed: {error}"))?;
            if count == 0 {
                break;
            }
            total = total
                .checked_add(count as u64)
                .ok_or("download size overflow")?;
            if total > DOWNLOAD_LIMIT || total > asset.size {
                return Err("download exceeded its declared size".to_owned());
            }
            hasher.update(&buffer[..count]);
            file.write_all(&buffer[..count])
                .map_err(|error| format!("could not write update: {error}"))?;
            let percent = total * 100 / asset.size;
            if percent > reported {
                reported = percent;
                progress(percent);
            }
        }
        if total != asset.size {
            return Err("download was truncated".to_owned());
        }
        let actual: [u8; 32] = hasher.finalize().into();
        if !digest_matches(&actual, &expected) {
            return Err("download sha256 does not match GitHub's asset digest".to_owned());
        }
        file.sync_all()
            .map_err(|error| format!("could not sync verified update: {error}"))?;
        Ok(())
    })
}

fn safe_absolute_path(path: &Path) -> bool {
    path.is_absolute()
        && !path
            .as_os_str()
            .to_string_lossy()
            .chars()
            .any(char::is_control)
}

#[cfg(target_os = "linux")]
fn publish_linux_image(
    target: &Path,
    staged: &Path,
    backup: &Path,
    original: &fs::Metadata,
) -> Result<(), String> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let same_image = |path: &Path| {
        fs::symlink_metadata(path).is_ok_and(|current| {
            current.is_file()
                && current.dev() == original.dev()
                && current.ino() == original.ino()
                && current.uid() == original.uid()
                && current.mode() == original.mode()
                && current.len() == original.len()
                && current.mtime() == original.mtime()
                && current.mtime_nsec() == original.mtime_nsec()
        })
    };
    if !same_image(target) {
        return Err("AppImage changed while downloading; no replacement was made".into());
    }
    let staged_metadata = fs::symlink_metadata(staged)
        .map_err(|error| format!("cannot inspect staged image: {error}"))?;
    if !staged_metadata.is_file()
        || staged_metadata.uid() != original.uid()
        || staged_metadata.nlink() != 1
    {
        return Err("staged image must be an owned regular file with no other links".into());
    }
    let directory = fs::File::open(target.parent().ok_or("AppImage has no parent")?)
        .map_err(|error| format!("could not open AppImage directory: {error}"))?;
    fs::set_permissions(staged, fs::Permissions::from_mode(original.mode() & 0o777))
        .and_then(|_| fs::File::open(staged)?.sync_all())
        .map_err(|error| format!("could not preserve and sync executable permissions: {error}"))?;
    fs::File::open(target)
        .and_then(|file| file.sync_all())
        .map_err(|error| format!("could not sync previous image bytes: {error}"))?;
    if !same_image(backup) {
        fs::hard_link(target, backup)
            .map_err(|error| format!("could not retain the previous AppImage: {error}"))?;
    }
    directory
        .sync_all()
        .map_err(|error| format!("could not sync the AppImage backup: {error}"))?;
    if !same_image(backup)
        || !same_image(target)
        || !fs::symlink_metadata(staged).is_ok_and(|m| {
            m.is_file()
                && m.dev() == staged_metadata.dev()
                && m.ino() == staged_metadata.ino()
                && m.uid() == original.uid()
                && m.nlink() == 1
        })
    {
        return Err("AppImage changed before publication; no replacement was made".into());
    }
    fs::rename(staged, target)
        .map_err(|error| format!("could not atomically replace current AppImage: {error}"))?;
    directory.sync_all().map_err(|error| {
        format!(
            "AppImage replaced, but directory sync failed: {error}; previous image retained at {}",
            backup.display()
        )
    })
}

struct PreparedUpdate {
    message: String,
    #[cfg(target_os = "linux")]
    image: LinuxImage,
}

#[cfg(target_os = "linux")]
struct LinuxImage {
    target: PathBuf,
    staged: PathBuf,
    backup: PathBuf,
    original: fs::Metadata,
    expected: [u8; 32],
    version: String,
}

#[cfg(target_os = "linux")]
impl LinuxImage {
    fn apply(&self) -> Result<(), String> {
        let _reservation = linux_recovery::lock_for_apply(self)?;
        let mut file = fs::File::open(&self.staged).map_err(|e| e.to_string())?;
        let mut hash = Sha256::new();
        let size = std::io::copy(&mut (&mut file).take(DOWNLOAD_LIMIT + 1), &mut hash)
            .map_err(|e| e.to_string())?;
        if size > DOWNLOAD_LIMIT || !digest_matches(&hash.finalize().into(), &self.expected) {
            return Err("staged AppImage changed; download it again".into());
        }
        publish_linux_image(&self.target, &self.staged, &self.backup, &self.original)
    }
}

#[cfg(target_os = "linux")]
fn install_linux(
    release: &AvailableRelease,
    progress: &dyn Fn(u64),
) -> Result<PreparedUpdate, String> {
    let raw_target = std::env::var_os("APPIMAGE")
        .or_else(|| std::env::var_os("NARWHAL3D_PACKAGE_PATH"))
        .ok_or("cannot locate the current AppImage; use the release page")?;
    let target = PathBuf::from(raw_target);
    if !safe_absolute_path(&target) {
        return Err("current AppImage path is not a safe absolute path".to_owned());
    }
    let metadata = fs::symlink_metadata(&target)
        .map_err(|error| format!("cannot inspect current AppImage: {error}"))?;
    if !metadata.file_type().is_file() || metadata.file_type().is_symlink() {
        return Err("current AppImage must be a regular non-symlink file".to_owned());
    }
    let parent = target
        .parent()
        .ok_or("current AppImage has no parent directory")?;
    let stamp = format!("{}-{}", std::process::id(), unique_stamp());
    let staged = parent.join(format!(".narwhal3d-update-{stamp}.AppImage"));
    let backup = parent.join(format!("Narwhal3D-previous-{stamp}.AppImage"));
    download_verified(&release.asset, &staged, progress)?;
    let image = LinuxImage {
        version: release.version.clone(),
        target,
        staged,
        backup,
        original: metadata,
        expected: release
            .asset
            .digest
            .as_deref()
            .and_then(parse_sha256)
            .ok_or("missing verified digest")?,
    };
    linux_recovery::Journal::create(&image)?;
    Ok(PreparedUpdate {
        message: format!(
            "Version {} is verified and ready to install.",
            release.version
        ),
        image,
    })
}

#[cfg(any(test, target_os = "windows"))]
const WINDOWS_UPDATER_SCRIPT: &str = r#"param(
    [Parameter(Mandatory=$true)][string]$Archive,
    [Parameter(Mandatory=$true)][string]$Target,
    [Parameter(Mandatory=$true)][string]$Staging,
    [Parameter(Mandatory=$true)][string]$Backup,
    [Parameter(Mandatory=$true)][int]$WelcomePid
)
$ErrorActionPreference = 'Stop'
try { Wait-Process -Id $WelcomePid -ErrorAction SilentlyContinue } catch {}
Remove-Item -LiteralPath $Staging -Recurse -Force -ErrorAction SilentlyContinue
Remove-Item -LiteralPath $Backup -Recurse -Force -ErrorAction SilentlyContinue

# Validate the central directory before Expand-Archive sees any path. The asset
# digest authenticates bytes; these checks additionally confine extraction to
# one ordinary portable-package tree under our staging directory.
Add-Type -AssemblyName System.IO.Compression.FileSystem
$Zip = [System.IO.Compression.ZipFile]::OpenRead($Archive)
try {
    $Seen = New-Object 'System.Collections.Generic.HashSet[string]' ([System.StringComparer]::OrdinalIgnoreCase)
    $Root = $null
    [uint64]$ExpandedBytes = 0
    [int]$EntryCount = 0
    foreach ($Entry in $Zip.Entries) {
        $Name = $Entry.FullName
        $EntryCount++
        if ($EntryCount -gt 200000) { throw 'Update ZIP contains too many entries.' }
        if ([string]::IsNullOrWhiteSpace($Name) -or $Name.Contains('\') -or
            $Name.StartsWith('/') -or $Name -match '^[A-Za-z]:' -or $Name -match '[\x00-\x1f]') {
            throw "Unsafe update ZIP path: $Name"
        }
        $Parts = @($Name.Split('/') | Where-Object { $_ -ne '' })
        if ($Parts.Count -eq 0) { throw "Unsafe update ZIP path: $Name" }
        foreach ($Part in $Parts) {
            if ($Part -eq '.' -or $Part -eq '..' -or $Part.EndsWith('.') -or $Part.EndsWith(' ') -or $Part.Contains(':')) {
                throw "Unsafe update ZIP path: $Name"
            }
        }
        if ($null -eq $Root) { $Root = $Parts[0] }
        if ($Parts[0] -cne $Root) { throw 'Update ZIP must contain one package directory.' }
        if (-not $Seen.Add($Name.TrimEnd('/'))) { throw "Duplicate update ZIP path: $Name" }
        $UnixType = ($Entry.ExternalAttributes -shr 16) -band 0xF000
        if ($UnixType -ne 0 -and $UnixType -ne 0x4000 -and $UnixType -ne 0x8000) {
            throw "Update ZIP contains a link or special file: $Name"
        }
        $ExpandedBytes += [uint64]$Entry.Length
        if ($ExpandedBytes -gt 8589934592) { throw 'Update ZIP expands beyond the safe limit.' }
        $Candidate = [System.IO.Path]::GetFullPath((Join-Path $Staging $Name))
        $StagePrefix = [System.IO.Path]::GetFullPath($Staging).TrimEnd('\') + '\'
        if (-not $Candidate.StartsWith($StagePrefix, [System.StringComparison]::OrdinalIgnoreCase)) {
            throw "Update ZIP escapes its staging directory: $Name"
        }
    }
    if ($EntryCount -eq 0 -or [string]::IsNullOrWhiteSpace($Root)) { throw 'Update ZIP is empty.' }
    if (-not $Seen.Contains(($Root + '/Narwhal3D.exe'))) { throw 'Update package is missing Narwhal3D.exe.' }
    if (-not ($Seen | Where-Object { $_.StartsWith(($Root + '/app/'), [System.StringComparison]::OrdinalIgnoreCase) })) {
        throw 'Update package is missing its app directory.'
    }
} finally {
    $Zip.Dispose()
}
Expand-Archive -LiteralPath $Archive -DestinationPath $Staging
$Entries = @(Get-ChildItem -LiteralPath $Staging -Force)
if ($Entries.Count -ne 1 -or -not $Entries[0].PSIsContainer) { throw 'Update ZIP must contain one package directory.' }
$NewRoot = $Entries[0].FullName
if (@(Get-ChildItem -LiteralPath $NewRoot -Recurse -Force -Attributes ReparsePoint).Count -ne 0) { throw 'Update package contains a reparse point.' }
if (-not (Test-Path -LiteralPath (Join-Path $NewRoot 'Narwhal3D.exe') -PathType Leaf)) { throw 'Update package is missing Narwhal3D.exe.' }
Move-Item -LiteralPath $Target -Destination $Backup
try {
    Move-Item -LiteralPath $NewRoot -Destination $Target
    Remove-Item -LiteralPath $Backup -Recurse -Force
    Remove-Item -LiteralPath $Staging -Recurse -Force
    Remove-Item -LiteralPath $Archive -Force
} catch {
    if (-not (Test-Path -LiteralPath $Target) -and (Test-Path -LiteralPath $Backup)) {
        Move-Item -LiteralPath $Backup -Destination $Target
    }
    throw
}
"#;

#[cfg(any(test, target_os = "windows"))]
fn validate_windows_update_paths(paths: [&Path; 4]) -> Result<(), String> {
    if paths.iter().any(|path| !safe_absolute_path(path)) {
        return Err("Windows updater paths must be safe absolute paths".to_owned());
    }
    for left in 0..paths.len() {
        for right in left + 1..paths.len() {
            if paths[left] == paths[right] {
                return Err("Windows updater paths must be distinct".to_owned());
            }
        }
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn windows_package_root() -> Result<PathBuf, String> {
    if let Some(root) = std::env::var_os("NARWHAL3D_PACKAGE_PATH") {
        return Ok(PathBuf::from(root));
    }
    let executable = std::env::current_exe()
        .map_err(|error| format!("cannot locate welcome executable: {error}"))?;
    executable
        .ancestors()
        .nth(5)
        .map(Path::to_path_buf)
        .ok_or_else(|| "welcome executable is not inside a portable package".to_owned())
}

#[cfg(target_os = "windows")]
fn schedule_windows_update(
    release: &AvailableRelease,
    progress: &dyn Fn(u64),
) -> Result<String, String> {
    use std::os::windows::process::CommandExt;

    validate_windows_update_format(std::env::var("NARWHAL3D_PACKAGE_FORMAT").ok().as_deref())?;
    let target = windows_package_root()?;
    if !target.join("Narwhal3D.exe").is_file() || !target.join("app").is_dir() {
        return Err("current Windows portable package layout is not valid".to_owned());
    }
    let parent = target
        .parent()
        .ok_or("portable package has no parent directory")?;
    let stamp = format!("{}-{}", std::process::id(), unique_stamp());
    let archive = std::env::temp_dir().join(format!("narwhal3d-update-{stamp}.zip"));
    let script = std::env::temp_dir().join(format!("narwhal3d-update-{stamp}.ps1"));
    let staging = parent.join(format!(".narwhal3d-update-{stamp}.stage"));
    let backup = parent.join(format!(".narwhal3d-update-{stamp}.backup"));
    validate_windows_update_paths([&archive, &target, &staging, &backup])?;
    download_verified(&release.asset, &archive, progress)?;
    if let Err(error) = fs::write(&script, WINDOWS_UPDATER_SCRIPT.as_bytes()) {
        let _ = fs::remove_file(&archive);
        return Err(format!("could not write Windows updater: {error}"));
    }
    let spawned = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-WindowStyle",
            "Hidden",
            "-File",
        ])
        .arg(&script)
        .arg("-Archive")
        .arg(&archive)
        .arg("-Target")
        .arg(&target)
        .arg("-Staging")
        .arg(&staging)
        .arg("-Backup")
        .arg(&backup)
        .arg("-WelcomePid")
        .arg(std::process::id().to_string())
        .creation_flags(0x0800_0000)
        .spawn();
    if let Err(error) = spawned {
        let _ = fs::remove_file(&archive);
        let _ = fs::remove_file(&script);
        return Err(format!("could not schedule Windows updater: {error}"));
    }
    Ok(format!(
        "Narwhal 3D {} is verified and will install after Narwhal closes.",
        release.version
    ))
}

#[cfg(target_os = "windows")]
fn schedule_windows_exe_update(
    release: &AvailableRelease,
    progress: &dyn Fn(u64),
) -> Result<String, String> {
    use std::os::windows::process::CommandExt;

    if !asset_matches_platform(&release.asset.name, UpdatePlatform::WindowsPortableExe) {
        return Err("single-EXE updater requires a portable EXE asset".to_owned());
    }
    let target = PathBuf::from(
        std::env::var_os("NARWHAL3D_PORTABLE_EXE")
            .ok_or("cannot locate the portable executable")?,
    );
    let pid = std::env::var("NARWHAL3D_PORTABLE_PID")
        .ok()
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|pid| *pid != 0)
        .ok_or("cannot identify the supervising portable launcher")?;
    if !safe_absolute_path(&target) {
        return Err("portable executable must have a safe absolute path".to_owned());
    }
    let metadata = fs::symlink_metadata(&target).map_err(|e| e.to_string())?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err("portable executable is not a regular file".to_owned());
    }
    let hash = release
        .asset
        .digest
        .as_deref()
        .and_then(|s| s.strip_prefix("sha256:"))
        .filter(|s| parse_sha256(&format!("sha256:{s}")).is_some())
        .ok_or("release has no valid digest")?;
    let download = std::env::temp_dir().join(format!(
        "narwhal3d-update-{}-{}.exe",
        std::process::id(),
        unique_stamp()
    ));
    download_verified(&release.asset, &download, progress)?;
    // The outer launcher owns the private staging, lifetime wait and rollback;
    // Welcome must never replace files in its immutable runtime cache.
    let result = Command::new(&target)
        .arg("--portable-schedule-update")
        .arg(&download)
        .arg(hash)
        .arg(pid.to_string())
        .creation_flags(0x0800_0000)
        .output();
    let _ = fs::remove_file(&download);
    let result = result.map_err(|e| format!("could not schedule portable update: {e}"))?;
    if !result.status.success() {
        return Err(format!(
            "portable update refused: {}",
            String::from_utf8_lossy(&result.stderr)
        ));
    }
    Ok(format!("Version {} is verified and staged. It will apply after this session closes normally. The previous executable will be retained for recovery.", release.version))
}

fn install_update(
    release: &AvailableRelease,
    progress: &dyn Fn(u64),
) -> Result<PreparedUpdate, String> {
    #[cfg(target_os = "linux")]
    return install_linux(release, progress);
    #[cfg(target_os = "windows")]
    return if UpdatePlatform::current() == Some(UpdatePlatform::WindowsPortableExe) {
        schedule_windows_exe_update(release, progress)
    } else if UpdatePlatform::current() == Some(UpdatePlatform::WindowsSetup) {
        validate_windows_update_format(Some("windows-setup")).map(|()| String::new())
    } else {
        schedule_windows_update(release, progress)
    }
    .map(|message| PreparedUpdate { message });
    #[allow(unreachable_code)]
    Err("automatic updates are not available on this platform; use the release page".to_owned())
}

#[derive(Default)]
struct WelcomeLifetime {
    last_attention: Option<Instant>,
    fade_started: Option<Instant>,
    engaged: bool,
    dismissed: bool,
}

impl WelcomeLifetime {
    fn attention_active(&self, now: Instant) -> bool {
        self.last_attention.is_some_and(|attention| {
            now.saturating_duration_since(attention)
                < Duration::from_secs_f32(ATTENTION_GRACE_SECONDS)
        })
    }

    fn note_attention(&mut self, now: Instant, interaction_started: bool) {
        if self.dismissed {
            return;
        }
        self.last_attention = Some(now);
        self.engaged |= interaction_started;
        self.fade_started = None;
    }

    fn maybe_start_auto_fade(&mut self, ready: bool, visible_for: Duration, now: Instant) {
        if ready
            && self.fade_started.is_none()
            && !self.engaged
            && !self.dismissed
            && !self.attention_active(now)
            && visible_for >= Duration::from_secs_f32(MIN_VISIBLE_SECONDS)
        {
            self.fade_started = Some(now);
        }
    }

    fn dismiss(&mut self) {
        self.dismissed = true;
    }

    fn fade_alpha(&self, now: Instant) -> f32 {
        if self.dismissed {
            return 0.0;
        }
        self.fade_started
            .map(|started| {
                (1.0 - now.saturating_duration_since(started).as_secs_f32() / FADE_SECONDS)
                    .clamp(0.0, 1.0)
            })
            .unwrap_or(1.0)
    }
}

fn load_logo(cc: &eframe::CreationContext<'_>) -> egui::TextureHandle {
    let bytes = include_bytes!("../../../launch/narwhal3d.png");
    let decoded = image::load_from_memory(bytes)
        .expect("embedded Narwhal icon must decode")
        .to_rgba8();
    let size = [decoded.width() as usize, decoded.height() as usize];
    let image = egui::ColorImage::from_rgba_unmultiplied(size, decoded.as_raw());
    cc.egui_ctx
        .load_texture("narwhal-logo", image, egui::TextureOptions::LINEAR)
}

fn supervise_child(
    mut child: Child,
    sender: Sender<RuntimeEvent>,
    cancel_child: Arc<AtomicBool>,
    exit_code: Arc<AtomicI32>,
) {
    loop {
        if cancel_child.load(Ordering::Acquire) {
            let _ = child.kill();
            let code = child
                .wait()
                .ok()
                .and_then(|status| status.code())
                .unwrap_or(1);
            exit_code.store(code, Ordering::Release);
            let _ = sender.send(RuntimeEvent::Exited(code));
            break;
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                let code = status.code().filter(|&code| code != 75).unwrap_or(1);
                exit_code.store(code, Ordering::Release);
                let _ = sender.send(RuntimeEvent::Exited(code));
                break;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                exit_code.store(1, Ordering::Release);
                let _ = sender.send(RuntimeEvent::Failed(format!(
                    "Narwhal runtime failed: {error}"
                )));
                break;
            }
        }
    }
}

/// Required-component checks, in order, before the runtime starts.
///
/// Native admission of the required cores always runs first. The Python semantic
/// preflight runs only when the launcher names its interpreter, and only after native
/// admission passed, so a missing or stale core never reaches a Python process.
fn preflight(config: &LaunchConfig) -> Result<(), String> {
    if config.native {
        // narwhal-host links its cores; there is no Python runtime to admit.
        return Ok(());
    }
    let root = narwhal_startup::application_root(&config.bootstrap)
        .ok_or("the bootstrap path has no application root")?;
    narwhal_startup::admission::admit_required(root).map_err(|error| {
        eprintln!("[narwhal3d] Cannot start: {error}");
        "Required application components did not pass verification. Reinstall Narwhal 3D."
            .to_owned()
    })?;
    let Some(python) = std::env::var_os("NARWHAL3D_WELCOME_PREFLIGHT") else {
        return Ok(());
    };
    let script = config.bootstrap.with_file_name("check_native.py");
    let mut command = Command::new(python);
    child_process::configure(&mut command);
    #[cfg(target_os = "linux")]
    cxx_runtime::configure(&mut command);
    let output = command
        .args(["-I", "-B"])
        .arg(script)
        .output()
        .map_err(|e| format!("Could not check application components: {e}"))?;
    eprint!("{}", String::from_utf8_lossy(&output.stderr));
    print!("{}", String::from_utf8_lossy(&output.stdout));
    #[cfg(windows)]
    {
        let (mut log, path) = child_process::diagnostics("preflight")?;
        log.write_all(&output.stdout)
            .and_then(|()| log.write_all(&output.stderr))
            .map_err(|e| {
                format!(
                    "Could not save preflight diagnostics {}: {e}",
                    path.display()
                )
            })?;
        if !output.status.success() {
            return Err(format!("Required application components did not pass verification ({}). Reinstall Narwhal 3D. Diagnostics: {}", output.status, path.display()));
        }
    }
    if !output.status.success() {
        return Err(
            "Required application components did not pass verification. Reinstall Narwhal 3D."
                .to_owned(),
        );
    }
    Ok(())
}

/// The runtime command: the native startup hand-over plus the welcome request channel.
/// The launch document is resolved here, natively, against the launch directory.
fn runtime_command(config: &LaunchConfig) -> Command {
    let open = std::env::current_dir().ok().and_then(|cwd| {
        narwhal_startup::launch_file(
            &config.forwarded,
            &cwd,
            narwhal_startup::home_dir().as_deref(),
        )
    });
    let mut command = Command::new(&config.runtime);
    if config.native {
        // narwhal-host takes the resolved document positionally and consumes the same
        // request file itself (narwhal_host::welcome).
        command
            .args(open)
            .env("NARWHAL3D_WELCOME_REQUEST", &config.request)
            .env(
                narwhal_startup::request::ENV_UNITS,
                narwhal_startup::request::units_value(),
            );
        return command;
    }
    narwhal_startup::configure_runtime(
        &mut command,
        &config.bootstrap,
        &config.forwarded,
        open.as_deref(),
    );
    command.env("NARWHAL3D_WELCOME_REQUEST", &config.request);
    #[cfg(target_os = "linux")]
    cxx_runtime::configure(&mut command);
    command
}

fn spawn_runtime(
    config: &LaunchConfig,
    sender: Sender<RuntimeEvent>,
    native_window: Option<native_stacking::NativeWindowId>,
    cancel_child: Arc<AtomicBool>,
    exit_code: Arc<AtomicI32>,
) -> Result<(), String> {
    let mut command = runtime_command(config);
    command.stdout(Stdio::inherit()).stderr(Stdio::piped());
    child_process::configure(&mut command);
    #[cfg(windows)]
    let mut diagnostics = {
        let (file, path) = child_process::diagnostics("runtime")?;
        let stdout = file
            .try_clone()
            .map_err(|e| format!("Could not capture runtime stdout: {e}"))?;
        command.stdout(stdout);
        eprintln!("[narwhal-welcome] runtime diagnostics: {}", path.display());
        file
    };
    native_stacking::configure_child(&mut command, native_window, config.native);
    let mut child = command
        .spawn()
        .map_err(|error| format!("could not start Narwhal: {error}"))?;
    native_stacking::start_worker(native_window, child.id());
    let stderr = child
        .stderr
        .take()
        .ok_or("could not monitor Narwhal startup")?;
    let ready_sender = sender.clone();
    let reader_thread = std::thread::spawn(move || {
        let reader = BufReader::new(stderr);
        let mut readiness = RuntimeReadiness::default();
        for line in reader.lines().map_while(Result::ok) {
            #[cfg(windows)]
            if let Err(error) = writeln!(diagnostics, "{line}") {
                let _ = ready_sender.send(RuntimeEvent::Failed(format!(
                    "Could not save runtime diagnostics: {error}"
                )));
            }
            eprintln!("{line}");
            if let Some(reason) = runtime_diagnostic(&line) {
                let _ = ready_sender.send(RuntimeEvent::Diagnostic(reason));
            }
            if readiness.observe(&line) {
                eprintln!("[narwhal-welcome] runtime ready");
                let _ = ready_sender.send(RuntimeEvent::Ready);
            }
        }
    });
    // The exit is forwarded only after stderr is drained (bounded), so the reason the
    // runtime printed reaches the welcome before its exit status does.
    let (exit_sender, exits) = mpsc::channel();
    std::thread::spawn(move || supervise_child(child, exit_sender, cancel_child, exit_code));
    std::thread::spawn(move || {
        for event in exits {
            if matches!(event, RuntimeEvent::Exited(_)) {
                let until = Instant::now() + Duration::from_secs(2);
                while !reader_thread.is_finished() && Instant::now() < until {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            let _ = sender.send(event);
        }
    });
    Ok(())
}

impl WelcomeApp {
    fn new(
        cc: &eframe::CreationContext<'_>,
        config: LaunchConfig,
        cancel_child: Arc<AtomicBool>,
        exit_code: Arc<AtomicI32>,
    ) -> Self {
        let (sender, events) = mpsc::channel();
        let (update_sender, update_events) = mpsc::channel();
        let current_version = current_version().ok();
        let installed = build_identity(
            application_root(&config.runtime).as_deref(),
            std::env::var("NARWHAL3D_VERSION").ok().as_deref(),
        );
        let theme = theme::Theme::load();
        theme.apply(&cc.egui_ctx);
        #[cfg(target_os = "linux")]
        let recovery_pending = if let Some(target) = linux_recovery::package_target() {
            let sender = update_sender.clone();
            std::thread::spawn(move || {
                let _ = sender.send(UpdateEvent::Recovered(linux_recovery::recover(&target)));
            });
            true
        } else {
            false
        };
        #[cfg(not(target_os = "linux"))]
        let recovery_pending = false;
        Self {
            theme,
            tab: Tab::Recent,
            recent: recent_files(),
            previews: recent_previews::RecentPreviews::default(),
            request: config.request.clone(),
            events,
            sender,
            update_events,
            update_sender,
            launch: Some(config),
            pending_request: None,
            native_window: native_stacking::welcome_window_id(cc),
            cancel_child,
            exit_code,
            started: Instant::now(),
            first_paint: None,
            lifetime: WelcomeLifetime::default(),
            hidden: false,
            ready: false,
            child_exited: false,
            status: "Preparing Narwhal 3D…".to_owned(),
            last_diagnostic: None,
            current_version,
            installed,
            update_check_started: recovery_pending,
            update_busy: recovery_pending,
            update_status: UpdateStatus::Idle,
            available_release: None,
            update_message: None,
            update_note: None,
            restart_ready: false,
            #[cfg(target_os = "linux")]
            pending_image: None,
            #[cfg(target_os = "linux")]
            recovery_pending,
            restart_requested: false,
            pending_restart: None,
            logo: load_logo(cc),
        }
    }

    fn action_status(action: &str) -> String {
        match action {
            "open" => "Opening selected model…".to_owned(),
            "open-dialog" => "Opening file browser…".to_owned(),
            _ => "Creating a new model…".to_owned(),
        }
    }

    fn submit_and_hide(&mut self, action: &str, argument: Option<&str>, ctx: &egui::Context) {
        if self.pending_request.is_some() {
            return;
        }
        match PendingRequest::prepare(&self.request, action, argument, Instant::now()) {
            Ok(pending) => {
                self.status = Self::action_status(action);
                self.pending_request = Some(pending);
                self.hide_surface(ctx);
            }
            Err(error) => {
                self.status = format!("Could not send startup request: {error}");
            }
        }
    }

    fn poll_submission(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        if !self
            .pending_request
            .as_ref()
            .is_some_and(|pending| pending.is_due(now))
        {
            return;
        }
        let pending = self
            .pending_request
            .take()
            .expect("pending request checked above");
        match pending.publish(&self.request) {
            Ok(action) => {
                self.status = Self::action_status(&action);
                self.lifetime.dismiss();
                self.mark_closed();
            }
            Err(error) => {
                self.status = format!("Could not send startup request: {error}");
                self.hidden = false;
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
        }
    }

    /// The runtime is ready and nothing about updates needs the user: the welcome may
    /// fade. An informational [`Self::update_note`] does not hold it (OURS, run6
    /// splitters_window/small_window: a build without an installed version kept the
    /// welcome mapped behind the app forever, exposed when the window shrank).
    fn fade_permitted(&self) -> bool {
        self.ready
            && self.available_release.is_none()
            && !self.update_busy
            && !self.restart_ready
            && (self.update_message.is_none() || self.update_message == self.update_note)
    }

    fn mark_closed(&self) {
        if let Err(error) = fs::write(self.request.with_extension("closed"), b"") {
            eprintln!("[narwhal-welcome] could not close request channel: {error}");
        }
    }

    fn hide_surface(&mut self, ctx: &egui::Context) {
        if self.hidden {
            return;
        }
        self.hidden = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        ctx.request_repaint_after(Duration::from_millis(16));
    }

    fn hide_welcome(&mut self, ctx: &egui::Context) {
        self.mark_closed();
        self.hide_surface(ctx);
    }

    fn poll_runtime(&mut self, ctx: &egui::Context) {
        while let Ok(event) = self.events.try_recv() {
            match event {
                RuntimeEvent::StartupRejected(error) => {
                    self.status = error.clone();
                    self.update_message = Some(error);
                    self.reveal_update(ctx);
                }
                RuntimeEvent::Ready => {
                    if let (Some(path), Some(version)) = (
                        std::env::var_os("NARWHAL3D_UPDATE_READY_PATH"),
                        self.current_version.as_deref(),
                    ) {
                        let result = OpenOptions::new()
                            .write(true)
                            .create_new(true)
                            .open(path)
                            .and_then(|mut file| {
                                file.write_all(version.as_bytes())?;
                                file.sync_all()
                            });
                        if let Err(error) = result {
                            self.update_message = Some(format!("Runtime is ready, but update startup could not be acknowledged: {error}. No rollback will occur."));
                            self.reveal_update(ctx);
                        }
                    }
                    #[cfg(target_os = "linux")]
                    if !self.recovery_pending {
                        self.confirm_linux_update();
                    }
                    self.status = "Ready".to_owned();
                    self.ready = true;
                }
                RuntimeEvent::Exited(code) => {
                    if shutdown_approval::observe(
                        self.restart_requested,
                        self.request.with_extension("restart-approved").is_file(),
                        self.request.with_extension("restart-declined").is_file(),
                        Some(code),
                    ) == shutdown_approval::Decision::Apply
                    {
                        let _ = fs::remove_file(self.request.with_extension("restart-approved"));
                        #[cfg(target_os = "linux")]
                        if let Some(image) = self.pending_image.take() {
                            if let Err(error) = image.apply() {
                                self.exit_code.store(1, Ordering::Release);
                                self.status = format!("Update did not complete: {error}");
                                self.restart_ready = false;
                                self.ready = false;
                                self.update_message = Some(self.status.clone());
                                self.tab = Tab::About;
                                self.hidden = false;
                                self.lifetime = WelcomeLifetime::default();
                                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                                continue;
                            }
                        }
                        self.exit_code.store(75, Ordering::Release);
                    }
                    self.child_exited = code == 0 || self.ready;
                    if !self.child_exited {
                        self.reveal_update(ctx);
                        self.update_message = Some(format!("Runtime exited before readiness (status {code}). Any update recovery journal and previous image are retained. No automatic rollback was attempted."));
                        self.tab = Tab::About;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    }
                    if self.lifetime.fade_started.is_none() {
                        self.status = closed_during_startup(code, self.last_diagnostic.as_deref());
                    }
                }
                RuntimeEvent::Diagnostic(line) => self.last_diagnostic = Some(line),
                RuntimeEvent::Failed(error) => {
                    self.status = error.clone();
                    self.update_message = Some(error);
                    self.reveal_update(ctx);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
            }
        }
        if self.child_exited {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn start_update_check(&mut self) {
        if self.update_check_started || std::env::var_os("NARWHAL3D_DISABLE_UPDATE_CHECK").is_some()
        {
            return;
        }
        self.update_check_started = true;
        let Some(version) = self.current_version.clone() else {
            self.update_status = UpdateStatus::Unavailable;
            // A source checkout is named by its commit (`installed`); it has no release to
            // update from, and the extra lines would push the Tips out of the column.
            self.update_message = self
                .installed
                .is_none()
                .then(|| "The launcher did not provide a valid installed version.".to_owned());
            self.update_note = self.update_message.clone();
            return;
        };
        let Some(platform) = UpdatePlatform::current() else {
            self.update_status = UpdateStatus::Unavailable;
            self.update_message =
                Some("Use the release page for updates on this platform.".to_owned());
            self.update_note = self.update_message.clone();
            return;
        };
        self.update_status = UpdateStatus::Checking;
        let sender = self.update_sender.clone();
        std::thread::spawn(move || {
            let result = check_for_update(&version, platform);
            let _ = sender.send(UpdateEvent::Checked(result));
        });
    }

    fn start_install(&mut self, release: AvailableRelease) {
        if self.update_busy || self.update_status != UpdateStatus::Available {
            return;
        }
        self.update_busy = true;
        self.update_status = UpdateStatus::Updating;
        self.update_message = Some("Downloading and verifying update…".to_owned());
        let sender = self.update_sender.clone();
        std::thread::spawn(move || {
            let result = install_update(&release, &|percent| {
                let _ = sender.send(UpdateEvent::DownloadProgress(percent));
            });
            let _ = sender.send(UpdateEvent::Installed(result));
        });
    }

    #[cfg(target_os = "linux")]
    fn confirm_linux_update(&mut self) {
        if let Some(target) = linux_recovery::package_target() {
            let version = self.current_version.clone();
            let sender = self.update_sender.clone();
            self.update_busy = true;
            std::thread::spawn(move || {
                let _ = sender.send(UpdateEvent::Completed(linux_recovery::complete(
                    &target,
                    version.as_deref(),
                )));
            });
        }
    }

    fn reveal_update(&mut self, ctx: &egui::Context) {
        self.tab = Tab::About;
        self.hidden = false;
        self.lifetime = WelcomeLifetime::default();
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
    }

    fn request_restart(&mut self, ctx: &egui::Context, now: Instant) {
        if self.restart_requested {
            return;
        }
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(self.request.with_extension("restart-preparing"))
        {
            Ok(_) => {
                self.restart_requested = true;
                self.pending_restart = Some(now + SUBMIT_DELAY);
                self.update_message = Some("Waiting for the application to close safely…".into());
                // Do not mark_closed: the supervisor must keep its request channel alive.
                // Publish only on a later UI cycle, after this hide command is dispatched.
                self.hide_surface(ctx);
            }
            Err(error) => self.update_message = Some(format!("Could not request restart: {error}")),
        }
    }

    fn poll_restart(&mut self, ctx: &egui::Context, now: Instant) {
        if self.pending_restart.is_none_or(|due| now < due) {
            return;
        }
        self.pending_restart = None;
        let preparing = self.request.with_extension("restart-preparing");
        // A hard link publishes without overwriting a pre-existing host request.
        let result = fs::hard_link(&preparing, self.request.with_extension("restart"));
        let _ = fs::remove_file(preparing);
        if let Err(error) = result {
            self.restart_requested = false;
            self.update_message = Some(format!(
                "Could not request restart: {error}. Your application was not asked to close."
            ));
            self.reveal_update(ctx);
        }
    }

    fn poll_updates(&mut self, _ctx: &egui::Context) {
        self.poll_restart(_ctx, Instant::now());
        if shutdown_approval::observe(
            self.restart_requested,
            self.request.with_extension("restart-approved").is_file(),
            self.request.with_extension("restart-declined").is_file(),
            None,
        ) == shutdown_approval::Decision::Declined
        {
            let _ = fs::remove_file(self.request.with_extension("restart-declined"));
            let _ = fs::remove_file(self.request.with_extension("restart-approved"));
            self.restart_requested = false;
            self.reveal_update(_ctx);
            self.update_message = Some(
                "Restart canceled or Save did not complete. Your application is still open; finish the active command or save your work, then try Restart again.".into(),
            );
        }
        while let Ok(event) = self.update_events.try_recv() {
            match event {
                #[cfg(target_os = "linux")]
                UpdateEvent::Recovered(result) => {
                    self.recovery_pending = false;
                    self.update_busy = false;
                    match result {
                        Ok((image, message)) => {
                            self.restart_ready = image.is_some();
                            self.pending_image = image;
                            self.update_check_started = message.is_some();
                            if message.is_some() {
                                self.reveal_update(_ctx);
                            }
                            self.update_message = message;
                            if self.ready {
                                self.confirm_linux_update();
                            }
                        }
                        Err(error) => {
                            self.reveal_update(_ctx);
                            self.update_message = Some(format!("Update recovery needs attention: {error}. No image was replaced; no automatic rollback will occur."));
                        }
                    }
                }
                #[cfg(target_os = "linux")]
                UpdateEvent::Completed(result) => {
                    self.update_busy = false;
                    match result {
                        Ok(Some(message)) => {
                            self.reveal_update(_ctx);
                            self.update_message = Some(message);
                        }
                        Ok(None) => {}
                        Err(error) => {
                            self.reveal_update(_ctx);
                            self.update_message = Some(format!("Update completion could not be confirmed: {error}. No rollback will occur."));
                        }
                    }
                }
                UpdateEvent::Checked(Ok(check)) => {
                    if check.release.is_some() {
                        self.lifetime.fade_started = None;
                    }
                    self.update_status = check.status;
                    self.available_release = check.release;
                }
                UpdateEvent::Checked(Err(error)) => {
                    self.update_status = UpdateStatus::Unsafe;
                    self.update_message =
                        Some(format!("Could not check for updates safely: {error}"));
                }
                UpdateEvent::DownloadProgress(percent) => {
                    self.update_message = Some(if percent == 100 {
                        "Verifying and preparing update…".to_owned()
                    } else {
                        format!("Downloading update… {percent}%")
                    });
                }
                UpdateEvent::Installed(result) => {
                    self.update_busy = false;
                    self.available_release = None;
                    self.update_message = Some(match result {
                        Ok(prepared) => {
                            #[cfg(target_os = "linux")]
                            {
                                self.pending_image = Some(prepared.image);
                            }
                            // The running version has not changed; a restart/exit is still required.
                            self.update_status = UpdateStatus::Idle;
                            self.restart_ready = matches!(
                                UpdatePlatform::current(),
                                Some(
                                    UpdatePlatform::LinuxX86_64
                                        | UpdatePlatform::WindowsPortableExe
                                )
                            );
                            prepared.message
                        }
                        Err(error) => {
                            self.update_status = UpdateStatus::Unsafe;
                            format!(
                                "Update failed safely: {error}. Download it from the release page."
                            )
                        }
                    });
                }
            }
        }
    }

    /// The right column: the version panel, then the Tips line. It must fit the column
    /// without scrolling (SIDEBAR_SIZE), or the Tips line is cut off.
    fn sidebar(&mut self, ui: &mut egui::Ui) {
        self.version_panel(ui);
        ui.add_space(TIPS_GAP);
        ui.label(RichText::new("Tips").size(13.0).strong());
        ui.label(
            RichText::new("Use the viewport-title arrow to change display mode.")
                .size(11.5)
                .color(self.theme.palette().muted),
        );
    }

    fn version_panel(&mut self, ui: &mut egui::Ui) {
        let p = self.theme.palette();
        ui.label(RichText::new("Version").size(13.0).strong());
        ui.add_space(12.0);
        ui.label(RichText::new("Installed version").size(11.0).color(p.muted));
        ui.add_space(5.0);
        ui.label(
            RichText::new(
                self.installed
                    .as_deref()
                    .or(self.current_version.as_deref())
                    .unwrap_or("Not provided"),
            )
            .size(16.0),
        );
        ui.add_space(12.0);
        egui::Frame::new()
            .fill(p.field)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(8)
            .inner_margin(egui::Margin::symmetric(11, 10))
            .show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let dot = match self.update_status {
                        UpdateStatus::Current => p.status_current,
                        UpdateStatus::Available => p.status_available,
                        UpdateStatus::Checking | UpdateStatus::Updating => p.status_working,
                        _ => p.status_neutral,
                    };
                    let (rect, _) =
                        ui.allocate_exact_size(Vec2::new(8.0, 16.0), egui::Sense::hover());
                    ui.painter().circle_filled(rect.center(), 4.0, dot);
                    ui.add(
                        egui::Label::new(RichText::new(self.update_status.label()).size(12.0))
                            .wrap(),
                    );
                });
            });
        if let Some(release) = self.available_release.clone() {
            ui.add_space(10.0);
            ui.label(RichText::new(format!("Latest version: {}", release.version)).size(12.0))
                .on_hover_text(&release.title);
            if self.update_status == UpdateStatus::Available
                && ui
                    .button("Download update")
                    .on_hover_text(&release.notes)
                    .clicked()
            {
                self.start_install(release);
            }
        }
        if self.update_status.shows_releases() {
            let url = self
                .available_release
                .as_ref()
                .map_or(RELEASES_PAGE, |release| &release.page_url);
            ui.hyperlink_to("View releases", url);
        }
        if self.restart_ready && self.ready && !self.restart_requested {
            if ui.button("Restart and finish update").clicked() {
                self.request_restart(ui.ctx(), Instant::now());
            }
            if ui.button("Later").clicked() {
                self.update_message =
                    Some("Update ready. You can continue working and restart when ready.".into());
                self.hide_welcome(ui.ctx());
            }
        }
        if let Some(message) = &self.update_message {
            ui.add(egui::Label::new(RichText::new(message).size(11.5).color(p.muted)).wrap());
        }
    }

    fn alpha(&mut self, ctx: &egui::Context, now: Instant) -> f32 {
        let alpha = self.lifetime.fade_alpha(now);
        if alpha <= 0.0 {
            self.hide_welcome(ctx);
        }
        ctx.request_repaint_after(Duration::from_millis(16));
        alpha
    }

    /// Whether a pointer resting on (or moving over) the welcome holds its fade. Once the
    /// runtime is ready its window covers the welcome, and X11 keeps reporting the last
    /// hover position, so only a focused welcome counts then (OURS, run7 small_window /
    /// splitters_window / resize_midcommand: a pointer left over the welcome during
    /// startup pinned it behind the app for the whole session). Mere motion never
    /// engages it; a press, wheel or key does.
    fn attention_counts(&self, pointer: bool, focused: bool) -> bool {
        pointer && (focused || !self.ready)
    }

    /// eframe runs only `logic` (never `ui`) while the welcome is covered by the app, so
    /// a finished fade must hide the surface from here too (OURS, run7 small_window /
    /// splitters_window / resize_midcommand: the fade started but the hide lived in `ui`,
    /// so the welcome stayed mapped behind the app and came back when it shrank).
    fn finish_fade_while_covered(&mut self, ctx: &egui::Context, now: Instant) {
        if self.hidden || self.lifetime.fade_started.is_none() {
            return;
        }
        if self.lifetime.fade_alpha(now) <= 0.0 {
            self.hide_welcome(ctx);
        } else {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
    }

    fn top_tabs(&mut self, ui: &mut egui::Ui) {
        let palette = self.theme.palette();
        let tabs = [
            (Tab::New, "New"),
            (Tab::Recent, "Recent"),
            (Tab::Open, "Open…"),
            (Tab::About, "About"),
        ];
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            ui.spacing_mut().button_padding = Vec2::new(14.0, 0.0);
            ui.spacing_mut().interact_size.y = 30.0;
            for (tab, label) in tabs {
                let selected = self.tab == tab;
                let text = RichText::new(label).size(12.5).color(if selected {
                    palette.accent
                } else {
                    palette.muted
                });
                let button = egui::Button::new(text)
                    .fill(if selected {
                        palette.accent_soft
                    } else {
                        Color32::TRANSPARENT
                    })
                    .corner_radius(7)
                    .stroke(if selected {
                        Stroke::new(1.0, palette.accent.gamma_multiply(0.18))
                    } else {
                        Stroke::NONE
                    })
                    .min_size(Vec2::new(75.0, 34.0));
                if ui.add(button).clicked() {
                    self.tab = tab;
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let close = egui::Button::new(RichText::new("×").size(21.0).color(palette.muted))
                    .min_size(Vec2::new(30.0, 30.0))
                    .frame(false);
                if ui
                    .add(close)
                    .on_hover_text("Close welcome window")
                    .clicked()
                {
                    self.lifetime.dismiss();
                    self.hide_welcome(ui.ctx());
                }
                egui::Frame::new()
                    .fill(palette.accent_soft)
                    .corner_radius(6)
                    .inner_margin(egui::Margin::symmetric(9, 7))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new("EARLY PREVIEW")
                                .size(10.0)
                                .color(palette.accent),
                        );
                    });
            });
        });
    }

    fn recent_grid(&mut self, ui: &mut egui::Ui) {
        let palette = self.theme.palette();
        if self.recent.is_empty() {
            ui.vertical_centered(|ui| {
                ui.add_space(54.0);
                ui.label(
                    RichText::new("No recent models yet")
                        .size(15.0)
                        .color(palette.strong),
                );
                ui.label("Use Open… to choose a .3dm model.");
            });
            return;
        }
        let recent = self.recent.clone();
        let tile_width = (ui.available_width() - 36.0) / 4.0;
        egui::Grid::new("recent-grid")
            .num_columns(4)
            .spacing([12.0, 14.0])
            .show(ui, |ui| {
                for (index, path) in recent.iter().enumerate() {
                    let name = path
                        .file_name()
                        .and_then(|value| value.to_str())
                        .unwrap_or("Model.3dm");
                    ui.vertical(|ui| {
                        ui.set_width(tile_width);
                        let style = recent_previews::TileStyle {
                            fill: palette.chrome,
                            text: palette.chrome_text,
                            border: palette.border_strong,
                        };
                        let preview = self.previews.get(ui.ctx(), path);
                        if recent_previews::show_tile(
                            ui,
                            preview,
                            path,
                            Vec2::new(tile_width, 78.0),
                            &style,
                        )
                        .on_hover_text(path.display().to_string())
                        .clicked()
                        {
                            self.submit_and_hide(
                                "open",
                                Some(path.to_string_lossy().as_ref()),
                                ui.ctx(),
                            );
                        }
                        ui.add(
                            egui::Label::new(RichText::new(name).size(11.0).color(palette.text))
                                .truncate(),
                        );
                    });
                    if index % 4 == 3 {
                        ui.end_row();
                    }
                }
            });
    }

    fn new_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading(RichText::new("Start a new model").color(self.theme.palette().strong));
        ui.add_space(3.0);
        ui.label(
            RichText::new("Choose the document unit system:").color(self.theme.palette().muted),
        );
        ui.add_space(20.0);
        let width = (ui.available_width() - 10.0) / 2.0;
        egui::Grid::new("welcome-units")
            .num_columns(2)
            .spacing([10.0, 10.0])
            .show(ui, |ui| {
                for (index, unit) in NEW_UNITS.into_iter().enumerate() {
                    if ui
                        .add_sized(
                            [width, 42.0],
                            egui::Button::new("")
                                .left_text(unit)
                                .stroke(Stroke::new(1.0, self.theme.palette().border_strong)),
                        )
                        .clicked()
                    {
                        self.submit_and_hide("new", Some(unit), ui.ctx());
                    }
                    if index % 2 == 1 {
                        ui.end_row();
                    }
                }
            });
    }

    fn open_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading(RichText::new("Open a model").color(self.theme.palette().strong));
        ui.add_space(3.0);
        ui.label(
            RichText::new("Open a .3dm or another supported model file.")
                .color(self.theme.palette().muted),
        );
        ui.add_space(20.0);
        let p = self.theme.palette();
        if ui
            .add_sized(
                [220.0, 40.0],
                egui::Button::new(RichText::new("Choose a model…").color(p.on_accent))
                    .fill(p.accent)
                    .stroke(Stroke::new(1.0, p.accent)),
            )
            .clicked()
        {
            self.submit_and_hide("open-dialog", None, ui.ctx());
        }
    }
}

impl Drop for WelcomeApp {
    fn drop(&mut self) {
        self.cancel_child.store(true, Ordering::Release);
    }
}

impl eframe::App for WelcomeApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        // OURS: transparent outside the rounded native frame; UI opacity owns the fade.
        self.theme.clear_color(0.0)
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_runtime(ctx);
        if fs::remove_file(self.request.with_extension("show-updates")).is_ok()
            && !self.child_exited
        {
            self.lifetime = WelcomeLifetime::default();
            self.lifetime.note_attention(Instant::now(), true);
            self.tab = Tab::About;
            self.hidden = false;
            if !self.update_busy && !self.restart_ready && self.available_release.is_none() {
                self.update_check_started = false;
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        self.poll_submission(ctx);
        self.poll_updates(ctx);
        if self.first_paint.is_some() {
            self.start_update_check();
        }
        if self
            .first_paint
            .is_some_and(|painted| painted.elapsed() >= Duration::from_millis(350))
        {
            if let Some(config) = self.launch.take() {
                self.status = "Preparing application components…".to_owned();
                let sender = self.sender.clone();
                let window = self.native_window;
                let cancel = Arc::clone(&self.cancel_child);
                let code = Arc::clone(&self.exit_code);
                std::thread::spawn(move || {
                    let result = preflight(&config).and_then(|()| {
                        if cancel.load(Ordering::Acquire) {
                            return Ok(());
                        }
                        spawn_runtime(&config, sender.clone(), window, cancel, Arc::clone(&code))
                    });
                    if let Err(error) = result {
                        code.store(1, Ordering::Release);
                        let _ = sender.send(RuntimeEvent::StartupRejected(error));
                    }
                });
            }
        }

        let now = Instant::now();
        let visible_for = self
            .first_paint
            .map(|painted| now.saturating_duration_since(painted))
            .unwrap_or_default();
        self.lifetime
            .maybe_start_auto_fade(self.fade_permitted(), visible_for, now);
        self.finish_fade_while_covered(ctx, now);
        if self.hidden {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.first_paint.get_or_insert_with(Instant::now);
        let ctx = ui.ctx().clone();
        let now = Instant::now();
        let (pointer_over, interaction_started, focused, moved) = ctx.input(|input| {
            let moved = input.events.iter().any(|event| {
                matches!(
                    event,
                    egui::Event::PointerMoved(_) | egui::Event::MouseMoved(_)
                )
            });
            let interacted = input.events.iter().any(|event| {
                matches!(
                    event,
                    egui::Event::PointerButton { .. }
                        | egui::Event::MouseWheel { .. }
                        | egui::Event::Touch { .. }
                        | egui::Event::Key { .. }
                        | egui::Event::Text(_)
                        | egui::Event::Paste(_)
                )
            });
            (
                input.pointer.hover_pos().is_some(),
                interacted,
                input.viewport().focused.unwrap_or(true),
                moved,
            )
        });
        if self.attention_counts(pointer_over || moved, focused) || interaction_started {
            self.lifetime.note_attention(now, interaction_started);
        }
        let alpha_f = self.alpha(&ctx, now);
        if self.hidden {
            return;
        }
        let palette = self.theme.palette();
        // Fade the entire UI once, including custom text and theme-provided widgets.
        ui.set_opacity(alpha_f);
        self.theme.style_ui(ui);
        egui::Frame::new()
            .fill(palette.panel)
            .stroke(Stroke::new(1.0, palette.border_strong))
            .corner_radius(12)
            .show(ui, |ui| {
                // OURS: reserve header/footer before scrollable content so long release
                // details or recent filenames can never push progress out of the window.
                let bounds = egui::Rect::from_min_size(ui.cursor().min, Vec2::new(638.0, 468.0));
                let header_bottom = bounds.top() + 58.0;
                let footer_top = bounds.bottom() - 60.0;
                let divider_x = bounds.right() - 205.0;
                let region = |left, top, right, bottom| egui::Rect::from_min_max(
                    egui::pos2(left, top), egui::pos2(right, bottom));
                let header = region(bounds.left() + 18.0, bounds.top() + 12.0,
                    bounds.right() - 18.0, header_bottom - 12.0);
                ui.scope_builder(egui::UiBuilder::new().max_rect(header), |ui| self.top_tabs(ui));
                ui.painter().hline(bounds.x_range(), header_bottom, Stroke::new(1.0, palette.border));
                let sidebar = region(divider_x, header_bottom, bounds.right(), footer_top);
                ui.painter().rect_filled(sidebar, 0, palette.sidebar);
                ui.painter().vline(divider_x, header_bottom..=footer_top, Stroke::new(1.0, palette.border));
                let content = region(bounds.left() + 28.0, header_bottom + 30.0,
                    divider_x - 28.0, footer_top - 24.0);
                ui.scope_builder(egui::UiBuilder::new().max_rect(content), |ui| {
                    egui::ScrollArea::vertical().id_salt("welcome-content").show(ui, |ui| {
                        match self.tab {
                            Tab::New => self.new_panel(ui),
                            Tab::Recent => self.recent_grid(ui),
                            Tab::Open => self.open_panel(ui),
                            Tab::About => {
                                ui.heading("Narwhal 3D");
                                ui.label("Early precision NURBS CAD preview");
                                ui.label("Open-source, independently developed, and still under active construction.");
                            }
                        }
                    });
                });
                let side_content = region(divider_x + 20.0, header_bottom + 27.0,
                    bounds.right() - 20.0, footer_top - 66.0);
                ui.scope_builder(egui::UiBuilder::new().max_rect(side_content), |ui| {
                    egui::ScrollArea::vertical().id_salt("welcome-sidebar").show(ui, |ui| {
                        self.sidebar(ui);
                    });
                });
                let branding = region(divider_x + 20.0, footer_top - 61.0,
                    bounds.right() - 20.0, footer_top - 18.0);
                ui.scope_builder(egui::UiBuilder::new().max_rect(branding), |ui| {
                    ui.painter().hline(branding.x_range(), branding.top(), Stroke::new(1.0, palette.border));
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        ui.image((self.logo.id(), Vec2::splat(33.0)));
                        ui.label(RichText::new("Narwhal 3D").size(13.0).color(palette.accent));
                    });
                });
                ui.painter().hline(bounds.x_range(), footer_top, Stroke::new(1.0, palette.border));
                let footer = region(bounds.left() + 18.0, footer_top + 13.0,
                    bounds.right() - 18.0, bounds.bottom() - 16.0);
                ui.scope_builder(egui::UiBuilder::new().max_rect(footer), |ui| {
                    ui.spacing_mut().item_spacing.y = 8.0;
                    ui.add(egui::Label::new(RichText::new(&self.status).size(11.5).color(palette.muted))
                        .truncate()).on_hover_text(&self.status);
                    let (progress, animate) = progress_state(self.ready, self.started.elapsed());
                    ui.add(egui::ProgressBar::new(progress).animate(animate)
                        .desired_height(6.0).desired_width(ui.available_width()));
                });
                ui.allocate_rect(bounds, egui::Sense::hover());
            });
        ctx.request_repaint_after(Duration::from_millis(33));
    }
}

#[cfg(target_os = "linux")]
fn show_update_notice(message: &str) -> eframe::Result {
    struct Notice(String);
    impl eframe::App for Notice {
        fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.heading("Narwhal 3D update recovery");
                ui.add_space(12.0);
                ui.label(&self.0);
                ui.add_space(12.0);
                if ui.button("Close").clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
        }
    }
    let text = message.to_owned();
    eframe::run_native(
        "Narwhal 3D update recovery",
        eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default().with_inner_size([580.0, 240.0]),
            centered: true,
            ..Default::default()
        },
        Box::new(move |cc| {
            theme::Theme::load().apply(&cc.egui_ctx);
            Ok(Box::new(Notice(text)))
        }),
    )
}

fn main() -> eframe::Result {
    // The launcher asks each staged entry whether it runs on this machine.
    if std::env::args_os().nth(1).is_some_and(|a| a == "--probe") {
        std::process::exit(0);
    }
    // Lossy: only the entry's own flags are read from this list.
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    if args.first().map(String::as_str) == Some("--desktop") {
        if let Err(error) = desktop::run(&args[1..]) {
            eprintln!("narwhal-welcome: {error}");
            std::process::exit(2);
        }
        std::process::exit(0);
    }
    if args.first().map(String::as_str) == Some("--native-paths") {
        match native_paths::run(&args[1..]) {
            Ok(text) => {
                print!("{text}");
                std::process::exit(0);
            }
            Err(error) => {
                native_paths::report_error(&error);
                std::process::exit(2);
            }
        }
    }
    if args.first().map(String::as_str) == Some("--launch") {
        // Launcher arguments after `--` keep their exact OS bytes.
        let raw: Vec<std::ffi::OsString> = std::env::args_os().skip(2).collect();
        let split = raw.iter().position(|a| a == "--").unwrap_or(raw.len());
        let own: Vec<String> = raw[..split]
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        std::process::exit(launch::run(&own, raw.get(split + 1..).unwrap_or(&[])));
    }
    #[cfg(target_os = "linux")]
    if std::env::var_os("DISPLAY").is_some() {
        // winit 0.30 chooses Wayland whenever its display variables are present; its old
        // WINIT_UNIX_BACKEND override no longer exists. Use X11 for this process so the
        // welcome and runtime windows can have a real ICCCM transient relationship.
        std::env::remove_var("WAYLAND_DISPLAY");
        std::env::remove_var("WAYLAND_SOCKET");
    }
    let mut config = match parse_args() {
        Ok(config) => config,
        Err(error) => {
            eprintln!("narwhal-welcome: {error}");
            std::process::exit(2);
        }
    };
    let session_directory = config.request.with_extension("session");
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    if let Err(error) = builder.create(&session_directory) {
        eprintln!("narwhal-welcome: could not create a private session directory: {error}");
        std::process::exit(2);
    }
    config.request = session_directory.join("welcome.request");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Narwhal 3D")
            .with_inner_size(WINDOW_SIZE)
            .with_min_inner_size(WINDOW_SIZE)
            .with_max_inner_size(WINDOW_SIZE)
            .with_resizable(false)
            .with_decorations(false)
            .with_transparent(true)
            .with_always_on_top(),
        centered: true,
        ..Default::default()
    };
    let cancel_child = Arc::new(AtomicBool::new(false));
    let exit_code = Arc::new(AtomicI32::new(EXIT_PENDING));
    let app_cancel = Arc::clone(&cancel_child);
    let app_exit = Arc::clone(&exit_code);
    eframe::run_native(
        "Narwhal 3D",
        options,
        Box::new(move |cc| Ok(Box::new(WelcomeApp::new(cc, config, app_cancel, app_exit)))),
    )?;
    cancel_child.store(true, Ordering::Release);
    for _ in 0..40 {
        if exit_code.load(Ordering::Acquire) != EXIT_PENDING {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    for extension in [
        "request",
        "tmp",
        "closed",
        "reading",
        "restart",
        "restart-approved",
        "restart-declined",
        "restart-preparing",
        "show-updates",
    ] {
        let _ = fs::remove_file(session_directory.join("welcome").with_extension(extension));
    }
    let code = exit_code.load(Ordering::Acquire);
    if code != 75 || !cfg!(target_os = "linux") {
        let _ = fs::remove_dir(&session_directory);
    }
    if code == EXIT_PENDING && std::env::var_os("NARWHAL3D_PORTABLE_PID").is_some() {
        std::process::exit(1);
    }
    #[cfg(target_os = "linux")]
    if code == 75 {
        let target =
            std::env::var_os("APPIMAGE").or_else(|| std::env::var_os("NARWHAL3D_PACKAGE_PATH"));
        if let Some(target) = target {
            let expected = match linux_recovery::expected_version(Path::new(&target)) {
                Ok(version) => version,
                Err(error) => {
                    show_update_notice(&format!("The update image was published, but relaunch verification could not be prepared: {error}. Reopen the AppImage to resume recovery. No rollback or process termination was attempted."))?;
                    return Ok(());
                }
            };
            let mut command = Command::new(target);
            for name in [
                "APPDIR",
                "APPIMAGE",
                "NARWHAL3D_WELCOME_PREFLIGHT",
                "NARWHAL3D_WELCOME_REQUEST",
            ] {
                command.env_remove(name);
            }
            let ready = session_directory.join("runtime-ready");
            command.env("NARWHAL3D_UPDATE_READY_PATH", &ready);

            match command.spawn() {
                Ok(mut child) => {
                    let deadline = Instant::now() + Duration::from_secs(180);
                    loop {
                        if fs::read_to_string(&ready).ok().as_deref() == Some(expected.as_str())
                        {
                            let _ = fs::remove_file(&ready);
                            let _ = fs::remove_dir(&session_directory);
                            return Ok(());
                        }
                        if !matches!(child.try_wait(), Ok(None)) || Instant::now() >= deadline {
                            show_update_notice("Update applied, but the new runtime did not confirm startup. It may still be running. No application was stopped and no rollback was attempted. Reopen the AppImage to resume completion; the hash-bound journal and previous image are retained.")?;
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(200));
                    }
                }
                Err(error) => show_update_notice(&format!("Update applied, but Narwhal could not restart: {error}. Reopen the AppImage to resume completion. The previous image and recovery journal are retained; no automatic rollback was attempted."))?,
            }
        }
    }
    if code != EXIT_PENDING && code != 0 {
        std::process::exit(code);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    #[test]
    fn preflight_child_contract() {
        let Some(root) = std::env::var_os("NARWHAL_TEST_PREFLIGHT_ROOT") else {
            return;
        };
        let root = std::path::PathBuf::from(root);
        let config = super::LaunchConfig {
            runtime: root.join("runtime"),
            native: false,
            bootstrap: root.join("launch/bootstrap.py"),
            forwarded: vec![],
            request: root.join("request"),
        };
        let expected = std::env::var("NARWHAL_TEST_PREFLIGHT_OK").unwrap() == "1";
        assert_eq!(super::preflight(&config).is_ok(), expected);
    }

    /// Native admission runs first and gates the Python preflight; the Python preflight
    /// still gates the runtime and must name the exact script.
    #[cfg(unix)]
    #[test]
    fn welcome_preflight_admits_natively_before_the_exact_python_script() {
        use narwhal_startup::admission::{library_file, REQUIRED};
        use narwhal_startup::fixtures::{build_stub, Stub};
        use std::os::unix::fs::PermissionsExt;
        let root = temporary_dir("preflight");
        fs::create_dir_all(root.join("launch")).unwrap();
        let python = root.join("python");
        let marker = root.join("python-ran");
        let run = |python_ok: bool, expected: bool| {
            let script = format!(
                "#!/bin/sh\n: > \"{}\"\n[ \"{}1\" = -I ] && [ \"{}2\" = -B ] && [ \"{}3\" = \"{}/launch/check_native.py\" ] || exit 99\nexit {}\n",
                marker.display(), char::from(36), char::from(36), char::from(36), root.display(),
                if python_ok { 0 } else { 2 }
            );
            fs::write(&python, script).unwrap();
            fs::set_permissions(&python, fs::Permissions::from_mode(0o700)).unwrap();
            let _ = fs::remove_file(&marker);
            let mut command = std::process::Command::new(std::env::current_exe().unwrap());
            command
                .args(["--exact", "tests::preflight_child_contract"])
                .env("NARWHAL_TEST_PREFLIGHT_ROOT", &root)
                .env(
                    "NARWHAL_TEST_PREFLIGHT_OK",
                    if expected { "1" } else { "0" },
                )
                .env("NARWHAL3D_WELCOME_PREFLIGHT", &python);
            for core in REQUIRED {
                // Only the fixture's packaged slot may be admitted.
                command.env_remove(core.env);
            }
            assert!(command.status().unwrap().success());
            marker.exists()
        };
        // No native cores: refused before any Python process starts.
        assert!(
            !run(true, false),
            "Python preflight ran before native admission"
        );
        for core in REQUIRED {
            let path = root.join("narwhal3d/native").join(library_file(core.stem));
            build_stub(&path, &Stub::complete(&core));
        }
        // Admitted cores: the Python preflight runs and its verdict decides.
        assert!(run(false, false));
        assert!(run(true, true));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn runtime_command_hands_the_native_launch_file_to_the_bootstrap() {
        let root = temporary_dir("runtime-command");
        let document = root.join("sample model.3dm");
        fs::write(&document, b"x").unwrap();
        let config = super::LaunchConfig {
            runtime: root.join("runtime"),
            native: false,
            bootstrap: root.join("launch/bootstrap.py"),
            forwarded: vec!["--flag".into(), document.clone().into_os_string()],
            request: root.join("welcome.request"),
        };
        let command = super::runtime_command(&config);
        let value = |name: &str| {
            command
                .get_envs()
                .find(|(key, _)| *key == name)
                .and_then(|(_, value)| value.map(|value| value.to_owned()))
        };
        assert_eq!(value("NARWHAL3D_STARTUP_PROTOCOL"), Some("1".into()));
        assert_eq!(
            value("NARWHAL3D_STARTUP_OPEN"),
            Some(document.into_os_string())
        );
        assert_eq!(
            value("NARWHAL3D_WELCOME_REQUEST"),
            Some(root.join("welcome.request").into_os_string())
        );
        assert_eq!(value("NARWHAL3D_DEFER_FIRST_PRESENT"), Some("1".into()));
        let arguments: Vec<_> = command.get_args().collect();
        assert_eq!(
            arguments[..3],
            [
                "--factory-startup".as_ref(),
                "--python".as_ref(),
                config.bootstrap.as_os_str()
            ]
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn native_host_runtime_gets_the_request_channel_and_the_document_only() {
        let root = temporary_dir("native-runtime-command");
        let document = root.join("part.3dm");
        fs::write(&document, b"x").unwrap();
        let config = super::parse_args_from([
            "--runtime".into(),
            root.join("narwhal-host").into_os_string(),
            "--native-host".into(),
            "--".into(),
            document.clone().into_os_string(),
        ])
        .unwrap();
        assert!(config.native);
        let command = super::runtime_command(&config);
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(args, [document.as_os_str()], "no Blender arguments");
        let env = |name: &str| {
            command
                .get_envs()
                .find(|(k, _)| *k == name)
                .and_then(|(_, v)| v.map(|v| v.to_owned()))
        };
        assert!(env("NARWHAL3D_WELCOME_REQUEST").is_some());
        assert!(env("NARWHAL3D_WELCOME_UNITS").is_some());
        assert!(super::preflight(&config).is_ok(), "no Python admission");
        assert!(super::parse_args_from(
            ["--runtime", "/h", "--native-host", "--bootstrap", "/b.py"]
                .into_iter()
                .map(std::ffi::OsString::from)
        )
        .is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "linux")]
    fn fixture_app(ctx: &super::egui::Context, root: &std::path::Path) -> super::WelcomeApp {
        use super::*;
        let (sender, events) = mpsc::channel();
        let (update_sender, update_events) = mpsc::channel();
        WelcomeApp {
            theme: theme::Theme::Light,
            tab: Tab::Recent,
            recent: vec![],
            previews: recent_previews::RecentPreviews::default(),
            request: root.join("request"),
            events,
            sender,
            update_events,
            update_sender,
            launch: None,
            pending_request: None,
            native_window: None,
            cancel_child: Arc::new(AtomicBool::new(false)),
            exit_code: Arc::new(AtomicI32::new(EXIT_PENDING)),
            started: Instant::now(),
            first_paint: None,
            lifetime: WelcomeLifetime::default(),
            hidden: true,
            ready: false,
            child_exited: false,
            status: String::new(),
            last_diagnostic: None,
            current_version: Some("0.4.99".into()),
            installed: None,
            update_check_started: true,
            update_busy: true,
            update_status: UpdateStatus::Idle,
            available_release: None,
            update_message: None,
            update_note: None,
            restart_ready: false,
            pending_image: None,
            recovery_pending: true,
            restart_requested: false,
            pending_restart: None,
            logo: ctx.load_texture(
                "test",
                egui::ColorImage::new([1, 1], vec![egui::Color32::WHITE]),
                egui::TextureOptions::LINEAR,
            ),
        }
    }

    /// The right column fits without scrolling in the worst case the welcome shows at
    /// start (a long dev identity, update check unavailable with its message), so the Tips
    /// line is never cut off (fresh-eyes audit #2).
    #[cfg(target_os = "linux")]
    #[test]
    fn the_sidebar_fits_its_column_so_tips_are_not_cut_off() {
        use super::*;
        let ctx = egui::Context::default();
        let root = temporary_dir("sidebar");
        let mut app = fixture_app(&ctx, &root);
        app.theme.apply(&ctx);
        app.current_version = None;
        app.installed = Some("0579bcd1 (source checkout)".into());
        app.update_status = UpdateStatus::Unavailable;
        app.update_check_started = false;
        app.update_busy = false;
        app.start_update_check();
        assert_eq!(
            app.update_message, None,
            "no launcher message for a named checkout"
        );
        // Without even a checkout name the note shows, but the ready welcome still fades.
        app.installed = None;
        app.update_check_started = false;
        app.start_update_check();
        assert!(app.update_message.is_some());
        app.ready = true;
        assert!(
            app.fade_permitted(),
            "an informational note never pins the welcome"
        );
        app.update_message = Some("Downloading update… 10%".into());
        assert!(!app.fade_permitted(), "real update work still holds it");
        // A stale hover over the covered (unfocused) welcome no longer holds the fade
        // once the runtime is ready; before readiness, and while focused, it does.
        app.ready = false;
        assert!(app.attention_counts(true, false));
        app.ready = true;
        assert!(
            !app.attention_counts(true, false),
            "a stale hover behind the app"
        );
        assert!(app.attention_counts(true, true));
        // Covered by the app, eframe runs only `logic`: a finished fade still hides it.
        app.hidden = false;
        let faded = Instant::now();
        app.lifetime.fade_started = Some(faded - Duration::from_secs(1));
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            app.finish_fade_while_covered(ui.ctx(), faded);
        });
        // The first frame's font atlas is not painted here.
        output.textures_delta.clear();
        assert!(
            app.hidden,
            "a covered welcome hides once its fade has finished"
        );
        assert!(output
            .viewport_output
            .values()
            .flat_map(|v| &v.commands)
            .any(|command| matches!(command, egui::ViewportCommand::Visible(false))));
        let mut used = egui::Rect::NOTHING;
        for _ in 0..2 {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let rect = egui::Rect::from_min_size(
                    egui::pos2(0.0, 0.0),
                    Vec2::new(SIDEBAR_SIZE[0], SIDEBAR_SIZE[1]),
                );
                ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                    app.sidebar(ui);
                    used = ui.min_rect();
                });
            });
            output.textures_delta.clear();
        }
        assert!(
            // One spare line: the real window's text rasterises a little taller.
            used.height() + 16.0 <= SIDEBAR_SIZE[1],
            "sidebar content {} px tall in a {} px column",
            used.height(),
            SIDEBAR_SIZE[1]
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "linux")]
    /// Realenv hunt #2: a runtime that dies during startup showed only "status 1"; the
    /// welcome now shows the runtime's own error line.
    #[test]
    fn startup_failure_shows_the_runtime_s_own_error() {
        use super::*;
        assert_eq!(runtime_diagnostic("[narwhal-host] ui ready"), None);
        assert_eq!(runtime_diagnostic("  "), None);
        let ctx = egui::Context::default();
        let root = temporary_dir("startup-error");
        let mut app = fixture_app(&ctx, &root);
        for line in [
            "[narwhal-host] starting",
            "narwhal-host: Single instance: Permission denied (os error 13)",
            "[narwhal-host] exiting",
        ] {
            if let Some(reason) = runtime_diagnostic(line) {
                app.sender.send(RuntimeEvent::Diagnostic(reason)).unwrap();
            }
        }
        app.sender.send(RuntimeEvent::Exited(1)).unwrap();
        app.poll_runtime(&ctx);
        assert_eq!(
            app.status,
            "Narwhal could not start: Single instance: Permission denied (os error 13)"
        );
        // Nothing explanatory printed: the status code is all there is.
        let mut quiet = fixture_app(&ctx, &root);
        quiet.sender.send(RuntimeEvent::Exited(1)).unwrap();
        quiet.poll_runtime(&ctx);
        assert_eq!(quiet.status, "Narwhal closed during startup (status 1)");
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn recovery_completion_and_restart_modal_visibility() {
        use super::*;
        let ctx = egui::Context::default();
        let root = temporary_dir("recovery-ui");
        let mut app = fixture_app(&ctx, &root);
        app.lifetime.dismiss();
        app.update_sender
            .send(UpdateEvent::Recovered(Err("journal changed".into())))
            .unwrap();
        app.poll_updates(&ctx);
        assert!(!app.hidden);
        assert!(matches!(app.tab, Tab::About));
        assert_eq!(app.lifetime.fade_alpha(Instant::now()), 1.0);
        assert!(app
            .update_message
            .as_deref()
            .unwrap()
            .contains("journal changed"));
        assert!(!app.restart_ready);
        assert!(!app.cancel_child.load(Ordering::Acquire));
        app.hidden = true;
        app.lifetime.dismiss();
        app.update_sender
            .send(UpdateEvent::Completed(Ok(Some("Update completed".into()))))
            .unwrap();
        app.poll_updates(&ctx);
        assert!(!app.hidden);
        assert_eq!(app.update_message.as_deref(), Some("Update completed"));
        assert_eq!(app.lifetime.fade_alpha(Instant::now()), 1.0);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| app.version_panel(ui));
        assert!(!output.shapes.is_empty());
        output.textures_delta.clear();

        let now = Instant::now();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            app.request_restart(ui.ctx(), now);
        });
        assert!(output
            .viewport_output
            .values()
            .flat_map(|v| &v.commands)
            .any(|command| matches!(command, egui::ViewportCommand::Visible(false))));
        output.textures_delta.clear();
        assert!(app.hidden);
        assert!(app.restart_requested);
        assert!(!app.request.with_extension("closed").exists());
        assert!(
            !app.request.with_extension("restart").exists(),
            "host modal must not start before the hide cycle"
        );
        app.poll_restart(&ctx, now);
        assert!(!app.request.with_extension("restart").exists());
        app.poll_restart(&ctx, now + SUBMIT_DELAY);
        assert!(app.request.with_extension("restart").is_file());
        assert!(!app.request.with_extension("closed").exists());
        assert!(!app.cancel_child.load(Ordering::Acquire));
        fs::remove_file(app.request.with_extension("restart")).unwrap();
        fs::write(app.request.with_extension("restart-declined"), b"").unwrap();
        app.lifetime.dismiss();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            app.poll_updates(ui.ctx());
        });
        assert!(output
            .viewport_output
            .values()
            .flat_map(|v| &v.commands)
            .any(|command| matches!(command, egui::ViewportCommand::Visible(true))));
        output.textures_delta.clear();
        assert!(!app.hidden);
        assert!(!app.restart_requested);
        assert_eq!(app.lifetime.fade_alpha(Instant::now()), 1.0);
        assert!(app
            .update_message
            .as_deref()
            .unwrap()
            .contains("Save did not complete"));
        assert!(!app.request.with_extension("closed").exists());
        // A genuine failure must still surface even after the welcome was hidden.
        app.hidden = true;
        app.lifetime.dismiss();
        app.sender
            .send(RuntimeEvent::Failed("startup failed".into()))
            .unwrap();
        app.poll_runtime(&ctx);
        assert!(!app.child_exited);
        assert!(!app.hidden);
        assert_eq!(app.lifetime.fade_alpha(Instant::now()), 1.0);
        assert_eq!(app.update_message.as_deref(), Some("startup failed"));
        // Exercise the actual runtime-exit consumer, not only the pure policy.
        for (requested, approved, declined, code, apply) in [
            (true, true, false, 0, true),
            (true, false, false, 0, false),
            (true, true, true, 0, false),
            (true, true, false, 1, false),
            (false, true, false, 0, false),
        ] {
            for (suffix, present) in [
                ("restart-approved", approved),
                ("restart-declined", declined),
            ] {
                let path = app.request.with_extension(suffix);
                let _ = fs::remove_file(&path);
                if present {
                    fs::write(path, b"").unwrap();
                }
            }
            app.restart_requested = requested;
            app.exit_code.store(EXIT_PENDING, Ordering::Release);
            app.sender.send(RuntimeEvent::Exited(code)).unwrap();
            app.poll_runtime(&ctx);
            assert_eq!(app.exit_code.load(Ordering::Acquire) == 75, apply);
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn image_publication_retains_previous_bytes_and_refuses_stale_target() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!(
            "narwhal-image-test-{}-{}",
            std::process::id(),
            super::unique_stamp()
        ));
        std::fs::create_dir(&root).unwrap();
        let current = root.join("Narwhal 3D.AppImage");
        let staged = root.join("staged");
        let backup = root.join("previous.AppImage");
        std::fs::write(&current, b"old image").unwrap();
        std::fs::set_permissions(&current, std::fs::Permissions::from_mode(0o751)).unwrap();
        let original = std::fs::metadata(&current).unwrap();
        std::fs::write(&staged, b"new image").unwrap();
        super::publish_linux_image(&current, &staged, &backup, &original).unwrap();
        assert_eq!(std::fs::read(&current).unwrap(), b"new image");
        assert_eq!(std::fs::read(&backup).unwrap(), b"old image");
        assert_eq!(
            std::fs::metadata(&current).unwrap().permissions().mode() & 0o777,
            0o751
        );
        std::fs::write(&staged, b"stale attempt").unwrap();
        assert!(
            super::publish_linux_image(&current, &staged, &root.join("other"), &original).is_err()
        );
        assert_eq!(std::fs::read(&current).unwrap(), b"new image");
        assert!(!root.join("other").exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn staging_collision_preserves_existing_download() {
        let directory = std::env::temp_dir().join(format!(
            "narwhal-download-test-{}-{}",
            std::process::id(),
            super::unique_stamp()
        ));
        std::fs::create_dir(&directory).unwrap();
        let path = directory.join("staged");
        std::fs::write(&path, b"existing").unwrap();
        let collision = super::write_new_download(&path, |_| panic!("opened existing file"));
        let preserved = std::fs::read(&path);
        assert!(collision.is_err());
        assert_eq!(preserved.unwrap(), b"existing");
        std::fs::remove_file(&path).unwrap();
        let failure = super::write_new_download(&path, |_| Err("interrupted".into()));
        assert_eq!(failure.unwrap_err(), "interrupted");
        assert!(!path.exists());
        std::fs::remove_dir(directory).unwrap();
    }
    use super::{
        asset_matches_platform, digest_matches, error_chain, is_ready_line, parse_args_from,
        parse_sha256, parse_version, progress_state, read_limited, recent_files_from,
        replace_request, safe_absolute_path, select_release, supervise_child,
        trusted_production_host, validate_windows_update_paths, GithubRelease, PendingRequest,
        ReleaseAsset, RuntimeEvent, UpdatePlatform, WelcomeLifetime, ATTENTION_GRACE_SECONDS,
        CONNECT_TIMEOUT, DOWNLOAD_LIMIT, EXIT_PENDING, READY_MARKER, REQUEST_TIMEOUT, SUBMIT_DELAY,
        UPDATE_USER_AGENT, WINDOWS_UPDATER_SCRIPT,
    };
    use std::fs;
    use std::io::Cursor;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
    use std::sync::{mpsc, Arc};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    /// "Installed version" names the build the way today's app does (ui.py
    /// `_build_identity`): manifest, then the checkout's HEAD, then the launcher's variable.
    #[test]
    fn installed_version_reads_the_manifest_then_the_checkout_head() {
        use super::build_identity;
        let root = temporary_dir("identity");
        assert_eq!(build_identity(Some(&root), None), None);
        assert_eq!(
            build_identity(Some(&root), Some("0.4.7")).as_deref(),
            Some("0.4.7")
        );
        // A source checkout on a branch, the ref packed.
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::write(root.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(
            root.join(".git/packed-refs"),
            "# pack-refs\n0579bcd12aaaabbbbccccddddeeeeffff0000111 refs/heads/main\n",
        )
        .unwrap();
        assert_eq!(
            build_identity(Some(&root), None).as_deref(),
            Some("0579bcd1 (source checkout)")
        );
        // A loose ref wins over the packed one.
        fs::create_dir_all(root.join(".git/refs/heads")).unwrap();
        fs::write(root.join(".git/refs/heads/main"), "83dd9c65b0000\n").unwrap();
        assert_eq!(
            build_identity(Some(&root), Some("0.4.7")).as_deref(),
            Some("83dd9c65 (source checkout)")
        );
        // A worktree: `.git` is a file naming its git dir; detached HEAD.
        let wt = root.join("wt");
        fs::create_dir_all(root.join("gitdirs/wt")).unwrap();
        fs::create_dir_all(&wt).unwrap();
        fs::write(wt.join(".git"), "gitdir: ../gitdirs/wt\n").unwrap();
        fs::write(root.join("gitdirs/wt/HEAD"), "c17dea1d7abc\n").unwrap();
        assert_eq!(
            build_identity(Some(&wt), None).as_deref(),
            Some("c17dea1d (source checkout)")
        );
        // A packaged release: its manifest wins over the checkout.
        fs::create_dir_all(root.join("packaging")).unwrap();
        fs::write(
            root.join("packaging/release-manifest.json"),
            r#"{"identity":{"version":"0.5.0","source_revision":"afa61f7c0123"}}"#,
        )
        .unwrap();
        assert_eq!(
            build_identity(Some(&root), None).as_deref(),
            Some("0.5.0 afa61f7c")
        );
        fs::remove_dir_all(root).unwrap();
    }

    /// A macOS app: the welcome in `Contents/MacOS` finds the manifest in
    /// `Contents/Resources/packaging` and names the release.
    #[test]
    fn macos_app_manifest_in_resources_names_the_release() {
        use super::{application_root_from, build_identity};
        let root = temporary_dir("macapp");
        let contents = root.join("Narwhal 3D.app/Contents");
        fs::create_dir_all(contents.join("MacOS")).unwrap();
        fs::create_dir_all(contents.join("Resources/packaging")).unwrap();
        fs::write(
            contents.join("Resources/packaging/release-manifest.json"),
            r#"{"identity":{"version":"0.5.0","source_revision":"65d8ff2fd3d0"}}"#,
        )
        .unwrap();
        let welcome = contents.join("MacOS/narwhal-welcome");
        let found = application_root_from([Some(welcome.as_path())]).unwrap();
        assert_eq!(found, contents.join("Resources"));
        assert_eq!(
            build_identity(Some(&found), None).as_deref(),
            Some("0.5.0 65d8ff2f")
        );
        fs::remove_dir_all(root).unwrap();
    }

    fn temporary_dir(label: &str) -> std::path::PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "narwhal-welcome-test-{label}-{}-{stamp}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn parser_forwards_only_arguments_after_separator() {
        let config = parse_args_from(
            [
                "--runtime",
                "/runtime",
                "--bootstrap",
                "/bootstrap.py",
                "--",
                "a.3dm",
                "--flag",
            ]
            .into_iter()
            .map(std::ffi::OsString::from),
        )
        .unwrap();
        assert_eq!(config.runtime, Path::new("/runtime"));
        assert_eq!(config.bootstrap, Path::new("/bootstrap.py"));
        assert_eq!(config.forwarded, ["a.3dm", "--flag"]);
        assert!(parse_args_from(["unexpected".into()]).is_err());
    }

    #[test]
    fn release_check_waits_long_enough_for_a_slow_connection() {
        assert!(CONNECT_TIMEOUT >= Duration::from_secs(10));
        assert!(REQUEST_TIMEOUT > CONNECT_TIMEOUT);
    }

    #[test]
    fn error_chain_names_every_cause() {
        #[derive(Debug)]
        struct Wrapper(std::io::Error);
        impl std::fmt::Display for Wrapper {
            fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("error sending request")
            }
        }
        impl std::error::Error for Wrapper {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                Some(&self.0)
            }
        }
        let wrapped = Wrapper(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "timed out",
        ));
        assert_eq!(error_chain(&wrapped), "error sending request: timed out");
    }

    #[test]
    fn versions_compare_only_well_formed_zero_four_and_zero_five_releases() {
        assert_eq!(parse_version("0.4.4"), Some([0, 4, 4]));
        assert_eq!(parse_version("v0.4.5-preview.1"), Some([0, 4, 5]));
        assert!(parse_version("0.4.5") > parse_version("0.4.4"));
        assert_eq!(parse_version("0.5.0"), Some([0, 5, 0]));
        assert_eq!(parse_version("v0.5.2-rc.1"), Some([0, 5, 2]));
        assert!(parse_version("0.5.0") > parse_version("0.4.15"));
        for malformed in [
            "0.6.0", "1.0.0", "0.3.9", "0.5", "0.5.x", "", "v", "0.5.0.1",
        ] {
            assert_eq!(parse_version(malformed), None, "{malformed}");
        }
        assert_eq!(parse_version("0.4"), None);
        assert_eq!(parse_version("0.4.5.1"), None);
        assert_eq!(env!("CARGO_PKG_VERSION"), "0.5.2");
        assert!(UPDATE_USER_AGENT.contains(env!("CARGO_PKG_VERSION")));
    }

    fn asset(name: &str, size: u64, digest: Option<&str>) -> ReleaseAsset {
        ReleaseAsset {
            name: name.to_owned(),
            browser_download_url:
                "https://github.com/ContributionRich/Narwhal3D/releases/download/v0.4.5/asset"
                    .to_owned(),
            digest: digest.map(str::to_owned),
            size,
        }
    }

    fn release(tag: &str, assets: Vec<ReleaseAsset>) -> GithubRelease {
        GithubRelease {
            tag_name: tag.to_owned(),
            name: format!("Narwhal {tag}"),
            body: "Small release notes".to_owned(),
            html_url: format!("https://github.com/ContributionRich/Narwhal3D/releases/tag/{tag}"),
            draft: false,
            assets,
        }
    }

    #[test]
    fn v44_update_results_never_confuse_missing_or_unsafe_assets_with_current() {
        use super::{classify_update, UpdateStatus};
        let digest = format!("sha256:{}", "ab".repeat(32));
        for (platform, filename) in [
            (
                UpdatePlatform::LinuxX86_64,
                "Narwhal_3D-0.4.8-x86_64.AppImage",
            ),
            (
                UpdatePlatform::WindowsX86_64,
                "Narwhal_3D-0.4.8-Windows-x86_64.zip",
            ),
        ] {
            let good = release("v0.4.8", vec![asset(filename, 10, Some(&digest))]);
            let check =
                |releases: &[GithubRelease]| classify_update(releases, "0.4.7", platform, false);
            assert_eq!(check(&[]).status, UpdateStatus::Unavailable);
            assert_eq!(
                check(&[release("v0.4.7", vec![])]).status,
                UpdateStatus::Current
            );
            assert_eq!(
                check(&[release("v0.5.0", vec![])]).status,
                UpdateStatus::Unavailable
            );
            assert_eq!(
                check(&[release("v0.4.8", vec![])]).status,
                UpdateStatus::Unavailable
            );
            assert_eq!(
                check(std::slice::from_ref(&good)).status,
                UpdateStatus::Available
            );
            assert_eq!(
                check(std::slice::from_ref(&good)).release.unwrap().version,
                "0.4.8"
            );
            let mut draft = good.clone();
            draft.draft = true;
            assert_eq!(check(&[draft]).status, UpdateStatus::Unavailable);
            for bad_asset in [
                asset(filename, 10, None),
                asset(filename, 0, Some(&digest)),
                asset(filename, DOWNLOAD_LIMIT + 1, Some(&digest)),
                asset(filename, 10, Some("sha256:bad")),
                ReleaseAsset {
                    browser_download_url: "https://untrusted.invalid/update".to_owned(),
                    ..asset(filename, 10, Some(&digest))
                },
            ] {
                let result = check(&[release("v0.4.8", vec![bad_asset])]);
                assert_eq!(result.status, UpdateStatus::Unsafe);
                assert!(result.release.is_none());
            }
            let newer_unusable = release("v0.4.9", vec![asset(filename, 10, None)]);
            assert_eq!(check(&[good, newer_unusable]).status, UpdateStatus::Unsafe);
        }
    }

    #[test]
    fn v44_status_copy_and_release_actions_are_explicit() {
        use super::UpdateStatus::*;
        for (state, label, releases) in [
            (Idle, "Update status not checked", false),
            (Checking, "Checking for updates…", false),
            (Unavailable, "Update check unavailable", true),
            (Unsafe, "Unable to check securely", true),
            (Current, "You're up to date", false),
            (Available, "Update available", true),
            (Updating, "Preparing update…", false),
        ] {
            assert_eq!(state.label(), label);
            assert_eq!(state.shows_releases(), releases);
        }
    }

    #[test]
    fn release_selection_requires_newer_version_platform_asset_digest_and_size() {
        let digest = format!("sha256:{}", "ab".repeat(32));
        let releases = vec![
            release(
                "v0.4.4",
                vec![asset("Narwhal_3D-0.4.4-x86_64.AppImage", 10, Some(&digest))],
            ),
            release(
                "v0.4.6",
                vec![asset(
                    "Narwhal_3D-0.4.6-Windows-x86_64.zip",
                    10,
                    Some(&digest),
                )],
            ),
            release(
                "v0.4.7",
                vec![asset(
                    "Narwhal_3D-0.4.7-x86_64.AppImage",
                    DOWNLOAD_LIMIT + 1,
                    Some(&digest),
                )],
            ),
            release(
                "v0.4.8",
                vec![asset("Narwhal_3D-0.4.8-x86_64.AppImage", 10, None)],
            ),
            release(
                "v0.4.5",
                vec![asset("Narwhal_3D-0.4.5-x86_64.AppImage", 10, Some(&digest))],
            ),
        ];
        let linux = select_release(&releases, "0.4.4", UpdatePlatform::LinuxX86_64).unwrap();
        assert_eq!(linux.version, "0.4.5");
        assert!(linux.asset.name.ends_with("-x86_64.AppImage"));
        let windows = select_release(&releases, "0.4.4", UpdatePlatform::WindowsX86_64).unwrap();
        assert_eq!(windows.version, "0.4.6");
        assert!(windows.asset.name.ends_with("-Windows-x86_64.zip"));
    }

    #[test]
    fn digest_parser_is_exact_and_case_insensitive_only_for_hex() {
        let digest = format!("sha256:{}", "aB".repeat(32));
        assert_eq!(parse_sha256(&digest), Some([0xab; 32]));
        assert_eq!(parse_sha256(&format!("SHA256:{}", "ab".repeat(32))), None);
        assert_eq!(parse_sha256(&format!("sha256:{}", "ab".repeat(31))), None);
        assert_eq!(parse_sha256(&format!("sha256:{}zz", "ab".repeat(31))), None);
        assert!(digest_matches(&[0xab; 32], &[0xab; 32]));
        assert!(!digest_matches(&[0xab; 32], &[0xac; 32]));
    }

    #[test]
    fn bounded_reader_rejects_one_byte_over_limit() {
        assert_eq!(
            read_limited(Cursor::new(vec![1_u8; 4]), 4).unwrap(),
            vec![1_u8; 4]
        );
        assert!(read_limited(Cursor::new(vec![1_u8; 5]), 4).is_err());
    }

    #[test]
    fn production_redirect_hosts_are_explicitly_bounded() {
        assert!(trusted_production_host(Some("api.github.com")));
        assert!(trusted_production_host(Some("github.com")));
        assert!(trusted_production_host(Some(
            "release-assets.githubusercontent.com"
        )));
        assert!(!trusted_production_host(Some("github.com.example.invalid")));
        assert!(!trusted_production_host(Some("example.invalid")));
        assert!(!trusted_production_host(None));
    }

    #[test]
    fn platform_asset_names_are_exact() {
        assert!(asset_matches_platform(
            "Narwhal_3D-0.4.5-x86_64.AppImage",
            UpdatePlatform::LinuxX86_64
        ));
        assert!(!asset_matches_platform(
            "Narwhal_3D-0.4.5-aarch64.AppImage",
            UpdatePlatform::LinuxX86_64
        ));
        assert!(asset_matches_platform(
            "Narwhal_3D-0.4.5-Windows-x86_64.zip",
            UpdatePlatform::WindowsX86_64
        ));
        assert!(!asset_matches_platform(
            "source-Windows-x86_64.zip",
            UpdatePlatform::WindowsX86_64
        ));
    }

    #[test]
    fn v05_windows_assets_match_their_own_package_format_only() {
        use super::{validate_windows_update_format, windows_update_platform};
        assert_eq!(
            windows_update_platform(Some("windows-setup")),
            UpdatePlatform::WindowsSetup
        );
        let zip = "Narwhal_3D-0.5.0-Windows-x86_64.zip";
        let setup = "Narwhal_3D-0.5.0-Windows-x86_64-Setup.exe";
        let portable = "Narwhal_3D-0.5.0-Windows-x86_64.exe";
        for (name, platform, expected) in [
            (zip, UpdatePlatform::WindowsX86_64, true),
            (setup, UpdatePlatform::WindowsX86_64, false),
            (setup, UpdatePlatform::WindowsSetup, true),
            (zip, UpdatePlatform::WindowsSetup, false),
            (portable, UpdatePlatform::WindowsSetup, false),
            (setup, UpdatePlatform::WindowsPortableExe, false),
            (
                "Narwhal_3D-0.5.0-Windows-x86_64-exact.zip",
                UpdatePlatform::WindowsX86_64,
                false,
            ),
            (
                "source-Windows-x86_64-Setup.exe",
                UpdatePlatform::WindowsSetup,
                false,
            ),
        ] {
            assert_eq!(
                asset_matches_platform(name, platform),
                expected,
                "{name} {platform:?}"
            );
        }
        // An installed copy is never rewritten by the ZIP updater.
        assert!(validate_windows_update_format(Some("windows-setup")).is_err());
    }

    #[test]
    fn v05_updates_from_0_4_x_are_explicit() {
        use super::{classify_update, UpdateStatus};
        let digest = format!("sha256:{}", "ab".repeat(32));
        let appimage = |v: &str| {
            asset(
                &format!("Narwhal_3D-{v}-x86_64.AppImage"),
                10,
                Some(&digest),
            )
        };
        let v05 = release("v0.5.0", vec![appimage("0.5.0")]);
        let v0415 = release("v0.4.15", vec![appimage("0.4.15")]);
        let linux = UpdatePlatform::LinuxX86_64;
        // A 0.4.x launcher built from this source sees 0.5.0 as a real, newer update.
        let check = classify_update(&[v0415.clone(), v05.clone()], "0.4.15", linux, false);
        assert_eq!(check.status, UpdateStatus::Available);
        assert_eq!(check.release.unwrap().version, "0.5.0");
        // 0.5.0 is current against a feed of itself, or itself plus retired 0.4.x releases.
        assert_eq!(
            classify_update(&[v05.clone()], "0.5.0", linux, false).status,
            UpdateStatus::Current
        );
        assert_eq!(
            classify_update(&[v0415, v05.clone()], "0.5.0", linux, false).status,
            UpdateStatus::Current
        );
        // A tag outside the accepted lines fails closed instead of being skipped.
        let v06 = release("v0.6.0", vec![appimage("0.6.0")]);
        assert_eq!(
            classify_update(&[v05, v06], "0.5.0", linux, false).status,
            UpdateStatus::Unavailable
        );
        // Shipped 0.4.x launchers parsed only 0.4 tags, so they report "Update check
        // unavailable" once v0.5.0 exists: users download 0.5 once by hand.
    }

    #[test]
    fn portable_exe_updates_never_select_zip_assets() {
        use super::windows_update_platform;
        assert_eq!(
            windows_update_platform(Some("windows-portable-exe")),
            UpdatePlatform::WindowsPortableExe
        );
        assert_eq!(
            windows_update_platform(Some("windows-portable")),
            UpdatePlatform::WindowsX86_64
        );
        assert_eq!(windows_update_platform(None), UpdatePlatform::WindowsX86_64);
        assert!(asset_matches_platform(
            "Narwhal_3D-0.4.9-Windows-x86_64.exe",
            UpdatePlatform::WindowsPortableExe
        ));
        assert!(!asset_matches_platform(
            "Narwhal_3D-0.4.9-Windows-x86_64.zip",
            UpdatePlatform::WindowsPortableExe
        ));
        assert!(!asset_matches_platform(
            "Narwhal_3D-0.4.9-Windows-x86_64.exe",
            UpdatePlatform::WindowsX86_64
        ));
    }

    #[test]
    fn windows_updater_uses_literal_parameters_and_rejects_unsafe_paths() {
        assert!(
            super::validate_windows_update_format(Some("windows-portable-exe"))
                .unwrap_err()
                .contains("ZIP updater cannot")
        );
        assert!(super::validate_windows_update_format(Some("windows-portable")).is_ok());
        assert!(super::validate_windows_update_format(None).is_ok());
        assert!(WINDOWS_UPDATER_SCRIPT.contains("Wait-Process -Id $WelcomePid"));
        assert!(
            WINDOWS_UPDATER_SCRIPT.contains("[System.IO.Compression.ZipFile]::OpenRead($Archive)")
        );
        assert!(WINDOWS_UPDATER_SCRIPT.contains("$Name.Contains('\\')"));
        assert!(WINDOWS_UPDATER_SCRIPT.contains("$Part -eq '..'"));
        assert!(WINDOWS_UPDATER_SCRIPT.contains("Unsafe update ZIP path"));
        assert!(WINDOWS_UPDATER_SCRIPT.contains("Duplicate update ZIP path"));
        assert!(WINDOWS_UPDATER_SCRIPT.contains("Update ZIP expands beyond the safe limit"));
        assert!(WINDOWS_UPDATER_SCRIPT.contains("-Attributes ReparsePoint"));
        assert!(WINDOWS_UPDATER_SCRIPT.contains("Expand-Archive -LiteralPath $Archive"));
        assert!(WINDOWS_UPDATER_SCRIPT.contains("Move-Item -LiteralPath $Target"));
        assert!(!WINDOWS_UPDATER_SCRIPT.contains("Invoke-Expression"));
        assert!(!WINDOWS_UPDATER_SCRIPT.contains("Start-Process"));
        let archive = Path::new("/tmp/update.zip");
        let target = Path::new("/opt/Narwhal 3D");
        let staging = Path::new("/opt/.narwhal-stage");
        let backup = Path::new("/opt/.narwhal-backup");
        assert!(validate_windows_update_paths([archive, target, staging, backup]).is_ok());
        assert!(validate_windows_update_paths([archive, target, target, backup]).is_err());
        assert!(!safe_absolute_path(Path::new("relative/package")));
        assert!(!safe_absolute_path(Path::new("/tmp/bad\npath")));
    }

    #[test]
    fn metal_startup_requires_backend_and_layout_in_either_order() {
        let backend = "[narwhal3d] continuous presentation backend: METAL";
        let layout = "[narwhal3d] layout presentation ready";
        for (first, second) in [(backend, layout), (layout, backend)] {
            let mut readiness = super::RuntimeReadiness::default();
            assert!(!readiness.observe(first));
            assert!(readiness.observe(second));
            assert!(!readiness.observe(second));
        }
        let mut other = super::RuntimeReadiness::default();
        assert!(!other.observe(layout));
        assert!(!other.observe("[narwhal3d] continuous presentation backend: OPENGL"));
        assert!(!other.observe(&format!("prefix {backend}")));
    }

    #[test]
    fn watchdog_startup_waits_for_both_signals_and_announces_once() {
        let watchdog = "[narwhal3d] first presentation released (watchdog)";
        let layout = "[narwhal3d] layout presentation ready";
        for (first, second) in [(watchdog, layout), (layout, watchdog)] {
            let mut readiness = super::RuntimeReadiness::default();
            assert!(!readiness.observe(first));
            assert!(!readiness.observe("[narwhal3d] presentation watchdog releasing incomplete UI"));
            assert!(readiness.observe(second));
            assert!(!readiness.observe(second));
            assert!(!readiness.observe(READY_MARKER));
        }
        let mut normal = super::RuntimeReadiness::default();
        assert!(normal.observe(READY_MARKER));
        assert!(!normal.observe(READY_MARKER));
        let mut unrelated = super::RuntimeReadiness::default();
        assert!(!unrelated.observe(&format!("prefix {watchdog}")));
        assert!(!unrelated.observe(&format!("{layout} suffix")));
    }

    #[test]
    fn readiness_marker_must_match_the_complete_line() {
        assert!(is_ready_line(READY_MARKER));
        assert!(!is_ready_line(&format!("prefix {READY_MARKER}")));
        assert!(!is_ready_line(
            "[narwhal3d] first presentation released (watchdog)"
        ));
    }

    #[test]
    fn lifetime_holds_for_attention_and_manual_close_is_authoritative() {
        let start = Instant::now();
        let mut lifetime = WelcomeLifetime::default();

        lifetime.maybe_start_auto_fade(false, Duration::from_secs(10), start);
        assert!(lifetime.fade_started.is_none());
        lifetime.maybe_start_auto_fade(true, Duration::from_millis(1799), start);
        assert!(lifetime.fade_started.is_none());
        lifetime.maybe_start_auto_fade(true, Duration::from_millis(1800), start);
        assert_eq!(lifetime.fade_started, Some(start));

        let reentered = start + Duration::from_millis(100);
        lifetime.note_attention(reentered, false);
        assert_eq!(lifetime.last_attention, Some(reentered));
        assert!(!lifetime.engaged);
        assert!(lifetime.fade_started.is_none());
        lifetime.maybe_start_auto_fade(true, Duration::from_secs(10), reentered);
        assert!(lifetime.fade_started.is_none());

        let after_grace =
            reentered + Duration::from_secs_f32(ATTENTION_GRACE_SECONDS) + Duration::from_millis(1);
        lifetime.maybe_start_auto_fade(true, Duration::from_secs(10), after_grace);
        assert_eq!(lifetime.fade_started, Some(after_grace));

        let interacted = after_grace + Duration::from_millis(50);
        lifetime.note_attention(interacted, true);
        assert!(lifetime.engaged);
        assert!(lifetime.fade_started.is_none());
        lifetime.maybe_start_auto_fade(
            true,
            Duration::from_secs(30),
            interacted + Duration::from_secs(30),
        );
        assert!(lifetime.fade_started.is_none());

        lifetime.dismiss();
        assert!(lifetime.dismissed);
        lifetime.note_attention(interacted + Duration::from_secs(31), true);
        assert!(lifetime.dismissed && lifetime.engaged);
        assert_eq!(lifetime.fade_alpha(interacted), 0.0);
    }

    #[test]
    fn pending_request_waits_for_a_hidden_cycle_before_publication() {
        let root = temporary_dir("pending-publisher");
        let request = root.join("welcome.request");
        let start = Instant::now();
        let pending = PendingRequest::prepare(&request, "new", Some("Feet"), start).unwrap();
        assert!(!request.exists());
        assert!(!pending.is_due(start + SUBMIT_DELAY - Duration::from_millis(1)));
        assert!(pending.is_due(start + SUBMIT_DELAY));
        assert_eq!(pending.publish(&request).unwrap(), "new");
        assert_eq!(fs::read_to_string(&request).unwrap(), "new\nFeet\n");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pending_request_preparation_failure_cannot_publish() {
        let root = temporary_dir("failed-publisher");
        let request = root.join("missing").join("welcome.request");
        assert!(PendingRequest::prepare(&request, "open-dialog", None, Instant::now()).is_err());
        assert!(!request.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn request_publisher_replaces_an_existing_choice_portably() {
        let root = temporary_dir("publisher");
        let request = root.join("welcome.request");
        let temporary = root.join("welcome.tmp");
        fs::write(&request, "old\n").unwrap();
        fs::write(&temporary, "new\n").unwrap();
        replace_request(&temporary, &request).unwrap();
        assert_eq!(fs::read_to_string(&request).unwrap(), "new\n");
        assert!(!temporary.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pending_request_refuses_what_the_bridge_cannot_carry_out() {
        let root = temporary_dir("refused-publisher");
        let request = root.join("welcome.request");
        for (action, argument) in [("new", Some("Furlongs")), ("new", None), ("save", None)] {
            let error = PendingRequest::prepare(&request, action, argument, Instant::now())
                .err()
                .expect("refused");
            assert!(
                error.to_string().contains("welcome request refused"),
                "{error}"
            );
        }
        assert!(!request.exists() && !request.with_extension("tmp").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn ready_progress_is_complete_and_not_animated() {
        assert_eq!(progress_state(true, Duration::from_secs(10)), (1.0, false));
        let (progress, animate) = progress_state(false, Duration::from_millis(500));
        assert!((0.04..1.0).contains(&progress));
        assert!(animate);
    }

    #[cfg(unix)]
    #[test]
    fn supervisor_reports_a_natural_nonzero_child_exit() {
        let child = std::process::Command::new("sh")
            .args(["-c", "exit 7"])
            .spawn()
            .unwrap();
        let (sender, events) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let code = Arc::new(AtomicI32::new(EXIT_PENDING));
        supervise_child(child, sender, cancel, Arc::clone(&code));
        assert!(matches!(events.recv().unwrap(), RuntimeEvent::Exited(7)));
        assert_eq!(code.load(Ordering::Acquire), 7);
    }

    #[cfg(unix)]
    #[test]
    fn supervisor_kills_and_reaps_an_abandoned_child() {
        let child = std::process::Command::new("sh")
            .args(["-c", "exec sleep 30"])
            .spawn()
            .unwrap();
        let (sender, events) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(true));
        let code = Arc::new(AtomicI32::new(EXIT_PENDING));
        supervise_child(child, sender, cancel, Arc::clone(&code));
        assert!(matches!(events.recv().unwrap(), RuntimeEvent::Exited(_)));
        assert_ne!(code.load(Ordering::Acquire), EXIT_PENDING);
    }

    #[test]
    fn recent_reader_tolerates_missing_and_corrupt_json_and_filters_files() {
        let root = temporary_dir("recent");
        let recent = root.join("recent.json");
        assert!(recent_files_from(&recent).is_empty());
        fs::write(&recent, "not json").unwrap();
        assert!(recent_files_from(&recent).is_empty());
        let model = root.join("kept.3dm");
        fs::write(&model, b"model").unwrap();
        let missing = root.join("missing.3dm");
        fs::write(
            &recent,
            serde_json::json!({"items": [model, missing]}).to_string(),
        )
        .unwrap();
        assert_eq!(recent_files_from(&recent), [root.join("kept.3dm")]);
        // Welcome view cap (8) applied over the shared narwhal-startup reader.
        let mut many = Vec::new();
        for index in 0..10 {
            let entry = root.join(format!("m{index}.3dm"));
            fs::write(&entry, b"model").unwrap();
            many.push(entry);
        }
        fs::write(&recent, serde_json::json!({"items": many}).to_string()).unwrap();
        assert_eq!(recent_files_from(&recent), many[..8]);
        fs::remove_dir_all(root).unwrap();
    }
}
