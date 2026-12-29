//! OURS: fixed MCP runtime resolution and sanitized application-environment
//! planning for the trusted stdio launcher (`narwhal-automation --mcp-launch`; the Python launcher is deleted).
//!
//! This module owns the policy that used to live in the Python launcher
//! (`_executable`, `product_version`, `resolve_runtime`,
//! `application_environment`). The Python host remains the process supervisor:
//! it asks this planner for a plan over an explicit root/platform/environ/fs
//! request and executes the returned plan. The planner reads no process
//! environment of its own, never selects an executable from `PATH` or from
//! `NARWHAL_AUTOMATION_SERVER`, and only probes the fixed packaged locations
//! (plus the ordered native-core search) under the explicit root.
//!
//! Wire contract (`--mcp-launch-plan`, see [`run_cli`]): one JSON request on
//! stdin, exactly one JSON reply line on stdout, nothing on stderr. Reply is
//! `{"ok":true,"value":{...}}` (exit 0) or `{"ok":false,"error":"<static>"}`
//! (exit 1). Error strings are static launcher messages, never values from
//! the request, the filesystem, or the process environment.

use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    path::{Path, PathBuf},
};

/// CLI flag selecting planner mode on the bundled automation binary.
pub const CLI_FLAG: &str = "--mcp-launch-plan";
/// Bound on one planner request packet.
pub const MAX_REQUEST: usize = 4 * 1024 * 1024;
/// Version manifests are read with the same 1 MiB cap as the Python launcher
/// (read one byte past the cap to detect oversize input).
const MAX_MANIFEST: usize = 1_048_576;
/// Static opt-in carried into the generated application environment.
pub const OPT_IN: &str = "new-app-read-only-v1";
/// The reviewed-modeling opt-in (`--mcp-launch --modeling`).
pub const OPT_IN_MODELING: &str = "new-app-reviewed-modeling-v1";

pub const ERR_MISSING_EXECUTABLE: &str =
    "required bundled executable missing; ask Main to package the automation runtime";
pub const ERR_INVALID_MANIFEST: &str = "invalid package version manifest";
pub const ERR_INVALID_VERSION: &str = "invalid product version";
pub const ERR_BOOTSTRAP_MISSING: &str = "normal application bootstrap missing";
pub const ERR_UNSUPPORTED_PLATFORM: &str = "unsupported application runtime platform";
pub const ERR_WINDOWS_PARAMS: &str = "Windows loopback bridge parameters required";
pub const ERR_INVALID_REQUEST: &str = "invalid launch plan request";

/// A resolved fixed runtime: every path is derived from the explicit root
/// and runtime key, never from `PATH` or the request environment.
#[derive(Clone, Debug, PartialEq)]
pub struct RuntimePlan {
    pub root: PathBuf,
    pub app: PathBuf,
    pub server: PathBuf,
    pub bootstrap: PathBuf,
    pub key: String,
    pub version: String,
}

fn is_windows_key(key: &str) -> bool {
    key.starts_with("windows-")
}

/// First existing executable candidate wins; the order is the fixed packaged
/// precedence. On non-Unix targets executability is file existence (the
/// bundled names already carry the platform suffix).
pub fn executable(candidates: &[PathBuf]) -> Result<PathBuf, &'static str> {
    for path in candidates {
        if path.is_file() && is_executable(path) {
            return Ok(path.clone());
        }
    }
    Err(ERR_MISSING_EXECUTABLE)
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .map(|m| m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        true
    }
}

fn valid_version(version: &str) -> bool {
    // `[0-9A-Za-z][0-9A-Za-z._+-]{0,127}` as a full match.
    let mut chars = version.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphanumeric() => {}
        _ => return false,
    }
    version.len() <= 128
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
}

/// Product version from the explicit environment, else the packaged release
/// manifest under `root`, else `source-unversioned`. A macOS app bundle root is
/// its `Contents/` folder, so the manifest is also looked up under `Resources/`.
/// The manifest read is capped at [`MAX_MANIFEST`] bytes.
pub fn product_version(
    root: &Path,
    environ: &BTreeMap<String, String>,
) -> Result<String, &'static str> {
    if let Some(version) = environ.get("NARWHAL3D_VERSION") {
        if !valid_version(version) {
            return Err(ERR_INVALID_VERSION);
        }
        return Ok(version.clone());
    }
    let manifest = [
        root.join("packaging/release-manifest.json"),
        root.join("Resources/packaging/release-manifest.json"),
    ]
    .into_iter()
    .find(|path| path.is_file());
    let Some(manifest) = manifest else {
        return Ok("source-unversioned".to_owned());
    };
    let bytes = read_capped(&manifest)?;
    if bytes.len() > MAX_MANIFEST {
        return Err(ERR_INVALID_MANIFEST);
    }
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| ERR_INVALID_MANIFEST)?;
    let version = value
        .get("identity")
        .and_then(|identity| identity.get("version"))
        .ok_or(ERR_INVALID_MANIFEST)?;
    let version = version.as_str().ok_or(ERR_INVALID_VERSION)?;
    if !valid_version(version) {
        return Err(ERR_INVALID_VERSION);
    }
    Ok(version.to_owned())
}

fn read_capped(path: &Path) -> Result<Vec<u8>, &'static str> {
    let file = std::fs::File::open(path).map_err(|_| ERR_INVALID_MANIFEST)?;
    let mut bytes = Vec::new();
    file.take((MAX_MANIFEST + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| ERR_INVALID_MANIFEST)?;
    Ok(bytes)
}

/// Resolve the fixed runtime under `root` for the explicit runtime `key`.
/// No `/tmp` build output is a production fallback. Checks run in the Python
/// launcher's order: server, application, bootstrap, then product version.
pub fn resolve_runtime(
    root: &Path,
    key: &str,
    environ: &BTreeMap<String, String>,
) -> Result<RuntimePlan, &'static str> {
    let root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let windows = is_windows_key(key);
    let server_name = if windows {
        "narwhal-automation.exe"
    } else {
        "narwhal-automation"
    };
    let server = executable(&[
        root.join("runtime").join(key).join("bin").join(server_name),
        root.join("artifacts/automation")
            .join(key)
            .join(server_name),
    ])?;
    let mut app_candidates: Vec<PathBuf> = if windows {
        vec![
            root.join("tools/blender-patched/blender.exe"),
            root.join("tools/blender-5.2.2-windows-x64/blender.exe"),
        ]
    } else {
        vec![root.join("tools/blender-patched/blender")]
    };
    if key == "linux-x86_64" {
        app_candidates.push(root.join("tools/blender-5.2.2-linux-x64/blender"));
    }
    let app = executable(&app_candidates)?;
    let bootstrap = root.join("launch/bootstrap.py");
    if !bootstrap.is_file() {
        return Err(ERR_BOOTSTRAP_MISSING);
    }
    let version = product_version(&root, environ)?;
    Ok(RuntimePlan {
        root,
        app,
        server,
        bootstrap,
        key: key.to_owned(),
        version,
    })
}

