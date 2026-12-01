//! Standalone actual-GUI pilot qualification, not a complete host/API gate.
//! rustc +1.95.0 --edition=2024 --test native/host_core/host/actual_host.rs -o /tmp/host-actual
//! NARWHAL_HOST_CORE_BLENDER=/absolute/blender NARWHAL_HOST_CORE_RESOURCES=/installed/5.2 /tmp/host-actual
//! Candidate resource overrides apply only to owned children, never the gate. Logs persist
//! under NARWHAL_HOST_CORE_ARTIFACTS (default: the system temporary directory).
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const PREFIX: &str = "NARWHAL_HOST_CORE ";
const LIMIT: u64 = 4 * 1024 * 1024;
const DEADLINE: Duration = Duration::from_secs(35);
// Unavoidable Blender API test glue only: schedule owned file replacement and
// normal termination. No pilot registration, dispatch or handle access in Python.
// Persistent=True keeps this timer valid while factory-file loading clears timers.
const TERMINATE: &str = r#"import bpy

def finish():
    print('NARWHAL_HOST_CORE_TEST quit', flush=True)
    bpy.ops.wm.quit_blender()
    return None

def replace_file():
    print('NARWHAL_HOST_CORE_TEST replacement_begin', flush=True)
    bpy.ops.wm.read_factory_settings(use_empty=True)
    print('NARWHAL_HOST_CORE_TEST replacement_end', flush=True)
    bpy.app.timers.register(finish, first_interval=2.0)
    return None

def close_owned_window():
    print('NARWHAL_HOST_CORE_TEST window_close_begin', flush=True)
    with bpy.context.temp_override(window=owned_window):
        bpy.ops.wm.window_close()
    print('NARWHAL_HOST_CORE_TEST window_close_end', flush=True)
    bpy.app.timers.register(replace_file, first_interval=2.0, persistent=True)
    return None

def open_owned_window():
    global owned_window
    previous = set(bpy.context.window_manager.windows)
    bpy.ops.wm.window_new()
    created = set(bpy.context.window_manager.windows) - previous
    assert len(created) == 1, 'expected exactly one owned secondary window'
    owned_window = created.pop()
    print('NARWHAL_HOST_CORE_TEST window_opened', flush=True)
    bpy.app.timers.register(close_owned_window, first_interval=2.0)
    return None

bpy.app.timers.register(open_owned_window, first_interval=2.0)
"#;

#[derive(Debug, PartialEq)]
struct Marker<'a> {
    phase: &'a str,
    status: i32,
    value: u64,
    line: usize,
}

// Decode only the producer's fixed canonical schema, not a general JSON engine.
fn markers(log: &str) -> Result<Vec<Marker<'_>>, String> {
    let mut result = Vec::new();
    for (line, text) in log.lines().enumerate() {
        let Some(text) = text.strip_prefix(PREFIX) else {
            if text.contains(PREFIX) {
                return Err(format!("embedded/truncated pilot marker at line {line}"));
            }
            continue;
        };
        let text = text
            .strip_prefix("{\"schema\":1,\"phase\":\"")
            .ok_or("invalid pilot marker schema")?;
        let (phase, text) = text.split_once("\",\"status\":").ok_or("invalid phase")?;
        let (status, text) = text.split_once(",\"value\":").ok_or("invalid status")?;
        let value = text
            .strip_suffix(",\"source\":\"NARWHAL_HOST_CORE_PILOT_V1\"}")
            .ok_or("invalid pilot source revision")?;
        result.push(Marker {
            phase,
            status: status.parse().map_err(|_| "invalid numeric status")?,
            value: value.parse().map_err(|_| "invalid numeric value")?,
            line,
        });
        if result.len() > 16 {
            return Err("pilot emitted more than 16 markers".into());
        }
    }
    Ok(result)
}

