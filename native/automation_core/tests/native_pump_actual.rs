//! A7 real-runtime qualification: the normal application, launched exactly like the
//! MCP launcher launches it, services the inherited automation channel through the
//! host-core native pump by default (no opt-in variable) with every automation
//! `bpy.app.timers` registration refused. The Python timer path is retired; the probe
//! proves its own sensitivity with a self-test registration it must refuse. Requires a runtime built with the host-core service export.
//!
//! NARWHAL_AUTOMATION_PUMP_BLENDER=/abs/candidate/blender \
//!   cargo test --test native_pump_actual -- --ignored --nocapture
//!
//! The staged automation library (`artifacts/automation/<key>/` or `runtime/<key>/lib`)
//! must be the one built from this source: the application loads only trusted paths.
//! Takes the shared GUI lock and signals only the child it spawned.

use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const READY_PREFIX: &str = "narwhal-automation-ready-v1 ";
const SESSION: &str = "a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7";
const VERSION: &str = "0.0.0-a7-native-pump";
const PROBE_REFUSED: &str = "A7_PROBE automation_timer_refused";

/// Runs before the application bootstrap: every bpy timer whose callable belongs to
/// an automation module is refused, so the session can only be serviced natively.
const PROBE: &str = r#"
import bpy, sys
_register = bpy.app.timers.register
def _a7_guard(function, *args, **kwargs):
    name = f"{getattr(function, '__module__', '')}.{getattr(function, '__qualname__', '')}"
    if "automation" in name:
        print("A7_PROBE automation_timer_refused " + name, file=sys.stderr, flush=True)
        raise RuntimeError("A7 probe: automation timers are not allowed")
    return _register(function, *args, **kwargs)
bpy.app.timers.register = _a7_guard
def _a7_selftest():
    return None
_a7_selftest.__module__ = "narwhal3d.automation_host"
try:
    bpy.app.timers.register(_a7_selftest)
except RuntimeError:
    print("A7_PROBE selftest_refused", file=sys.stderr, flush=True)
else:
    bpy.app.timers.unregister(_a7_selftest)
print("A7_PROBE installed", file=sys.stderr, flush=True)
"#;

struct OwnedChild(Child);
impl Drop for OwnedChild {
    fn drop(&mut self) {
        // Only this Child handle is signalled. Never pkill/killall or enumerate apps.
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

// Actual-host tests use the pinned toolchain; production keeps the crate MSRV.
#[clippy::msrv = "1.89.0"]
fn gui_lock() -> Result<fs::File, String> {
    // `$NARWHAL_LOCK_DIR` (unset or empty: the temp dir) holds the shared GUI lock.
    let path = env::var_os("NARWHAL_LOCK_DIR")
        .filter(|d| !d.is_empty())
        .map_or_else(env::temp_dir, PathBuf::from)
        .join("narwhal3d_gui.lock");
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|e| format!("cannot open shared GUI lock: {e}"))?;
    let deadline = Instant::now() + Duration::from_secs(1800);
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(format!("shared GUI lock unavailable: {e}")),
        }
    }
}

fn inheritable(stream: &UnixStream) {
    let fd = stream.as_raw_fd();
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFD);
        assert!(flags >= 0 && libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) == 0);
    }
}

struct Launch {
    child: OwnedChild,
    client: UnixStream,
    lifetime: UnixStream,
    log: PathBuf,
}