/// Insertion-ordered environment builder mirroring Python dict `update`
/// semantics (first insertion position wins, later value overwrites).
struct OrderedEnv {
    pairs: Vec<(String, String)>,
}

impl OrderedEnv {
    fn new() -> Self {
        Self { pairs: Vec::new() }
    }
    fn set(&mut self, key: &str, value: String) {
        if let Some(existing) = self.pairs.iter_mut().find(|(k, _)| k == key) {
            existing.1 = value;
        } else {
            self.pairs.push((key.to_owned(), value));
        }
    }
}

fn path_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// The directory holding the resolved native executables. A macOS app bundle is
/// rooted at `Contents/` with both `narwhal-host` and `narwhal-automation` in
/// `Contents/MacOS`; staged development and packaged runtimes use
/// `runtime/<key>/bin`. The server path is fixed and trusted by resolution.
pub fn runtime_bin_dir(runtime: &RuntimePlan) -> PathBuf {
    let bundle_bin = runtime.root.join("MacOS");
    if runtime.key.starts_with("macos-") && runtime.server.parent() == Some(bundle_bin.as_path()) {
        bundle_bin
    } else {
        runtime.root.join("runtime").join(&runtime.key).join("bin")
    }
}

/// Build the sanitized environment for the private visible application.
///
/// No inherited provider tokens, `PYTHONPATH`, `LD_PRELOAD`, shell hooks,
/// startup-document/welcome requests or executable overrides cross over:
/// only the fixed keep-list for the platform is copied from `environ`, then
/// the private preferences/log/data paths and fixed core lookup are applied.
/// `path_separator` is the host `os.pathsep` passed explicitly by the
/// launcher (`:` on POSIX, `;` on Windows).
#[allow(clippy::too_many_arguments)]
pub fn application_environment(
    runtime: &RuntimePlan,
    private_dir: &Path,
    fd: Option<i64>,
    nonce: &str,
    environ: &BTreeMap<String, String>,
    bridge_addr: Option<&str>,
    lifetime_addr: Option<&str>,
    token: Option<&str>,
    path_separator: char,
) -> Result<Vec<(String, String)>, &'static str> {
    let windows = is_windows_key(&runtime.key);
    let keep: &[&str] = if windows {
        &[
            "SYSTEMROOT",
            "WINDIR",
            "COMSPEC",
            "USERPROFILE",
            "LOCALAPPDATA",
            "APPDATA",
            "TEMP",
            "TMP",
            "NUMBER_OF_PROCESSORS",
            "PROCESSOR_ARCHITECTURE",
            "PATHEXT",
        ]
    } else {
        &[
            "HOME",
            "USER",
            "LOGNAME",
            "DISPLAY",
            "WAYLAND_DISPLAY",
            "XAUTHORITY",
            "XDG_RUNTIME_DIR",
            "LANG",
            "LC_ALL",
            "LC_CTYPE",
            "TZ",
        ]
    };
    let mut env = OrderedEnv::new();
    for key in keep {
        if let Some(value) = environ.get(*key) {
            env.set(key, value.clone());
        }
    }
    let bin_dir = runtime_bin_dir(runtime);
    let path_val = if windows {
        let sys_root = environ
            .get("SYSTEMROOT")
            .map_or(r"C:\Windows", String::as_str);
        let system32 = path_string(&Path::new(sys_root).join("System32"));
        format!(
            "{}{}{}{}{}",
            path_string(&bin_dir),
            path_separator,
            system32,
            path_separator,
            sys_root
        )
    } else {
        format!("{}{path_separator}/usr/bin:/bin", path_string(&bin_dir))
    };
    let private = |join: &str| path_string(&private_dir.join(join));
    env.set("PATH", path_val);
    env.set("XDG_CONFIG_HOME", private("config"));
    env.set("XDG_DATA_HOME", private("data"));
    env.set("XDG_CACHE_HOME", private("cache"));
    // Recent/recovery paths use this override, not XDG_DATA_HOME alone.
    env.set(
        "NARWHAL3D_DATA_DIR",
        path_string(&private_dir.join("data").join("narwhal3d")),
    );
    env.set("NARWHAL3D_SETTINGS_FILE", private("preferences.json"));
    env.set("NARWHAL3D_LOG_DIR", private("logs"));
    env.set("NARWHAL3D_VERSION", runtime.version.clone());
    env.set("NARWHAL3D_DEFER_FIRST_PRESENT", "1".to_owned());
    // The launcher's private visible host is the app itself; never hand over to
    // the welcome window installed beside it (macOS app bundles keep both together).
    env.set("NARWHAL3D_NO_WELCOME", "1".to_owned());
    env.set("NARWHAL3D_STATUSBAR_HEIGHT", "37".to_owned());
    env.set("NARWHAL_AUTOMATION_OPT_IN", OPT_IN.to_owned());
    env.set("NARWHAL_AUTOMATION_ROOT", path_string(&runtime.root));
    env.set("NARWHAL_AUTOMATION_SESSION", nonce.to_owned());
    if windows {
        let (bridge_addr, lifetime_addr, token) = (
            bridge_addr.ok_or(ERR_WINDOWS_PARAMS)?,
            lifetime_addr.ok_or(ERR_WINDOWS_PARAMS)?,
            token.ok_or(ERR_WINDOWS_PARAMS)?,
        );
        env.set("NARWHAL_AUTOMATION_ADDR", bridge_addr.to_owned());
        env.set("NARWHAL_AUTOMATION_LIFETIME_ADDR", lifetime_addr.to_owned());
        env.set("NARWHAL_AUTOMATION_TOKEN", token.to_owned());
    } else {
        let fd = fd.ok_or(ERR_INVALID_REQUEST)?;
        env.set("NARWHAL_AUTOMATION_FD", fd.to_string());
    }
    // Match the normal source launch's fixed native-core precedence without
    // invoking its desktop installer or welcome process.
    let target = match runtime.key.as_str() {
        "linux-x86_64" => "x86_64-unknown-linux-gnu",
        "linux-arm64" => "aarch64-unknown-linux-gnu",
        "windows-x86_64" => "x86_64-pc-windows-msvc",
        "windows-arm64" => "aarch64-pc-windows-msvc",
        "macos-x86_64" => "x86_64-apple-darwin",
        "macos-arm64" => "aarch64-apple-darwin",
        _ => return Err(ERR_UNSUPPORTED_PLATFORM),
    };
    let (prefix, suffix) = if windows {
        ("", ".dll")
    } else if runtime.key.starts_with("macos-") {
        ("lib", ".dylib")
    } else {
        ("lib", ".so")
    };
    for core in ["pure", "selection", "cdr", "geometry", "platform"] {
        let name = format!("{prefix}narwhal_{core}_core{suffix}");
        for candidate in [
            runtime.root.join("narwhal3d/native").join(&name),
            bin_dir.join(&name),
            runtime
                .root
                .join("native")
                .join(format!("{core}_core"))
                .join("target")
                .join(target)
                .join("release")
                .join(&name),
            runtime
                .root
                .join("native")
                .join(format!("{core}_core"))
                .join("target/release")
                .join(&name),
        ] {
            if candidate.is_file() {
                env.set(
                    &format!("NARWHAL_{}_CORE", core.to_uppercase()),
                    path_string(&candidate),
                );
                break;
            }
        }
    }
    let doc_name = if windows {
        "narwhal-document-core.exe"
    } else {
        "narwhal-document-core"
    };
    let document = bin_dir.join(doc_name);
    if document.is_file() {
        env.set("NARWHAL_DOCUMENT_CORE", path_string(&document));
    }
    Ok(env.pairs)
}