fn termination_lines(log: &str) -> Result<(usize, usize, usize), String> {
    let positions = ["replacement_begin", "replacement_end", "quit"].map(|phase| {
        let expected = format!("NARWHAL_HOST_CORE_TEST {phase}");
        let lines: Vec<_> = log
            .lines()
            .enumerate()
            .filter_map(|(i, line)| (line == expected).then_some(i))
            .collect();
        if lines.len() == 1 {
            Ok(lines[0])
        } else {
            Err(format!("missing/repeated owned termination phase: {phase}"))
        }
    });
    let [begin, end, quit] = positions;
    let (begin, end, quit) = (begin?, end?, quit?);
    if !(begin < end && end < quit) {
        return Err("owned file replacement/termination out of order".into());
    }
    Ok((begin, end, quit))
}

fn validate(log: &str, enabled: bool) -> Result<(), String> {
    let (begin, end, quit) = termination_lines(log)?;
    let window_phases = ["window_opened", "window_close_begin", "window_close_end"].map(|phase| {
        let expected = format!("NARWHAL_HOST_CORE_TEST {phase}");
        let positions: Vec<_> = log
            .lines()
            .enumerate()
            .filter_map(|(i, s)| (s == expected).then_some(i))
            .collect();
        if positions.len() != 1 {
            return Err(format!("missing/repeated owned window phase: {phase}"));
        }
        Ok(positions[0])
    });
    let [opened, close_begin, close_end] = window_phases;
    let (opened, close_begin, close_end) = (opened?, close_begin?, close_end?);
    if !(opened < close_begin && close_begin < close_end && close_end < begin) {
        return Err("owned window/file lifecycle out of order".into());
    }
    let trace = markers(log)?;
    if !enabled {
        return if trace.is_empty() {
            Ok(())
        } else {
            Err("default-off run emitted pilot markers".into())
        };
    }
    if trace.iter().any(|m| m.status != 0) {
        return Err(format!("nonzero pilot status: {trace:?}"));
    }
    if trace.iter().any(|m| {
        !matches!(
            m.phase,
            "init"
                | "event"
                | "invalidate"
                | "teardown"
                | "task_event"
                | "queue_cancelled"
                | "queue_closed"
                | "redraw_requested"
                | "redraw_delivered"
        )
    }) {
        return Err(format!("unexpected pilot phase: {trace:?}"));
    }
    if trace.first().map(|m| (m.phase, m.value)) != Some(("init", 0))
        || trace.iter().filter(|m| m.phase == "init").count() != 1
        || trace.last().map(|m| m.phase) != Some("teardown")
        || trace.iter().filter(|m| m.phase == "teardown").count() != 1
    {
        return Err(format!("missing/repeated init or teardown: {trace:?}"));
    }
    let events: Vec<_> = trace
        .iter()
        .filter(|m| m.phase == "event")
        .map(|m| m.value)
        .collect();
    if events != [1, 2, 3] {
        return Err(format!(
            "expected exactly tick events 1,2,3; got {events:?}"
        ));
    }
    // Invalidation must occur inside the actual file-replacement call, not merely
    // because polling notices different pointers on some later event-loop tick.
    if !trace
        .iter()
        .any(|m| m.phase == "invalidate" && begin < m.line && m.line < end)
    {
        return Err("no native invalidation during owned file replacement".into());
    }
    if !trace
        .iter()
        .any(|m| m.phase == "task_event" && m.value > 0 && m.line < begin)
    {
        return Err("no native queued callback before replacement".into());
    }
    if !trace
        .iter()
        .any(|m| m.phase == "queue_cancelled" && m.value == 4 && begin < m.line && m.line < end)
    {
        return Err("no queued-task cancellation inside replacement".into());
    }
    if !trace
        .iter()
        .any(|m| m.phase == "queue_closed" && m.value == 4 && m.line > quit)
    {
        return Err("no pending-task cancellation on normal quit".into());
    }
    if !trace.iter().any(|m| {
        m.phase == "queue_cancelled" && m.value == 4 && close_begin < m.line && m.line < close_end
    }) {
        return Err("no queued-task cancellation inside owned window close".into());
    }
    let requests: Vec<_> = trace
        .iter()
        .filter(|m| m.phase == "redraw_requested")
        .collect();
    let deliveries: Vec<_> = trace
        .iter()
        .filter(|m| m.phase == "redraw_delivered")
        .collect();
    if requests.len() != 1
        || deliveries.len() != 1
        || requests[0].value != 32
        || deliveries[0].value != 1
        || requests[0].line >= deliveries[0].line
        || deliveries[0].line >= opened
    {
        return Err("no coalesced native worker redraw before owned window creation".into());
    }
    if trace.last().unwrap().line <= quit || trace.last().unwrap().value < 3 {
        return Err("teardown did not follow normal owned quit".into());
    }
    Ok(())
}