fn launch(binary: &Path, work: &Path, pilot: bool) -> Result<Launch, String> {
    let root = root();
    fs::create_dir_all(work).map_err(|e| e.to_string())?;
    let (app_end, client) = UnixStream::pair().map_err(|e| e.to_string())?;
    let (life_app, lifetime) = UnixStream::pair().map_err(|e| e.to_string())?;
    inheritable(&app_end);
    inheritable(&life_app);
    let log = work.join("app.log");
    let output = fs::File::create(&log).map_err(|e| e.to_string())?;
    let mut command = Command::new(binary);
    command.env_clear();
    for key in [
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
        "LD_LIBRARY_PATH",
    ] {
        if let Some(value) = env::var_os(key) {
            command.env(key, value);
        }
    }
    // The launcher's fixed native-core precedence: pass the gate's native paths.
    for (key, value) in env::vars_os() {
        let name = key.to_string_lossy();
        if (name.starts_with("NARWHAL_") && name.ends_with("_CORE"))
            || name == "NARWHAL_UI_CORE_LIBRARY"
            || name == "NARWHAL3D_BREP_WRITER"
        {
            command.env(&key, value);
        }
    }
    command
        .env("PATH", "/usr/bin:/bin")
        .env("PYTHONNOUSERSITE", "1")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("BLENDER_USER_CONFIG", work.join("blender"))
        .env("XDG_CONFIG_HOME", work.join("config"))
        .env("XDG_DATA_HOME", work.join("data"))
        .env("XDG_CACHE_HOME", work.join("cache"))
        .env("NARWHAL3D_DATA_DIR", work.join("data/narwhal3d"))
        .env("NARWHAL_DOCUMENT_SHADOW", "0")
        .env("NARWHAL3D_SETTINGS_FILE", work.join("preferences.json"))
        .env("NARWHAL3D_LOG_DIR", work.join("logs"))
        .env("NARWHAL3D_VERSION", VERSION)
        .env("NARWHAL3D_DEFER_FIRST_PRESENT", "1")
        .env("NARWHAL3D_STATUSBAR_HEIGHT", "37")
        .env("NARWHAL_AUTOMATION_OPT_IN", "new-app-read-only-v1")
        .env("NARWHAL_AUTOMATION_ROOT", &root)
        .env("NARWHAL_AUTOMATION_SESSION", SESSION)
        .env("NARWHAL_AUTOMATION_FD", app_end.as_raw_fd().to_string())
        .env(
            "NARWHAL_AUTOMATION_LIFETIME_FD",
            life_app.as_raw_fd().to_string(),
        );
    // The native pump is the default (A7 flip): no opt-in variable exists. The
    // pilot flag only adds the host-core qualification probe's markers.
    command.env_remove("NARWHAL_HOST_CORE_PILOT");
    command.env_remove("NARWHAL_AUTOMATION_NATIVE_PUMP");
    if pilot {
        command.env("NARWHAL_HOST_CORE_PILOT", "1");
    }
    command
        .args([
            "--factory-startup",
            "--disable-autoexec",
            "--python-expr",
            PROBE,
            "--python",
        ])
        .arg(root.join("launch/bootstrap.py"))
        .current_dir(&root)
        .stdin(Stdio::null())
        .stdout(output.try_clone().map_err(|e| e.to_string())?)
        .stderr(output);
    let child = OwnedChild(command.spawn().map_err(|e| format!("cannot launch: {e}"))?);
    drop(app_end);
    drop(life_app);
    eprintln!("A7 owned application: pilot={pilot}, log={}", log.display());
    Ok(Launch {
        child,
        client,
        lifetime,
        log,
    })
}

fn read_line(stream: &mut UnixStream, limit: Duration) -> Result<String, String> {
    let deadline = Instant::now() + limit;
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(format!("timed out after {}s", limit.as_secs()));
        }
        stream
            .set_read_timeout(Some(left))
            .map_err(|e| e.to_string())?;
        match stream.read(&mut byte) {
            Ok(0) => return Err(format!("EOF after {:?}", String::from_utf8_lossy(&line))),
            Ok(_) if byte[0] == b'\n' => return String::from_utf8(line).map_err(|e| e.to_string()),
            Ok(_) => line.push(byte[0]),
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(e) => return Err(e.to_string()),
        }
        if line.len() > 70_000 {
            return Err("reply exceeded one frame".into());
        }
    }
}

fn request(
    client: &mut UnixStream,
    seq: u64,
    tool: &str,
    arguments: &str,
) -> Result<String, String> {
    writeln!(
        client,
        "{{\"session\":\"{SESSION}\",\"seq\":{seq},\"tool\":\"{tool}\",\"arguments\":{arguments}}}"
    )
    .map_err(|e| e.to_string())?;
    let reply = read_line(client, Duration::from_secs(30))?;
    let prefix = format!("{{\"session\":\"{SESSION}\",\"seq\":{seq},");
    if !reply.starts_with(&prefix) || !reply.ends_with('}') {
        return Err(format!("unexpected reply envelope: {reply}"));
    }
    Ok(reply)
}

fn log_text(path: &Path) -> String {
    let file = fs::File::open(path).unwrap();
    BufReader::new(file.take(4 << 20))
        .lines()
        .map_while(Result::ok)
        .collect::<Vec<_>>()
        .join("\n")
}