/// The native host (`narwhal-host`) candidates for `key` under `root`, in the
/// welcome launcher's order (native/welcome/src/launch.rs `native_host`): the
/// development build staged in `artifacts/narwhal_host/<key>/`, else the
/// packaged `runtime/<key>/bin/`. A macOS app bundle is rooted at `Contents/`
/// and keeps `narwhal-host` in `Contents/MacOS/`. No Blender runtime is ever a
/// candidate.
pub fn native_host_candidates(root: &Path, key: &str) -> Vec<PathBuf> {
    let exe = if is_windows_key(key) {
        "narwhal-host.exe"
    } else {
        "narwhal-host"
    };
    let mut candidates = vec![
        root.join("artifacts/narwhal_host").join(key).join(exe),
        root.join("runtime").join(key).join("bin").join(exe),
    ];
    if key.starts_with("macos-") {
        candidates.push(root.join("MacOS").join(exe));
    }
    candidates
}

/// Resolve the fixed native runtime: the bundled automation server (same
/// candidates as [`resolve_runtime`]) and the native host. There is no Python
/// bootstrap (`bootstrap` is empty). Checks run server, host, then version.
pub fn resolve_native_runtime(
    root: &Path,
    key: &str,
    environ: &BTreeMap<String, String>,
) -> Result<RuntimePlan, &'static str> {
    let root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let server_name = if is_windows_key(key) {
        "narwhal-automation.exe"
    } else {
        "narwhal-automation"
    };
    let mut server_candidates = vec![
        root.join("runtime").join(key).join("bin").join(server_name),
        root.join("artifacts/automation")
            .join(key)
            .join(server_name),
    ];
    if key.starts_with("macos-") {
        server_candidates.push(root.join("MacOS").join(server_name));
    }
    let server = executable(&server_candidates)?;
    let app = executable(&native_host_candidates(&root, key))?;
    let version = product_version(&root, environ)?;
    Ok(RuntimePlan {
        root,
        app,
        server,
        bootstrap: PathBuf::new(),
        key: key.to_owned(),
        version,
    })
}

/// The native host's library search path: OCCT and the geometry core from the
/// native bundle (`<host>/../lib`, `<host>/../lib/occt`, the layout
/// native/narwhal_host_bundle writes into the host's RUNPATH), then the
/// development kernel (`tools/occt-patched/lib`, the one kernel
/// scripts/setup_dev_native.sh builds) and the development geometry core.
/// Existing folders only; never the Blender interpreter's site-packages.
pub fn native_library_path(runtime: &RuntimePlan, path_separator: char) -> Option<String> {
    let host_dir = runtime.app.parent()?;
    let bundle = host_dir.join("../lib");
    let dirs = [
        bundle.clone(),
        bundle.join("occt"),
        runtime.root.join("tools/occt-patched/lib"),
        runtime.root.join("native/geometry_core/target/release"),
    ];
    let found: Vec<String> = dirs
        .iter()
        .filter(|d| d.is_dir())
        .map(|d| path_string(d))
        .collect();
    (!found.is_empty()).then(|| found.join(&path_separator.to_string()))
}

/// The sanitized environment for the private visible native host: the same
/// keep-list, private preference/log/data paths, automation session and
/// native-core lookup as [`application_environment`], plus the native OCCT
/// library path. `modeling` selects the reviewed-modeling opt-in.
pub fn native_application_environment(
    runtime: &RuntimePlan,
    private_dir: &Path,
    fd: i64,
    nonce: &str,
    environ: &BTreeMap<String, String>,
    modeling: bool,
    path_separator: char,
) -> Result<Vec<(String, String)>, &'static str> {
    if is_windows_key(&runtime.key) {
        // narwhal_host::automation refuses the inherited channel off Unix.
        return Err(ERR_UNSUPPORTED_PLATFORM);
    }
    let mut pairs = application_environment(
        runtime,
        private_dir,
        Some(fd),
        nonce,
        environ,
        None,
        None,
        None,
        path_separator,
    )?;
    if modeling {
        for (k, v) in pairs.iter_mut() {
            if k == "NARWHAL_AUTOMATION_OPT_IN" {
                *v = OPT_IN_MODELING.to_owned();
            }
        }
    }
    if runtime.key.starts_with("linux-")
        && let Some(path) = native_library_path(runtime, path_separator)
    {
        pairs.push(("LD_LIBRARY_PATH".to_owned(), path));
    }
    Ok(pairs)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct ProductVersionRequest {
    op: String,
    root: String,
    env: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct ResolveRuntimeRequest {
    op: String,
    root: String,
    key: String,
    env: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RuntimeWire {
    root: String,
    app: String,
    server: String,
    bootstrap: String,
    key: String,
    version: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)]
struct ApplicationEnvironmentRequest {
    op: String,
    runtime: RuntimeWire,
    private_dir: String,
    fd: Option<i64>,
    nonce: String,
    environ: BTreeMap<String, String>,
    bridge_addr: Option<String>,
    lifetime_addr: Option<String>,
    token: Option<String>,
    path_separator: String,
}

fn runtime_value(plan: &RuntimePlan) -> Value {
    json!({
        "root": path_string(&plan.root),
        "app": path_string(&plan.app),
        "server": path_string(&plan.server),
        "bootstrap": path_string(&plan.bootstrap),
        "key": plan.key,
        "version": plan.version,
    })
}

fn plan(input: &[u8]) -> Result<Value, &'static str> {
    let probe: Value = serde_json::from_slice(input).map_err(|_| ERR_INVALID_REQUEST)?;
    let op = probe
        .get("op")
        .and_then(Value::as_str)
        .ok_or(ERR_INVALID_REQUEST)?;
    match op {
        "product_version" => {
            let request: ProductVersionRequest =
                serde_json::from_slice(input).map_err(|_| ERR_INVALID_REQUEST)?;
            let version = product_version(Path::new(&request.root), &request.env)?;
            Ok(json!({"version": version}))
        }
        "resolve_runtime" => {
            let request: ResolveRuntimeRequest =
                serde_json::from_slice(input).map_err(|_| ERR_INVALID_REQUEST)?;
            if request.key.is_empty() {
                return Err(ERR_INVALID_REQUEST);
            }
            let plan = resolve_runtime(Path::new(&request.root), &request.key, &request.env)?;
            Ok(runtime_value(&plan))
        }
        "application_environment" => {
            let request: ApplicationEnvironmentRequest =
                serde_json::from_slice(input).map_err(|_| ERR_INVALID_REQUEST)?;
            let path_separator = match request.path_separator.as_str() {
                ":" => ':',
                ";" => ';',
                _ => return Err(ERR_INVALID_REQUEST),
            };
            let runtime = RuntimePlan {
                root: PathBuf::from(&request.runtime.root),
                app: PathBuf::from(&request.runtime.app),
                server: PathBuf::from(&request.runtime.server),
                bootstrap: PathBuf::from(&request.runtime.bootstrap),
                key: request.runtime.key.clone(),
                version: request.runtime.version.clone(),
            };
            let pairs = application_environment(
                &runtime,
                Path::new(&request.private_dir),
                request.fd,
                &request.nonce,
                &request.environ,
                request.bridge_addr.as_deref(),
                request.lifetime_addr.as_deref(),
                request.token.as_deref(),
                path_separator,
            )?;
            Ok(json!({"env": pairs}))
        }
        "private_config_retention" | "reap_owned" => {
            crate::mcp_private_lifecycle::handle_rpc(op, input)
        }
        _ => Err(ERR_INVALID_REQUEST),
    }
}