struct OwnedChild(Child);
impl OwnedChild {
    fn stop(&mut self) {
        // Only this Child handle is signalled. Never pkill/killall or enumerate apps.
        let _ = self.0.kill();
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            match self.0.try_wait() {
                Ok(Some(_)) | Err(_) => return,
                Ok(None) => thread::sleep(Duration::from_millis(20)),
            }
        }
    }
}
impl Drop for OwnedChild {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            self.stop();
        }
    }
}

fn wait(child: &mut OwnedChild, log: &Path, limit: Duration) -> Result<ExitStatus, String> {
    let deadline = Instant::now() + limit;
    loop {
        if fs::metadata(log).map_err(|e| e.to_string())?.len() > LIMIT {
            return Err(format!("owned GUI log exceeded {LIMIT} bytes"));
        }
        if let Some(status) = child.0.try_wait().map_err(|e| e.to_string())? {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            return Err(format!("owned GUI exceeded {}s deadline", limit.as_secs()));
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn gui_lock() -> Result<fs::File, String> {
    let path = env::temp_dir().join("narwhal3d_gui.lock");
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|e| format!("cannot open shared GUI lock: {e}"))?;
    let deadline = Instant::now() + DEADLINE;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(20));
            }
            Err(e) => return Err(format!("shared GUI lock unavailable within deadline: {e}")),
        }
    }
}

fn run_gui(
    binary: &Path,
    resources: &Path,
    scripts: &Path,
    work: &Path,
    enabled: bool,
) -> Result<String, String> {
    fs::create_dir(work).map_err(|e| e.to_string())?;
    for name in ["config", "scripts", "datafiles"] {
        fs::create_dir(work.join(name)).map_err(|e| e.to_string())?;
    }
    let log_path = work.join("gui.log");
    let output = fs::File::create(&log_path).map_err(|e| e.to_string())?;
    let mut command = Command::new(binary);
    command
        .args([
            "--factory-startup",
            "--noaudio",
            "--python-exit-code",
            "1",
            "--python-expr",
            TERMINATE,
        ])
        .env("BLENDER_SYSTEM_RESOURCES", resources)
        .env("BLENDER_SYSTEM_SCRIPTS", scripts)
        .env("BLENDER_USER_CONFIG", work.join("config"))
        .env("BLENDER_USER_SCRIPTS", work.join("scripts"))
        .env("BLENDER_USER_DATAFILES", work.join("datafiles"))
        .env_remove("NARWHAL_HOST_CORE_PILOT")
        .env_remove("NARWHAL_HOST_CORE_REDRAW_PILOT")
        .current_dir(work)
        .stdin(Stdio::null())
        .stdout(output.try_clone().map_err(|e| e.to_string())?)
        .stderr(output);
    if enabled {
        command
            .env("NARWHAL_HOST_CORE_PILOT", "1")
            .env("NARWHAL_HOST_CORE_REDRAW_PILOT", "1");
    }
    eprintln!(
        "owned host-core GUI: enabled={enabled}, log={}",
        log_path.display()
    );
    let mut child = OwnedChild(
        command
            .spawn()
            .map_err(|e| format!("cannot launch owned GUI: {e}"))?,
    );
    let status = wait(&mut child, &log_path, DEADLINE)
        .map_err(|e| format!("{e}; log={}", log_path.display()))?;
    if !status.success() {
        return Err(format!(
            "owned GUI exited {status}; log={}",
            log_path.display()
        ));
    }
    if fs::metadata(&log_path).map_err(|e| e.to_string())?.len() > LIMIT {
        return Err("owned GUI final log exceeded bound".into());
    }
    fs::read_to_string(&log_path).map_err(|e| e.to_string())
}