fn served_natively(binary: &Path, work: &Path, pilot: bool) -> Result<(), String> {
    let mut app = launch(binary, work, pilot)?;
    let ready = read_line(&mut app.client, Duration::from_secs(150))
        .map_err(|e| format!("no readiness: {e}; log={}", app.log.display()))?;
    if ready != format!("{READY_PREFIX}{SESSION}") {
        return Err(format!("bad readiness line {ready:?}"));
    }
    let info = request(&mut app.client, 1, "narwhal.application_info", "{}")?;
    if !info.contains("\"result\":{") || !info.contains(VERSION) {
        return Err(format!("application_info not served: {info}"));
    }
    let summary = request(&mut app.client, 2, "narwhal.document_summary", "{}")?;
    if !summary.contains("\"result\":{") {
        return Err(format!("document_summary not served: {summary}"));
    }
    let layers = request(
        &mut app.client,
        5,
        "narwhal.layers",
        "{\"offset\":0,\"limit\":10}",
    )?;
    if !layers.contains("\"result\":{") {
        return Err(format!("layers not served: {layers}"));
    }
    let refused = request(&mut app.client, 6, "narwhal.object_summary", "{}")?;
    if refused != format!("{{\"session\":\"{SESSION}\",\"seq\":6,\"error\":\"invalid_arguments\"}}")
    {
        return Err(format!("static error code not served: {refused}"));
    }
    // A replayed sequence number closes the channel silently; the launcher's
    // lifetime socket then observes EOF (revocation, never app shutdown).
    writeln!(
        app.client,
        "{{\"session\":\"{SESSION}\",\"seq\":6,\"tool\":\"narwhal.application_info\",\"arguments\":{{}}}}"
    )
    .map_err(|e| e.to_string())?;
    let closed = read_line(&mut app.client, Duration::from_secs(30));
    if !matches!(&closed, Err(e) if e.starts_with("EOF")) {
        return Err(format!("replay did not close the channel: {closed:?}"));
    }
    let mut byte = [0u8; 1];
    app.lifetime
        .set_read_timeout(Some(Duration::from_secs(30)))
        .map_err(|e| e.to_string())?;
    if !matches!(app.lifetime.read(&mut byte), Ok(0)) {
        return Err("lifetime socket did not observe EOF".into());
    }
    if app.child.0.try_wait().map_err(|e| e.to_string())?.is_some() {
        return Err("closing the session must not exit the application".into());
    }
    drop(app.child);
    let log = log_text(&app.log);
    for needle in [
        "A7_PROBE selftest_refused",
        "A7_PROBE installed",
        "narwhal automation: read_session_closed_relaunch_session",
    ] {
        if !log.contains(needle) {
            return Err(format!("log lacks {needle:?}; log={}", app.log.display()));
        }
    }
    // Host-core diagnostics belong to the pilot probe only; the default session is quiet.
    if log.contains("\"phase\":\"service_register\"") != pilot {
        return Err(format!(
            "service_register marker present={} with pilot={pilot}; log={}",
            !pilot,
            app.log.display()
        ));
    }
    let selftest = format!("{PROBE_REFUSED} narwhal3d.automation_host._a7_selftest");
    if log
        .lines()
        .any(|l| l.contains(PROBE_REFUSED) && l.trim_end() != selftest)
    {
        return Err(format!(
            "an automation bpy timer was requested; log={}",
            app.log.display()
        ));
    }
    Ok(())
}

#[test]
#[ignore = "owned GUI: set NARWHAL_AUTOMATION_PUMP_BLENDER and run with --ignored"]
fn actual_native_pump_services_requests_without_bpy_timer() -> Result<(), String> {
    let binary = env::var_os("NARWHAL_AUTOMATION_PUMP_BLENDER")
        .map(PathBuf::from)
        .ok_or("NARWHAL_AUTOMATION_PUMP_BLENDER must name the candidate runtime (not a skip)")?
        .canonicalize()
        .map_err(|e| format!("candidate runtime unavailable: {e}"))?;
    let _lock = gui_lock()?;
    let base = env::temp_dir().join(format!(
        "a7-native-pump-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    served_natively(&binary, &base.join("default"), false)?;
    served_natively(&binary, &base.join("pilot"), true)?;
    eprintln!(
        "A7 native pump PASS: readiness, 3 reads, static error, replay close and lifetime EOF \
         serviced by default with every automation bpy timer refused (probe self-test RED); \
         pilot markers only under the pilot flag; logs={}",
        base.display()
    );
    let _ = fs::remove_dir_all(&base);
    Ok(())
}