/// Planner CLI: read one bounded JSON request, write one JSON reply line.
/// Exit 0 on `{"ok":true,...}`, 1 on any static refusal. Never writes to
/// stderr and never echoes request or environment values.
pub fn run_cli<R: Read, W: Write>(input: R, mut output: W) -> i32 {
    let mut bytes = Vec::new();
    let read = input.take((MAX_REQUEST + 1) as u64).read_to_end(&mut bytes);
    let reply = match read {
        Ok(_) if bytes.len() <= MAX_REQUEST => match plan(&bytes) {
            Ok(value) => (json!({"ok": true, "value": value}), 0),
            Err(error) => (json!({"ok": false, "error": error}), 1),
        },
        _ => (json!({"ok": false, "error": ERR_INVALID_REQUEST}), 1),
    };
    let mut line = serde_json::to_vec(&reply.0).unwrap_or_default();
    line.push(b'\n');
    if output.write_all(&line).is_err() {
        return 1;
    }
    let _ = output.flush();
    reply.1
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new(tag: &str) -> Self {
            let unique = NEXT.fetch_add(1, Ordering::SeqCst);
            let path = std::env::temp_dir().join(format!(
                "narwhal-launch-plan-{}-{tag}-{unique}",
                std::process::id()
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        fn resolved(&self) -> PathBuf {
            std::fs::canonicalize(&self.0).unwrap()
        }
        fn path(&self, rel: &str) -> PathBuf {
            self.0.join(rel)
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn touch_executable(root: &TempRoot, rel: &str) -> PathBuf {
        let path = root.path(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        path
    }

    fn touch(root: &TempRoot, rel: &str, bytes: &[u8]) -> PathBuf {
        let path = root.path(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn env_of(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    fn linux_runtime(root: &TempRoot) -> RuntimePlan {
        let resolved = root.resolved();
        RuntimePlan {
            app: resolved.join("tools/blender-patched/blender"),
            server: resolved.join("runtime/linux-x86_64/bin/narwhal-automation"),
            bootstrap: resolved.join("launch/bootstrap.py"),
            root: resolved,
            key: "linux-x86_64".to_owned(),
            version: "0.4.6-preview.1".to_owned(),
        }
    }

    fn get<'a>(pairs: &'a [(String, String)], key: &str) -> Option<&'a str> {
        pairs
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    fn stage_linux_install(root: &TempRoot) {
        touch_executable(root, "runtime/linux-x86_64/bin/narwhal-automation");
        touch_executable(root, "tools/blender-patched/blender");
        touch(root, "launch/bootstrap.py", b"");
    }

    #[test]
    fn fixed_resolver_and_manifest() {
        let root = TempRoot::new("fixed");
        stage_linux_install(&root);
        touch(
            &root,
            "packaging/release-manifest.json",
            br#"{"identity":{"version":"0.4.6-preview.1"}}"#,
        );
        // Untrusted PATH / server override never select executables.
        let plan = resolve_runtime(
            &root.0,
            "linux-x86_64",
            &env_of(&[
                ("PATH", "/untrusted"),
                ("NARWHAL_AUTOMATION_SERVER", "/evil"),
            ]),
        )
        .unwrap();
        assert_eq!(
            plan.server,
            root.resolved()
                .join("runtime/linux-x86_64/bin/narwhal-automation")
        );
        assert_eq!(plan.version, "0.4.6-preview.1");
        assert_eq!(
            product_version(&root.0, &env_of(&[("NARWHAL3D_VERSION", "1.2.3")])).unwrap(),
            "1.2.3"
        );
    }

    #[test]
    fn source_version_and_invalid_or_oversized_manifest_refused() {
        let root = TempRoot::new("version");
        assert_eq!(
            product_version(&root.0, &env_of(&[])).unwrap(),
            "source-unversioned"
        );
        assert_eq!(
            product_version(
                &root.0,
                &env_of(&[("NARWHAL3D_VERSION", "private\npayload")])
            ),
            Err(ERR_INVALID_VERSION)
        );
        assert_eq!(
            product_version(&root.0, &env_of(&[("NARWHAL3D_VERSION", &"a".repeat(129))])),
            Err(ERR_INVALID_VERSION)
        );
        assert!(
            product_version(&root.0, &env_of(&[("NARWHAL3D_VERSION", &"a".repeat(128))])).is_ok()
        );
        // Resolution in an empty tree refuses by the packaged-executable name.
        assert_eq!(
            resolve_runtime(&root.0, "linux-x86_64", &env_of(&[])),
            Err(ERR_MISSING_EXECUTABLE)
        );
        // Manifest over the 1 MiB cap, missing identity, and non-string
        // version all refuse by name.
        touch(
            &root,
            "packaging/release-manifest.json",
            &vec![b'x'; MAX_MANIFEST + 1],
        );
        assert_eq!(
            product_version(&root.0, &env_of(&[])),
            Err(ERR_INVALID_MANIFEST)
        );
        touch(&root, "packaging/release-manifest.json", br#"{"other":{}}"#);
        assert_eq!(
            product_version(&root.0, &env_of(&[])),
            Err(ERR_INVALID_MANIFEST)
        );
        touch(
            &root,
            "packaging/release-manifest.json",
            br#"{"identity":{"version":7}}"#,
        );
        assert_eq!(
            product_version(&root.0, &env_of(&[])),
            Err(ERR_INVALID_VERSION)
        );
    }

    #[test]
    fn bootstrap_missing_precedes_version_errors() {
        let root = TempRoot::new("bootstrap");
        touch_executable(&root, "runtime/linux-x86_64/bin/narwhal-automation");
        touch_executable(&root, "tools/blender-patched/blender");
        assert_eq!(
            resolve_runtime(
                &root.0,
                "linux-x86_64",
                &env_of(&[("NARWHAL3D_VERSION", "bad\nversion")])
            ),
            Err(ERR_BOOTSTRAP_MISSING)
        );
    }

    #[test]
    fn resolver_ignores_existing_user_data_overrides() {
        let root = TempRoot::new("userdata");
        stage_linux_install(&root);
        touch(
            &root,
            "packaging/release-manifest.json",
            br#"{"identity":{"version":"0.4.6-preview.1"}}"#,
        );
        let user = TempRoot::new("userdata-home");
        touch(
            &user,
            ".local/share/narwhal3d/packaging/release-manifest.json",
            br#"{"identity":{"version":"9.9.9-user"}}"#,
        );
        let recent = touch(
            &user,
            ".local/share/narwhal3d/recent.json",
            br#"["private-existing-document.narwhal"]"#,
        );
        let autosave = touch(
            &user,
            ".local/share/narwhal3d/autosave/private.narwhal",
            b"private recovery canary",
        );
        let data_dir = user.path(".local/share/narwhal3d");
        let mut environ = BTreeMap::new();
        environ.insert("HOME".to_owned(), path_string(&user.0));
        environ.insert("NARWHAL3D_DATA_DIR".to_owned(), path_string(&data_dir));
        environ.insert(
            "XDG_DATA_HOME".to_owned(),
            path_string(data_dir.parent().unwrap()),
        );
        environ.insert(
            "XDG_CACHE_HOME".to_owned(),
            path_string(&user.path(".cache")),
        );
        let plan = resolve_runtime(&root.0, "linux-x86_64", &environ).unwrap();
        assert_eq!(plan.version, "0.4.6-preview.1");
        assert_eq!(
            std::fs::read(&recent).unwrap(),
            br#"["private-existing-document.narwhal"]"#
        );
        assert_eq!(
            std::fs::read(&autosave).unwrap(),
            b"private recovery canary"
        );
    }

    #[test]
    fn environment_no_secrets_or_injection() {
        let root = TempRoot::new("envsecrets");
        let runtime = linux_runtime(&root);
        let environ = env_of(&[
            ("DISPLAY", ":7"),
            ("WAYLAND_DISPLAY", "wayland-1"),
            ("HOME", "/home/example"),
            ("OPENAI_API_KEY", "secret"),
            ("PYTHONPATH", "/evil"),
            ("PYTHONHOME", "/evil"),
            ("LD_PRELOAD", "/evil"),
            ("LD_LIBRARY_PATH", "/evil"),
            ("BASH_ENV", "/evil"),
            ("ENV", "/evil"),
            ("PATH", "/evil"),
            ("NARWHAL_AUTOMATION_SERVER", "/evil"),
            ("NARWHAL3D_WELCOME_REQUEST", "/evil"),
            ("NARWHAL_GEOMETRY_CORE", "/evil"),
        ]);
        let pairs = application_environment(
            &runtime,
            &root.0,
            Some(7),
            "ab".repeat(16).as_str(),
            &environ,
            None,
            None,
            None,
            ':',
        )
        .unwrap();
        // Required display authority is preserved first...
        assert_eq!(get(&pairs, "DISPLAY"), Some(":7"));
        assert_eq!(get(&pairs, "WAYLAND_DISPLAY"), Some("wayland-1"));
        // ...then every forbidden inherited key must be absent. Copying an
        // inherited PYTHONPATH (or any key below) fails here.
        for key in [
            "OPENAI_API_KEY",
            "PYTHONPATH",
            "PYTHONHOME",
            "LD_PRELOAD",
            "LD_LIBRARY_PATH",
            "BASH_ENV",
            "ENV",
            "NARWHAL_AUTOMATION_SERVER",
            "NARWHAL3D_WELCOME_REQUEST",
            "NARWHAL_GEOMETRY_CORE",
        ] {
            assert_eq!(get(&pairs, key), None, "forbidden key leaked: {key}");
        }
        assert_eq!(get(&pairs, "NARWHAL3D_VERSION"), Some("0.4.6-preview.1"));
        assert_eq!(
            get(&pairs, "NARWHAL_AUTOMATION_ROOT"),
            Some(path_string(&runtime.root).as_str())
        );
        assert_eq!(
            get(&pairs, "NARWHAL3D_SETTINGS_FILE"),
            Some(path_string(&root.0.join("preferences.json")).as_str())
        );
        assert_eq!(get(&pairs, "NARWHAL_AUTOMATION_FD"), Some("7"));
        assert_eq!(
            get(&pairs, "PATH"),
            Some(
                format!(
                    "{}/runtime/linux-x86_64/bin:/usr/bin:/bin",
                    path_string(&runtime.root)
                )
                .as_str()
            )
        );
    }

    #[test]
    fn private_data_environment_is_stable() {
        let root = TempRoot::new("privatedata");
        let runtime = linux_runtime(&root);
        let private = root.path("private");
        let expected = [
            (
                "NARWHAL3D_DATA_DIR",
                path_string(&private.join("data/narwhal3d")),
            ),
            ("XDG_DATA_HOME", path_string(&private.join("data"))),
            ("XDG_CACHE_HOME", path_string(&private.join("cache"))),
        ];
        for inherited_extra in [env_of(&[]), {
            let mut m = env_of(&[
                ("NARWHAL3D_DATA_DIR", "/existing-user-data"),
                ("XDG_DATA_HOME", "/existing-user-data"),
                ("XDG_CACHE_HOME", "/existing-user-data"),
            ]);
            m.insert("HOME".to_owned(), "/existing-user-home".to_owned());
            m
        }] {
            let mut inherited = inherited_extra;
            inherited
                .entry("HOME".to_owned())
                .or_insert_with(|| "/existing-user-home".to_owned());
            let pairs = application_environment(
                &runtime,
                &private,
                Some(7),
                "nonce",
                &inherited,
                None,
                None,
                None,
                ':',
            )
            .unwrap();
            for (key, value) in &expected {
                assert_eq!(get(&pairs, key), Some(value.as_str()), "{key}");
            }
            assert_eq!(get(&pairs, "HOME"), Some("/existing-user-home"));
            assert!(
                pairs.iter().all(|(_, v)| v != "/existing-user-data"),
                "user data override leaked"
            );
        }
    }

    #[test]
    fn windows_environment_isolation_and_params() {
        let root = TempRoot::new("winenv");
        let mut runtime = linux_runtime(&root);
        runtime.key = "windows-x86_64".to_owned();
        runtime.version = "0.4.6-test".to_owned();
        let environ = env_of(&[
            ("SYSTEMROOT", r"C:\Windows"),
            ("OPENAI_API_KEY", "private-canary"),
            ("PYTHONPATH", r"C:\evil"),
            ("PYTHONHOME", r"C:\evil"),
            ("LD_PRELOAD", r"C:\evil.dll"),
            ("BASH_ENV", r"C:\evil"),
            ("DISPLAY", ":evil"),
            ("HOME", r"C:\evil-home"),
            ("NARWHAL_AUTOMATION_SERVER", r"C:\evil.exe"),
            ("NARWHAL_GEOMETRY_CORE", r"C:\evil.dll"),
        ]);
        let pairs = application_environment(
            &runtime,
            &root.path("private"),
            None,
            "session",
            &environ,
            Some("127.0.0.1:41234"),
            Some("127.0.0.1:41235"),
            Some("token"),
            ';',
        )
        .unwrap();
        for key in [
            "OPENAI_API_KEY",
            "PYTHONPATH",
            "PYTHONHOME",
            "LD_PRELOAD",
            "BASH_ENV",
            "DISPLAY",
            "HOME",
            "NARWHAL_AUTOMATION_SERVER",
            "NARWHAL_GEOMETRY_CORE",
            "NARWHAL_AUTOMATION_FD",
        ] {
            assert_eq!(get(&pairs, key), None, "forbidden key leaked: {key}");
        }
        assert_eq!(get(&pairs, "SYSTEMROOT"), Some(r"C:\Windows"));
        assert_eq!(
            get(&pairs, "NARWHAL_AUTOMATION_ADDR"),
            Some("127.0.0.1:41234")
        );
        assert_eq!(
            get(&pairs, "NARWHAL_AUTOMATION_LIFETIME_ADDR"),
            Some("127.0.0.1:41235")
        );
        assert_eq!(get(&pairs, "NARWHAL_AUTOMATION_TOKEN"), Some("token"));
        assert_eq!(get(&pairs, "NARWHAL_AUTOMATION_SESSION"), Some("session"));
        let path_value = get(&pairs, "PATH").unwrap();
        let parts: Vec<&str> = path_value.split(';').collect();
        assert_eq!(parts.len(), 3, "PATH={path_value}");
        assert!(
            parts[0].ends_with("runtime/windows-x86_64/bin")
                || parts[0].contains("runtime\\windows-x86_64\\bin"),
            "{}",
            parts[0]
        );
        assert!(parts[1].ends_with("System32"), "{}", parts[1]);
        assert_eq!(parts[2], r"C:\Windows");
        // Missing any loopback parameter refuses by name.
        assert_eq!(
            application_environment(
                &runtime,
                &root.path("private"),
                None,
                "session",
                &environ,
                Some("127.0.0.1:41234"),
                None,
                Some("token"),
                ';',
            ),
            Err(ERR_WINDOWS_PARAMS)
        );
    }

    #[test]
    fn core_lookup_order_and_document_core_without_python_runtime_values() {
        let root = TempRoot::new("corelookup");
        let runtime = linux_runtime(&root);
        // First fixed location wins over bin_dir.
        touch(&root, "narwhal3d/native/libnarwhal_pure_core.so", b"");
        touch(
            &root,
            "runtime/linux-x86_64/bin/libnarwhal_pure_core.so",
            b"",
        );
        // Triplet target/release wins over plain target/release.
        touch(
            &root,
            "native/geometry_core/target/x86_64-unknown-linux-gnu/release/libnarwhal_geometry_core.so",
            b"",
        );
        touch(
            &root,
            "native/geometry_core/target/release/libnarwhal_geometry_core.so",
            b"",
        );
        touch(&root, "runtime/linux-x86_64/bin/narwhal-document-core", b"");
        // A planted interpreter library folder (the retired wheel layout) is never exported.
        touch(
            &root,
            "tools/retired-runtime/site-packages/occt.libs/.keep",
            b"",
        );
        let pairs = application_environment(
            &runtime,
            &root.path("private"),
            Some(3),
            "nonce",
            &env_of(&[]),
            None,
            None,
            None,
            ':',
        )
        .unwrap();
        let resolved = runtime.root;
        assert_eq!(
            get(&pairs, "NARWHAL_PURE_CORE"),
            Some(path_string(&resolved.join("narwhal3d/native/libnarwhal_pure_core.so")).as_str())
        );
        assert_eq!(
            get(&pairs, "NARWHAL_GEOMETRY_CORE"),
            Some(
                path_string(
                    &resolved.join(
                        "native/geometry_core/target/x86_64-unknown-linux-gnu/release/libnarwhal_geometry_core.so"
                    )
                )
                .as_str()
            )
        );
        assert_eq!(get(&pairs, "NARWHAL_SELECTION_CORE"), None);
        assert_eq!(
            get(&pairs, "NARWHAL_DOCUMENT_CORE"),
            Some(
                path_string(&resolved.join("runtime/linux-x86_64/bin/narwhal-document-core"))
                    .as_str()
            )
        );
        for gone in [
            "LD_LIBRARY_PATH",
            "PYTHONNOUSERSITE",
            "PYTHONDONTWRITEBYTECODE",
            "BLENDER_USER_CONFIG",
        ] {
            assert_eq!(get(&pairs, gone), None, "{gone}");
        }
        assert!(pairs.iter().all(|(_, v)| !v.contains("site-packages")));
    }

    #[test]
    fn executable_first_match_and_candidate_names() {
        let root = TempRoot::new("exeorder");
        let plain = touch(&root, "plain-file", b"");
        let exec = touch_executable(&root, "exec-file");
        let missing = root.path("missing-file");
        #[cfg(unix)]
        assert_eq!(
            executable(&[missing.clone(), plain.clone(), exec.clone()]).unwrap(),
            exec
        );
        #[cfg(not(unix))]
        assert_eq!(
            executable(&[missing.clone(), plain.clone()]).unwrap(),
            plain
        );
        assert_eq!(executable(&[missing]), Err(ERR_MISSING_EXECUTABLE));
        // Windows: .exe server in the artifacts fallback, .exe application in
        // the versioned fallback.
        let win = TempRoot::new("wincandidates");
        touch_executable(
            &win,
            "artifacts/automation/windows-x86_64/narwhal-automation.exe",
        );
        touch_executable(&win, "tools/blender-5.2.2-windows-x64/blender.exe");
        touch(&win, "launch/bootstrap.py", b"");
        let plan = resolve_runtime(&win.0, "windows-x86_64", &env_of(&[])).unwrap();
        assert!(
            path_string(&plan.server)
                .ends_with("artifacts/automation/windows-x86_64/narwhal-automation.exe")
        );
        assert!(path_string(&plan.app).ends_with("blender-5.2.2-windows-x64/blender.exe"));
        assert_eq!(plan.version, "source-unversioned");
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_root_resolves_to_canonical_identity() {
        let real = TempRoot::new("linkreal");
        stage_linux_install(&real);
        touch(
            &real,
            "packaging/release-manifest.json",
            br#"{"identity":{"version":"0.4.6-preview.1"}}"#,
        );
        let holder = TempRoot::new("linkholder");
        let link = holder.path("install-link");
        std::os::unix::fs::symlink(&real.0, &link).unwrap();
        let plan = resolve_runtime(&link, "linux-x86_64", &env_of(&[])).unwrap();
        assert_eq!(plan.root, real.resolved());
        assert_eq!(
            plan.server,
            real.resolved()
                .join("runtime/linux-x86_64/bin/narwhal-automation")
        );
        assert_eq!(
            plan.app,
            real.resolved().join("tools/blender-patched/blender")
        );
        assert_eq!(plan.version, "0.4.6-preview.1");
        // The version read through the symlink is the same install manifest.
        assert_eq!(
            product_version(&link, &env_of(&[])).unwrap(),
            "0.4.6-preview.1"
        );
    }

    #[test]
    fn cli_round_trip_and_malformed_packets() {
        let root = TempRoot::new("cli");
        stage_linux_install(&root);
        let request = json!({
            "op": "resolve_runtime",
            "root": path_string(&root.0),
            "key": "linux-x86_64",
            "env": {"PATH": "/untrusted", "NARWHAL_AUTOMATION_SERVER": "/evil"},
        });
        let mut out = Vec::new();
        let code = run_cli(request.to_string().as_bytes(), &mut out);
        assert_eq!(code, 0);
        let reply: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(reply["ok"], true);
        assert_eq!(reply["value"]["key"], "linux-x86_64");
        assert_eq!(reply["value"]["version"], "source-unversioned");
        // Malformed packet, unknown op, and unknown field all fail closed
        // with the static request error and a nonzero exit.
        for bad in [
            "not json".to_owned(),
            json!({"op": "nope"}).to_string(),
            json!({"op": "product_version", "root": "x", "env": {}, "extra": 1}).to_string(),
            json!({"op": "application_environment", "runtime": {
                "root": "x", "app": "y", "server": "z", "bootstrap": "b",
                "key": "linux-x86_64", "version": "1"
            }, "private_dir": "p", "fd": null, "nonce": "n", "environ": {},
               "bridge_addr": null, "lifetime_addr": null, "token": null,
               "path_separator": ":"})
            .to_string(),
            // A multi-character or foreign path separator is malformed, and
            // a bad packet must never echo request values (secrets) back.
            json!({"op": "application_environment", "runtime": {
                "root": "x", "app": "y", "server": "z", "bootstrap": "b",
                "key": "linux-x86_64", "version": "1"
            }, "private_dir": "p", "fd": 7, "nonce": "n",
               "environ": {"PYTHONPATH": "private-canary-xyz"},
               "bridge_addr": null, "lifetime_addr": null, "token": null,
               "path_separator": "|"})
            .to_string(),
            json!({"op": "nope", "environ": {"OPENAI_API_KEY": "private-canary-xyz"}}).to_string(),
        ] {
            let mut out = Vec::new();
            let code = run_cli(bad.as_bytes(), &mut out);
            assert_eq!(code, 1, "{bad}");
            let reply: Value = serde_json::from_slice(&out).unwrap();
            assert_eq!(
                reply,
                json!({"ok": false, "error": ERR_INVALID_REQUEST}),
                "{bad}"
            );
            assert!(
                !String::from_utf8_lossy(&out).contains("private-canary-xyz"),
                "error reply echoed a request value: {bad}"
            );
        }
        // An oversized packet refuses by the same static name.
        let mut out = Vec::new();
        let code = run_cli(vec![b'x'; MAX_REQUEST + 1].as_slice(), &mut out);
        assert_eq!(code, 1);
        let reply: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(reply, json!({"ok": false, "error": ERR_INVALID_REQUEST}));
    }

    #[test]
    fn native_runtime_resolves_narwhal_host_never_blender() {
        let root = TempRoot::new("native");
        // A full Blender tree alone is not a native runtime.
        touch_executable(
            &root,
            "artifacts/automation/linux-x86_64/narwhal-automation",
        );
        touch_executable(&root, "tools/blender-patched/blender");
        touch(&root, "launch/bootstrap.py", b"");
        assert_eq!(
            resolve_native_runtime(&root.0, "linux-x86_64", &env_of(&[])),
            Err(ERR_MISSING_EXECUTABLE)
        );
        // Packaged host, then the development build wins (welcome launcher order).
        touch_executable(&root, "runtime/linux-x86_64/bin/narwhal-host");
        let plan = resolve_native_runtime(&root.0, "linux-x86_64", &env_of(&[])).unwrap();
        assert_eq!(
            plan.app,
            root.resolved()
                .join("runtime/linux-x86_64/bin/narwhal-host")
        );
        assert_eq!(plan.bootstrap, PathBuf::new());
        touch_executable(&root, "artifacts/narwhal_host/linux-x86_64/narwhal-host");
        let plan = resolve_native_runtime(&root.0, "linux-x86_64", &env_of(&[])).unwrap();
        assert_eq!(
            plan.app,
            root.resolved()
                .join("artifacts/narwhal_host/linux-x86_64/narwhal-host")
        );
        assert_eq!(
            plan.server,
            root.resolved()
                .join("artifacts/automation/linux-x86_64/narwhal-automation")
        );
    }

    #[test]
    fn native_environment_uses_the_native_occt_bundle() {
        let root = TempRoot::new("native-env");
        touch_executable(
            &root,
            "artifacts/automation/linux-x86_64/narwhal-automation",
        );
        touch_executable(&root, "runtime/linux-x86_64/bin/narwhal-host");
        // A planted interpreter OCCT folder exists but must never be chosen.
        touch(
            &root,
            "tools/retired-runtime/site-packages/occt.libs/.keep",
            b"",
        );
        touch(&root, "runtime/linux-x86_64/lib/occt/.keep", b"");
        touch(&root, "tools/occt-patched/lib/.keep", b"");
        let plan = resolve_native_runtime(&root.0, "linux-x86_64", &env_of(&[])).unwrap();
        let environ = env_of(&[
            ("HOME", "/home/u"),
            ("PYTHONPATH", "/evil"),
            ("LD_LIBRARY_PATH", "/evil"),
            ("OPENAI_API_KEY", "secret"),
        ]);
        let private = Path::new("/p");
        let pairs =
            native_application_environment(&plan, private, 7, "abc", &environ, false, ':').unwrap();
        let r = root.resolved();
        let bin = r.join("runtime/linux-x86_64/bin");
        let want_ld = format!(
            "{}:{}:{}",
            bin.join("../lib").display(),
            bin.join("../lib/occt").display(),
            r.join("tools/occt-patched/lib").display()
        );
        assert_eq!(get(&pairs, "LD_LIBRARY_PATH"), Some(want_ld.as_str()));
        assert!(pairs.iter().all(|(_, v)| !v.contains("site-packages")));
        for gone in [
            "PYTHONPATH",
            "PYTHONNOUSERSITE",
            "PYTHONDONTWRITEBYTECODE",
            "BLENDER_USER_CONFIG",
            "OPENAI_API_KEY",
        ] {
            assert_eq!(get(&pairs, gone), None, "{gone}");
        }
        assert_eq!(get(&pairs, "HOME"), Some("/home/u"));
        assert_eq!(get(&pairs, "NARWHAL_AUTOMATION_FD"), Some("7"));
        assert_eq!(get(&pairs, "NARWHAL_AUTOMATION_SESSION"), Some("abc"));
        assert_eq!(get(&pairs, "NARWHAL_AUTOMATION_OPT_IN"), Some(OPT_IN));
        assert_eq!(
            get(&pairs, "NARWHAL3D_SETTINGS_FILE"),
            Some("/p/preferences.json")
        );
        let modeling =
            native_application_environment(&plan, private, 7, "abc", &environ, true, ':').unwrap();
        assert_eq!(
            get(&modeling, "NARWHAL_AUTOMATION_OPT_IN"),
            Some(OPT_IN_MODELING)
        );
        // Windows is refused by name: the native host has no qualified channel there.
        let mut win = plan.clone();
        win.key = "windows-x86_64".into();
        assert_eq!(
            native_application_environment(&win, private, 7, "abc", &environ, false, ';'),
            Err(ERR_UNSUPPORTED_PLATFORM)
        );
    }

    #[test]
    fn macos_app_bundle_resolves_contents_runtime_and_dylibs() {
        let root = TempRoot::new("macos-bundle");
        let contents = root.path("Narwhal 3D.app/Contents");
        let contents_rel = contents
            .strip_prefix(&root.0)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let c = |rel: &str| format!("{contents_rel}/{rel}");
        touch_executable(&root, &c("MacOS/narwhal-automation"));
        touch_executable(&root, &c("MacOS/narwhal-host"));
        touch_executable(&root, &c("MacOS/libnarwhal_pure_core.dylib"));
        touch(&root, &c("MacOS/narwhal-document-core"), b"");
        touch(
            &root,
            &c("Resources/packaging/release-manifest.json"),
            br#"{"identity":{"source_revision":"test","version":"0.5.0-test"}}"#,
        );
        let resolved = std::fs::canonicalize(&contents).unwrap();
        let plan = resolve_native_runtime(&contents, "macos-arm64", &env_of(&[])).unwrap();
        assert_eq!(plan.root, resolved);
        assert_eq!(plan.app, resolved.join("MacOS/narwhal-host"));
        assert_eq!(plan.server, resolved.join("MacOS/narwhal-automation"));
        assert_eq!(plan.bootstrap, PathBuf::new());
        assert_eq!(plan.version, "0.5.0-test");
        assert_eq!(
            product_version(&contents, &env_of(&[])).unwrap(),
            "0.5.0-test"
        );

        let environ = env_of(&[
            ("HOME", "/Users/example"),
            ("TMPDIR", "/private/tmp/user"),
            ("OPENAI_API_KEY", "secret"),
            ("PYTHONPATH", "/evil"),
            ("LD_LIBRARY_PATH", "/evil"),
            ("NARWHAL3D_WELCOME_REQUEST", "/evil"),
            ("NARWHAL_AUTOMATION_SERVER", "/evil"),
        ]);
        let private = root.path("private");
        let pairs = application_environment(
            &plan,
            &private,
            Some(7),
            "ab".repeat(16).as_str(),
            &environ,
            None,
            None,
            None,
            ':',
        )
        .unwrap();
        assert_eq!(get(&pairs, "HOME"), Some("/Users/example"));
        assert_eq!(
            get(&pairs, "PATH"),
            Some(format!("{}/MacOS:/usr/bin:/bin", path_string(&resolved)).as_str())
        );
        assert_eq!(
            get(&pairs, "NARWHAL_AUTOMATION_ROOT"),
            Some(path_string(&resolved).as_str())
        );
        assert_eq!(
            get(&pairs, "NARWHAL_PURE_CORE"),
            Some(path_string(&resolved.join("MacOS/libnarwhal_pure_core.dylib")).as_str())
        );
        assert_eq!(
            get(&pairs, "NARWHAL_DOCUMENT_CORE"),
            Some(path_string(&resolved.join("MacOS/narwhal-document-core")).as_str())
        );
        assert_eq!(get(&pairs, "NARWHAL3D_VERSION"), Some("0.5.0-test"));
        assert_eq!(get(&pairs, "NARWHAL3D_NO_WELCOME"), Some("1"));
        assert_eq!(get(&pairs, "NARWHAL_AUTOMATION_FD"), Some("7"));
        for gone in [
            "OPENAI_API_KEY",
            "PYTHONPATH",
            "LD_LIBRARY_PATH",
            "NARWHAL3D_WELCOME_REQUEST",
            "NARWHAL_AUTOMATION_SERVER",
            "NARWHAL_SELECTION_CORE",
        ] {
            assert_eq!(get(&pairs, gone), None, "forbidden key leaked: {gone}");
        }
        let modeling =
            native_application_environment(&plan, &private, 7, "abc", &environ, true, ':').unwrap();
        assert_eq!(
            get(&modeling, "NARWHAL_AUTOMATION_OPT_IN"),
            Some(OPT_IN_MODELING)
        );
        assert_eq!(get(&modeling, "LD_LIBRARY_PATH"), None);
    }

    #[test]
    fn macos_staged_runtime_uses_dylib_target_paths() {
        let root = TempRoot::new("macos-staged");
        touch_executable(&root, "runtime/macos-arm64/bin/narwhal-automation");
        touch_executable(&root, "runtime/macos-arm64/bin/narwhal-host");
        touch(
            &root,
            "native/pure_core/target/aarch64-apple-darwin/release/libnarwhal_pure_core.dylib",
            b"",
        );
        let plan = resolve_native_runtime(&root.0, "macos-arm64", &env_of(&[])).unwrap();
        let pairs = native_application_environment(
            &plan,
            &root.path("private"),
            7,
            "abc",
            &env_of(&[("HOME", "/Users/example")]),
            false,
            ':',
        )
        .unwrap();
        let resolved = root.resolved();
        assert_eq!(
            get(&pairs, "PATH"),
            Some(
                format!(
                    "{}/runtime/macos-arm64/bin:/usr/bin:/bin",
                    path_string(&resolved)
                )
                .as_str()
            )
        );
        assert_eq!(
            get(&pairs, "NARWHAL_PURE_CORE"),
            Some(
                path_string(
                    &resolved
                        .join("native/pure_core/target/aarch64-apple-darwin/release/libnarwhal_pure_core.dylib")
                )
                .as_str()
            )
        );
        assert_eq!(get(&pairs, "LD_LIBRARY_PATH"), None);
    }
}