#[test]
fn actual_gui() -> Result<(), String> {
    let binary = env::var_os("NARWHAL_HOST_CORE_BLENDER")
        .map(PathBuf::from)
        .ok_or(
            "NARWHAL_HOST_CORE_BLENDER must specify the actual built GUI executable (not a skip)",
        )?
        .canonicalize()
        .map_err(|e| format!("actual Blender runtime unavailable: {e}"))?;
    if !binary.is_file() {
        return Err("actual Blender runtime is not a file".into());
    }
    let resources = env::var_os("NARWHAL_HOST_CORE_RESOURCES")
        .map(PathBuf::from)
        .ok_or("NARWHAL_HOST_CORE_RESOURCES must specify the candidate's compatible resource root")?
        .canonicalize()
        .map_err(|e| format!("candidate Blender resources unavailable: {e}"))?;
    if !resources.is_dir() {
        return Err("NARWHAL_HOST_CORE_RESOURCES is not a directory".into());
    }
    let scripts = env::var_os("NARWHAL_HOST_CORE_SCRIPTS")
        .map(PathBuf::from)
        .unwrap_or_else(|| resources.join("scripts"))
        .canonicalize()
        .map_err(|e| format!("candidate Blender scripts unavailable: {e}"))?;
    if !scripts.join("startup").is_dir() || !scripts.join("modules/bpy").is_dir() {
        return Err("candidate scripts lack startup or modules/bpy".into());
    }
    let _gui_lock = gui_lock()?;
    let base = env::var_os("NARWHAL_HOST_CORE_ARTIFACTS")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    fs::create_dir_all(&base).map_err(|e| e.to_string())?;
    let root = base.join(format!(
        "host-core-actual-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos()
    ));
    fs::create_dir(&root).map_err(|e| e.to_string())?;
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let disabled = run_gui(&binary, &resources, &scripts, &root.join("disabled"), false)?;
    validate(&disabled, false)?;
    if env::var("NARWHAL_HOST_CORE_EXPECT_DISABLED_AS_ENABLED").as_deref() == Ok("1") {
        // Deliberate actual-host RED control: require enabled evidence from the
        // real default-off process. This must fail without changing producers.
        return validate(&disabled, true);
    }
    assert!(
        validate(&disabled, true).is_err(),
        "actual disabled trace passed enabled admission"
    );
    let enabled = run_gui(&binary, &resources, &scripts, &root.join("enabled"), true)?;
    validate(&enabled, true).map_err(|e| format!("{e}; logs={}", root.display()))?;
    eprintln!(
        "host-core actual GUI PASS: default-off, queued callback, replacement cancellation, shutdown drain, owned secondary-window close, coalesced native worker redraw; logs={}; primary-window close/Windows/macOS NOT QUALIFIED",
        root.display()
    );
    Ok(())
}

#[test]
fn trace_admission_rejects_faults() {
    let window = "NARWHAL_HOST_CORE_TEST window_opened\nNARWHAL_HOST_CORE_TEST window_close_begin\nNARWHAL_HOST_CORE_TEST window_close_end\n";
    let disabled = format!(
        "{window}NARWHAL_HOST_CORE_TEST replacement_begin\nNARWHAL_HOST_CORE_TEST replacement_end\nNARWHAL_HOST_CORE_TEST quit\n"
    );
    assert!(validate(&disabled, false).is_ok());
    assert!(validate(&disabled, true).is_err());
    let marker = |phase: &str, status: i32, value: u64| {
        format!(
            "{PREFIX}{{\"schema\":1,\"phase\":\"{phase}\",\"status\":{status},\"value\":{value},\"source\":\"NARWHAL_HOST_CORE_PILOT_V1\"}}\n"
        )
    };
    let good = format!(
        "{}{}{}{}{}NARWHAL_HOST_CORE_TEST replacement_begin\n{}{}NARWHAL_HOST_CORE_TEST replacement_end\nNARWHAL_HOST_CORE_TEST quit\n{}{}",
        marker("init", 0, 0),
        marker("event", 0, 1),
        marker("event", 0, 2),
        marker("event", 0, 3),
        marker("task_event", 0, 1),
        marker("queue_cancelled", 0, 4),
        marker("invalidate", 0, 4),
        marker("queue_closed", 0, 4),
        marker("teardown", 0, 5)
    );
    let good = good.replacen("NARWHAL_HOST_CORE_TEST replacement_begin", &format!(
        "NARWHAL_HOST_CORE_TEST window_opened\nNARWHAL_HOST_CORE_TEST window_close_begin\n{}NARWHAL_HOST_CORE_TEST window_close_end\nNARWHAL_HOST_CORE_TEST replacement_begin", marker("queue_cancelled", 0, 4)), 1);
    let good = good.replacen(
        "NARWHAL_HOST_CORE_TEST window_opened",
        &format!(
            "{}{}NARWHAL_HOST_CORE_TEST window_opened",
            marker("redraw_requested", 0, 32),
            marker("redraw_delivered", 0, 1)
        ),
        1,
    );
    assert!(validate(&good, true).is_ok());
    assert!(validate(&good, false).is_err());
    let no_window_cancel = good.replacen(&marker("queue_cancelled", 0, 4), "", 1);
    assert!(
        validate(&no_window_cancel, true)
            .unwrap_err()
            .contains("inside owned window close")
    );
    let no_window_close = good.replace("NARWHAL_HOST_CORE_TEST window_close_end\n", "");
    assert!(validate(&no_window_close, true).is_err());
    for phase in [
        "init",
        "event",
        "invalidate",
        "teardown",
        "task_event",
        "queue_cancelled",
        "queue_closed",
        "redraw_requested",
        "redraw_delivered",
    ] {
        let faulty = good
            .lines()
            .filter(|line| !line.contains(&format!("\"phase\":\"{phase}\"")))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(validate(&faulty, true).is_err(), "missing {phase} accepted");
    }
    assert!(validate(&good.replace("\"status\":0", "\"status\":5"), true).is_err());
    assert!(validate(&good.replace("\"value\":2", "\"value\":9"), true).is_err());
    assert!(validate(&good.replace("\"schema\":1", "\"schema\":2"), true).is_err());
    assert!(markers(&marker("invalidate", 0, 1).repeat(17)).is_err());
    let late = good.replace(&marker("invalidate", 0, 4), "").replace(
        "NARWHAL_HOST_CORE_TEST quit",
        &format!("{}NARWHAL_HOST_CORE_TEST quit", marker("invalidate", 0, 4)),
    );
    assert!(
        validate(&late, true).is_err(),
        "polling-only invalidation accepted"
    );
}

#[test]
fn supervisor_deadline_and_output_bound() {
    let log = env::temp_dir().join(format!("host-core-supervisor-{}.log", std::process::id()));
    let file = fs::File::create(&log).unwrap();
    let mut child = OwnedChild(
        Command::new("/bin/sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    assert!(
        wait(&mut child, &log, Duration::from_millis(30))
            .unwrap_err()
            .contains("deadline")
    );
    // Output-bound rejection uses the same owned process; then explicitly reap it.
    file.set_len(LIMIT + 1).unwrap();
    assert!(
        wait(&mut child, &log, Duration::from_secs(1))
            .unwrap_err()
            .contains("exceeded")
    );
    child.stop();
    assert!(child.0.try_wait().unwrap().is_some());
    fs::remove_file(log).unwrap();
}
