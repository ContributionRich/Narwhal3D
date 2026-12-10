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

// Input qualification glue: a host modal operator records what the host's own handler
// chain receives; simulated events enter the real window queue. No native service
// registration, dispatch or capture happens in Python.
const INPUT_DRIVER: &str = r#"import bpy

class NARWHAL_OT_input_witness(bpy.types.Operator):
    bl_idname = 'wm.narwhal_input_witness'
    bl_label = 'Input witness'
    def invoke(self, context, event):
        context.window_manager.modal_handler_add(self)
        return {'RUNNING_MODAL'}
    def modal(self, context, event):
        if event.type in {'A', 'F22', 'F23', 'F24', 'LEFTMOUSE', 'WHEELUPMOUSE'} and event.value in {'PRESS', 'RELEASE'}:
            print('NARWHAL_HOST_CORE_TEST host_saw', event.type, event.value,
                  event.unicode.encode().hex() or '-', int(event.shift), int(event.ctrl), flush=True)
        return {'PASS_THROUGH'}

bpy.utils.register_class(NARWHAL_OT_input_witness)

def finish():
    print('NARWHAL_HOST_CORE_TEST quit', flush=True)
    bpy.ops.wm.quit_blender()
    return None

def send():
    win = bpy.context.window_manager.windows[0]
    def key(name, **kw):
        win.event_simulate(name, 'PRESS', x=60, y=70, **kw)
        win.event_simulate(name, 'RELEASE', x=60, y=70)
    win.event_simulate('MOUSEMOVE', 'NOTHING', x=60, y=70)
    key('A', unicode='é')
    key('F22', shift=True, ctrl=True)
    win.event_simulate('LEFTMOUSE', 'PRESS', x=60, y=70)
    win.event_simulate('LEFTMOUSE', 'RELEASE', x=60, y=70)
    win.event_simulate('WHEELUPMOUSE', 'PRESS', x=60, y=70)
    key('F24')
    key('F23')
    key('F24')
    key('F23')
    key('F24')
    print('NARWHAL_HOST_CORE_TEST input_sent', flush=True)
    bpy.app.timers.register(finish, first_interval=1.0)
    return None

def start():
    win = bpy.context.window_manager.windows[0]
    with bpy.context.temp_override(window=win, area=win.screen.areas[0]):
        bpy.ops.wm.narwhal_input_witness('INVOKE_DEFAULT')
    print('NARWHAL_HOST_CORE_TEST witness_ready', flush=True)
    bpy.app.timers.register(send, first_interval=1.0)
    return None

bpy.app.timers.register(start, first_interval=2.0)
"#;

const INPUT_PREFIX: &str = "NARWHAL_HOST_CORE_INPUT ";
#[derive(Debug, Clone, PartialEq)]
struct InputMarker {
    phase: String,
    status: i32,
    fields: [i64; 9], // kind value code host_code modifiers flags x y handled
    text: String,
    line: usize,
}
const INPUT_KEYS: [&str; 8] = [
    "kind",
    "value",
    "code",
    "host_code",
    "modifiers",
    "flags",
    "x",
    "y",
];
// Fixed canonical producer schema only; any deviation is a refusal.
fn input_markers(log: &str) -> Result<Vec<InputMarker>, String> {
    let mut result = Vec::new();
    for (line, text) in log.lines().enumerate() {
        let Some(rest) = text.strip_prefix(INPUT_PREFIX) else {
            if text.contains(INPUT_PREFIX) {
                return Err(format!("embedded/truncated input marker at line {line}"));
            }
            continue;
        };
        let rest = rest
            .strip_prefix("{\"schema\":1,\"phase\":\"")
            .ok_or("invalid input marker schema")?;
        let rest = rest
            .strip_suffix(",\"source\":\"NARWHAL_HOST_CORE_PILOT_V1\"}")
            .ok_or("invalid input marker source")?;
        let (phase, rest) = rest.split_once("\",\"status\":").ok_or("invalid phase")?;
        let (status, mut rest) = rest.split_once(',').ok_or("invalid status")?;
        let mut fields = [0i64; 9];
        for (i, key) in INPUT_KEYS.iter().enumerate() {
            let prefix = format!("\"{key}\":");
            let tail = rest
                .strip_prefix(prefix.as_str())
                .ok_or("input field order")?;
            let (value, tail) = tail.split_once(',').ok_or("input field")?;
            fields[i] = value.parse().map_err(|_| "invalid numeric input field")?;
            rest = tail;
        }
        let tail = rest.strip_prefix("\"text\":\"").ok_or("input text")?;
        let (text_hex, tail) = tail.split_once("\",\"handled\":").ok_or("input handled")?;
        if text_hex.len() > 16 || !text_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("invalid input text".into());
        }
        fields[8] = tail.parse().map_err(|_| "invalid handled")?;
        result.push(InputMarker {
            phase: phase.into(),
            status: status.parse().map_err(|_| "invalid numeric status")?,
            fields,
            text: text_hex.into(),
            line,
        });
        if result.len() > 32 {
            return Err("input pilot emitted more than 32 markers".into());
        }
    }
    Ok(result)
}

fn test_lines(log: &str, phase: &str) -> Vec<usize> {
    let expected = format!("NARWHAL_HOST_CORE_TEST {phase}");
    log.lines()
        .enumerate()
        .filter_map(|(i, l)| (l == expected).then_some(i))
        .collect()
}

fn validate_input(log: &str, enabled: bool) -> Result<(), String> {
    let [ready, sent, quit] = ["witness_ready", "input_sent", "quit"].map(|p| test_lines(log, p));
    if ready.len() != 1
        || sent.len() != 1
        || quit.len() != 1
        || !(ready[0] < sent[0] && sent[0] < quit[0])
    {
        return Err("owned input driver phases missing or out of order".into());
    }
    let f24_seen = test_lines(log, "host_saw F24 PRESS - 0 0");
    // Pass-through events reach the host's own modal handler unchanged.
    let required_host = [
        "host_saw A PRESS c3a9 0 0",
        "host_saw F22 PRESS - 1 1",
        "host_saw LEFTMOUSE PRESS - 0 0",
        "host_saw LEFTMOUSE RELEASE - 0 0",
    ];
    for phase in required_host {
        if test_lines(log, phase).len() != 1 {
            return Err(format!(
                "host handler did not receive exactly one `{phase}`"
            ));
        }
    }
    require_mode(log, enabled)?;
    let trace = input_markers(log)?;
    if !enabled {
        if !trace.is_empty() || f24_seen.len() != 3 {
            return Err("default-off run published input or consumed an event".into());
        }
        return Ok(());
    }
    if trace.iter().any(|m| m.status != 0) {
        return Err(format!("nonzero input status: {trace:?}"));
    }
    let find = |phase: &str, f: &dyn Fn(&[i64; 9], &str) -> bool| {
        trace
            .iter()
            .filter(|m| m.phase == phase && f(&m.fields, &m.text))
            .collect::<Vec<_>>()
    };
    let checks: [(&str, Vec<&InputMarker>); 7] = [
        (
            "cursor motion",
            find("input", &|f, _| f[0] == 3 && f[6] == 60 && f[7] == 70),
        ),
        (
            "Unicode key",
            find("input", &|f, t| {
                f[0] == 1 && f[1] == 1 && f[2] == 65 && t == "c3a9"
            }),
        ),
        (
            "modifier key",
            find("input", &|f, _| {
                f[0] == 1 && f[1] == 1 && f[2] == 0x125 && f[4] == 3
            }),
        ),
        (
            "button press",
            find("input", &|f, _| f[0] == 2 && f[1] == 1 && f[2] == 1),
        ),
        (
            "button release",
            find("input", &|f, _| f[0] == 2 && f[1] == 2 && f[2] == 1),
        ),
        ("wheel", find("input", &|f, _| f[0] == 4 && f[2] == 1)),
        (
            "key release",
            find("input", &|f, _| f[0] == 1 && f[1] == 2 && f[2] == 65),
        ),
    ];
    for (what, found) in checks {
        // The runtime adds its own motion events (activation, button handling), so
        // motion at the simulated cursor must exist; every other kind is exact.
        let admitted = if what == "cursor motion" {
            !found.is_empty()
        } else {
            found.len() == 1
        };
        if !admitted {
            return Err(format!("expected exactly one {what} marker: {trace:?}"));
        }
    }
    let captures = find("input_capture", &|_, _| true);
    let releases = find("input_release", &|_, _| true);
    let consumed = find("input_consumed", &|f, _| {
        f[2] == 0x127 && f[5] & 2 == 2 && f[8] == 1
    });
    if captures.len() != 1 || releases.len() != 1 || consumed.len() != 1 {
        return Err(format!(
            "expected one capture, one consumption, one release: {trace:?}"
        ));
    }
    let (c, x, r) = (captures[0].line, consumed[0].line, releases[0].line);
    if !(ready[0] < c && c < x && x < r && r < quit[0]) {
        return Err("capture/consume/release out of order".into());
    }
    // The consumed press never reached the host handler; the others did.
    if f24_seen.len() != 2 || f24_seen.iter().any(|&l| c < l && l < r) {
        return Err(format!(
            "host saw the consumed event or lost a passed one: {f24_seen:?}"
        ));
    }
    if test_lines(log, "host_saw F24 RELEASE - 0 0").len() != 3 {
        return Err("captured receiver consumed more than the press".into());
    }
    // Focus is reported from the native window state; if present it must be consistent.
    let focus: Vec<_> = find("input", &|f, _| f[0] == 5);
    for m in &focus {
        let gained = m.fields[1] == 1;
        if gained != (m.fields[5] & 1 == 1) {
            return Err(format!(
                "focus marker inconsistent with FOCUSED flag: {m:?}"
            ));
        }
    }
    let markers = markers(log)?;
    if markers.first().map(|m| m.phase) != Some("init")
        || markers.last().map(|m| m.phase) != Some("teardown")
        || markers.iter().any(|m| m.status != 0)
    {
        return Err(format!(
            "host-core lifetime pilot did not init/teardown cleanly: {markers:?}"
        ));
    }
    Ok(())
}

const SESSION_PREFIX: &str = "NARWHAL_HOST_CORE_SESSION ";

/// A3: the shim prints exactly one activation line when it starts the session, with the
/// mode it decided itself. A runtime that made the session opt-in again prints none in a
/// flag-free run, so the default case cannot pass on it.
fn session_mode(log: &str) -> Result<&str, String> {
    let mut found = None;
    for (line, text) in log.lines().enumerate() {
        let Some(rest) = text.strip_prefix(SESSION_PREFIX) else {
            if text.contains(SESSION_PREFIX) {
                return Err(format!("embedded/truncated session line at line {line}"));
            }
            continue;
        };
        let mode = rest
            .strip_prefix("{\"schema\":1,\"mode\":\"")
            .and_then(|r| r.strip_suffix("\",\"source\":\"NARWHAL_HOST_CORE_PILOT_V1\"}"))
            .filter(|m| matches!(*m, "default" | "pilot"))
            .ok_or_else(|| format!("invalid session line at line {line}"))?;
        if found.replace(mode).is_some() {
            return Err("host-core session started more than once".into());
        }
    }
    found.ok_or_else(|| "host-core session never started (no activation line)".into())
}

fn require_mode(log: &str, enabled: bool) -> Result<(), String> {
    let expected = if enabled { "pilot" } else { "default" };
    match session_mode(log)? {
        mode if mode == expected => Ok(()),
        mode => Err(format!("session mode {mode}, expected {expected}")),
    }
}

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
    require_mode(log, enabled)?;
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
    run_owned(binary, resources, scripts, work, enabled, TERMINATE, false)
}

fn run_owned(
    binary: &Path,
    resources: &Path,
    scripts: &Path,
    work: &Path,
    enabled: bool,
    driver: &str,
    input: bool,
) -> Result<String, String> {
    fs::create_dir(work).map_err(|e| e.to_string())?;
    for name in ["config", "scripts", "datafiles"] {
        fs::create_dir(work.join(name)).map_err(|e| e.to_string())?;
    }
    let log_path = work.join("gui.log");
    let output = fs::File::create(&log_path).map_err(|e| e.to_string())?;
    let mut command = Command::new(binary);
    if input {
        // Real event path, deterministic input: the runtime ignores device events.
        command.arg("--enable-event-simulate");
    }
    command
        .args([
            "--factory-startup",
            "--noaudio",
            "--python-exit-code",
            "1",
            "--python-expr",
            driver,
        ])
        .env("BLENDER_SYSTEM_RESOURCES", resources)
        .env("BLENDER_SYSTEM_SCRIPTS", scripts)
        .env("BLENDER_USER_CONFIG", work.join("config"))
        .env("BLENDER_USER_SCRIPTS", work.join("scripts"))
        .env("BLENDER_USER_DATAFILES", work.join("datafiles"))
        .env_remove("NARWHAL_HOST_CORE_PILOT")
        .env_remove("NARWHAL_HOST_CORE_REDRAW_PILOT")
        .env_remove("NARWHAL_HOST_CORE_INPUT_PILOT")
        .current_dir(work)
        .stdin(Stdio::null())
        .stdout(output.try_clone().map_err(|e| e.to_string())?)
        .stderr(output);
    if enabled && input {
        command
            .env("NARWHAL_HOST_CORE_PILOT", "1")
            .env("NARWHAL_HOST_CORE_INPUT_PILOT", "1");
    } else if enabled {
        command
            .env("NARWHAL_HOST_CORE_PILOT", "1")
            .env("NARWHAL_HOST_CORE_REDRAW_PILOT", "1");
    }
    eprintln!(
        "owned host-core GUI: enabled={enabled}, input={input}, log={}",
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
fn actual_gui_input() -> Result<(), String> {
    let binary = env::var_os("NARWHAL_HOST_CORE_BLENDER")
        .map(PathBuf::from)
        .ok_or(
            "NARWHAL_HOST_CORE_BLENDER must specify the actual built GUI executable (not a skip)",
        )?
        .canonicalize()
        .map_err(|e| format!("actual Blender runtime unavailable: {e}"))?;
    let resources = env::var_os("NARWHAL_HOST_CORE_RESOURCES")
        .map(PathBuf::from)
        .ok_or("NARWHAL_HOST_CORE_RESOURCES must specify the candidate's compatible resource root")?
        .canonicalize()
        .map_err(|e| format!("candidate Blender resources unavailable: {e}"))?;
    let scripts = env::var_os("NARWHAL_HOST_CORE_SCRIPTS")
        .map(PathBuf::from)
        .unwrap_or_else(|| resources.join("scripts"))
        .canonicalize()
        .map_err(|e| format!("candidate Blender scripts unavailable: {e}"))?;
    let _gui_lock = gui_lock()?;
    let base = env::var_os("NARWHAL_HOST_CORE_ARTIFACTS")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    fs::create_dir_all(&base).map_err(|e| e.to_string())?;
    let root = base.join(format!(
        "host-core-input-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos()
    ));
    fs::create_dir(&root).map_err(|e| e.to_string())?;
    let run = |name: &str, enabled: bool| {
        run_owned(
            &binary,
            &resources,
            &scripts,
            &root.join(name),
            enabled,
            INPUT_DRIVER,
            true,
        )
    };
    let disabled = run("disabled", false)?;
    validate_input(&disabled, false).map_err(|e| format!("{e}; logs={}", root.display()))?;
    assert!(
        validate_input(&disabled, true).is_err(),
        "default-off input trace admitted"
    );
    let enabled = run("enabled", true)?;
    validate_input(&enabled, true).map_err(|e| format!("{e}; logs={}", root.display()))?;
    let focus = input_markers(&enabled)?
        .iter()
        .filter(|m| m.fields[0] == 5)
        .count();
    eprintln!(
        "host-core actual GUI input PASS: normalized motion/key/Unicode/modifiers/button/wheel, native capture consumed exactly the captured press before the host handler, default-off unchanged; focus markers observed={focus}; logs={}; IME/multi-window/Windows/macOS NOT QUALIFIED",
        root.display()
    );
    Ok(())
}

#[test]
fn input_trace_admission_rejects_faults() {
    let marker = |phase: &str, f: [i64; 9], text: &str| {
        format!(
            "{INPUT_PREFIX}{{\"schema\":1,\"phase\":\"{phase}\",\"status\":0,\"kind\":{},\"value\":{},\"code\":{},\"host_code\":{},\"modifiers\":{},\"flags\":{},\"x\":{},\"y\":{},\"text\":\"{text}\",\"handled\":{},\"source\":\"NARWHAL_HOST_CORE_PILOT_V1\"}}\n",
            f[0], f[1], f[2], f[3], f[4], f[5], f[6], f[7], f[8]
        )
    };
    let life = |phase: &str| {
        format!(
            "{PREFIX}{{\"schema\":1,\"phase\":\"{phase}\",\"status\":0,\"value\":0,\"source\":\"NARWHAL_HOST_CORE_PILOT_V1\"}}\n"
        )
    };
    let t = |p: &str| format!("NARWHAL_HOST_CORE_TEST {p}\n");
    let host = |p: &str| t(&format!("host_saw {p}"));
    let input = |f: [i64; 9], text: &str| marker("input", f, text);
    let good = [
        session_line("pilot"),
        life("init"),
        t("witness_ready"),
        input([5, 1, 0, 0, 0, 1, 60, 70, 0], ""),
        input([3, 0, 0, 4, 0, 1, 60, 70, 0], ""),
        input([1, 1, 65, 97, 0, 1, 60, 70, 0], "c3a9"),
        host("A PRESS c3a9 0 0"),
        input([1, 2, 65, 97, 0, 1, 60, 70, 0], ""),
        input([1, 1, 0x125, 321, 3, 1, 60, 70, 0], ""),
        host("F22 PRESS - 1 1"),
        input([2, 1, 1, 1, 0, 1, 60, 70, 0], ""),
        host("LEFTMOUSE PRESS - 0 0"),
        input([2, 2, 1, 1, 0, 1, 60, 70, 0], ""),
        host("LEFTMOUSE RELEASE - 0 0"),
        input([4, 1, 1, 10, 0, 1, 60, 70, 0], ""),
        host("F24 PRESS - 0 0"),
        host("F24 RELEASE - 0 0"),
        marker("input_capture", [1, 1, 0x126, 322, 0, 0, 60, 70, 0], ""),
        marker("input_consumed", [1, 1, 0x127, 323, 0, 3, 60, 70, 1], ""),
        host("F24 RELEASE - 0 0"),
        marker("input_release", [1, 1, 0x126, 322, 0, 0, 60, 70, 0], ""),
        host("F24 PRESS - 0 0"),
        host("F24 RELEASE - 0 0"),
        t("input_sent"),
        t("quit"),
        life("teardown"),
    ]
    .concat();
    validate_input(&good, true).unwrap();
    assert!(validate_input(&good, false).is_err());
    let leaked = good.replacen(
        &marker("input_release", [1, 1, 0x126, 322, 0, 0, 60, 70, 0], ""),
        &format!(
            "{}{}",
            host("F24 PRESS - 0 0"),
            marker("input_release", [1, 1, 0x126, 322, 0, 0, 60, 70, 0], "")
        ),
        1,
    );
    assert!(
        validate_input(&leaked, true)
            .unwrap_err()
            .contains("consumed event")
    );
    for (from, to) in [
        ("\"text\":\"c3a9\"", "\"text\":\"\""),
        ("\"modifiers\":3", "\"modifiers\":1"),
        (
            "\"phase\":\"input_capture\",\"status\":0",
            "\"phase\":\"input_capture\",\"status\":5",
        ),
        ("\"flags\":3", "\"flags\":1"),
        (
            "\"schema\":1,\"phase\":\"input\"",
            "\"schema\":2,\"phase\":\"input\"",
        ),
        ("\"kind\":4", "\"kind\":3"),
        (
            "\"x\":60,\"y\":70,\"text\":\"\",\"handled\":0,\"source\":\"NARWHAL_HOST_CORE_PILOT_V1\"}\nNARWHAL_HOST_CORE_INPUT {\"schema\":1,\"phase\":\"input\",\"status\":0,\"kind\":1",
            "\"x\":61,\"y\":70,\"text\":\"\",\"handled\":0,\"source\":\"NARWHAL_HOST_CORE_PILOT_V1\"}\nNARWHAL_HOST_CORE_INPUT {\"schema\":1,\"phase\":\"input\",\"status\":0,\"kind\":1",
        ),
    ] {
        let faulty = good.replacen(from, to, 1);
        assert_ne!(faulty, good, "{from}");
        assert!(validate_input(&faulty, true).is_err(), "{from} accepted");
    }
    let inconsistent_focus = good.replacen(
        &input([5, 1, 0, 0, 0, 1, 60, 70, 0], ""),
        &input([5, 1, 0, 0, 0, 0, 60, 70, 0], ""),
        1,
    );
    assert!(validate_input(&inconsistent_focus, true).is_err());
    for phase in ["witness_ready", "input_sent", "quit"] {
        assert!(validate_input(&good.replace(&t(phase), ""), true).is_err());
    }
    let disabled: String = good
        .lines()
        .filter(|l| !l.starts_with(INPUT_PREFIX) && !l.starts_with(PREFIX))
        .map(|l| format!("{l}\n"))
        .collect::<String>()
        .replacen(
            &host("F24 RELEASE - 0 0"),
            &format!("{}{}", host("F24 PRESS - 0 0"), host("F24 RELEASE - 0 0")),
            2,
        );
    let disabled = disabled.replacen(
        &format!("{}{}", host("F24 PRESS - 0 0"), host("F24 RELEASE - 0 0")),
        &host("F24 RELEASE - 0 0"),
        1,
    );
    assert!(
        validate_input(&disabled, false)
            .unwrap_err()
            .contains("expected default")
    );
    let disabled = disabled.replacen(&session_line("pilot"), &session_line("default"), 1);
    assert!(validate_input(&disabled, false).is_ok(), "{disabled}");
    assert!(validate_input(&disabled.replacen(&session_line("default"), "", 1), false).is_err());
    assert!(
        validate_input(
            &format!("{disabled}{}", input([3, 0, 0, 4, 0, 0, 1, 1, 0], "")),
            false
        )
        .is_err()
    );
}

#[cfg(test)]
fn session_line(mode: &str) -> String {
    format!(
        "{SESSION_PREFIX}{{\"schema\":1,\"mode\":\"{mode}\",\"source\":\"NARWHAL_HOST_CORE_PILOT_V1\"}}\n"
    )
}

/// A3: recorded traces for both activation modes. A flag-free run admits only a session
/// that the shim itself started in `default` mode; the pilot runs must say `pilot`.
#[test]
fn session_mode_admission() {
    let window = "NARWHAL_HOST_CORE_TEST window_opened\nNARWHAL_HOST_CORE_TEST window_close_begin\nNARWHAL_HOST_CORE_TEST window_close_end\nNARWHAL_HOST_CORE_TEST replacement_begin\nNARWHAL_HOST_CORE_TEST replacement_end\nNARWHAL_HOST_CORE_TEST quit\n";
    let default = format!("{}{window}", session_line("default"));
    assert_eq!(session_mode(&default), Ok("default"));
    assert_eq!(session_mode(&session_line("pilot")), Ok("pilot"));
    validate(&default, false).unwrap();
    // Pre-flip runtime: no flag, no session, no line.
    assert!(
        validate(window, false)
            .unwrap_err()
            .contains("never started")
    );
    // Opt-in regression that still reports itself honestly.
    let pilot_in_default = format!("{}{window}", session_line("pilot"));
    assert!(
        validate(&pilot_in_default, false)
            .unwrap_err()
            .contains("expected default")
    );
    for bad in [
        format!("{}{}", session_line("default"), session_line("default")),
        session_line("opt-in"),
        session_line("default").replace("\"schema\":1", "\"schema\":2"),
        session_line("default").replace("PILOT_V1", "PILOT_V0"),
        format!("x{}", session_line("default")),
        session_line("default").replace("}\n", "\n"),
    ] {
        assert!(session_mode(&bad).is_err(), "admitted: {bad}");
    }
}

#[test]
fn trace_admission_rejects_faults() {
    let window = "NARWHAL_HOST_CORE_TEST window_opened\nNARWHAL_HOST_CORE_TEST window_close_begin\nNARWHAL_HOST_CORE_TEST window_close_end\n";
    let disabled = format!(
        "{}{window}NARWHAL_HOST_CORE_TEST replacement_begin\nNARWHAL_HOST_CORE_TEST replacement_end\nNARWHAL_HOST_CORE_TEST quit\n",
        session_line("default")
    );
    assert!(validate(&disabled, false).is_ok());
    assert!(validate(&disabled, true).is_err());
    let marker = |phase: &str, status: i32, value: u64| {
        format!(
            "{PREFIX}{{\"schema\":1,\"phase\":\"{phase}\",\"status\":{status},\"value\":{value},\"source\":\"NARWHAL_HOST_CORE_PILOT_V1\"}}\n"
        )
    };
    let good = format!(
        "{}{}{}{}{}{}NARWHAL_HOST_CORE_TEST replacement_begin\n{}{}NARWHAL_HOST_CORE_TEST replacement_end\nNARWHAL_HOST_CORE_TEST quit\n{}{}",
        session_line("pilot"),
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

// Native startup qualification glue (#218 A6): report the state the runtime's native
// startup hook left before any application code runs. Nothing is changed from Python.
const STARTUP_DRIVER: &str = r#"import bpy, os
p = bpy.context.preferences
u = bpy.context.scene.unit_settings
print('NARWHAL_STARTUP_STATE', os.getpid(), os.environ.get('NARWHAL3D_NATIVE_STARTUP') or '-',
      len(bpy.data.objects), len(bpy.data.scenes), u.system, u.length_unit, u.mass_unit,
      int(p.use_preferences_save), int(p.view.show_splash), flush=True)
if not bpy.app.background:
    bpy.app.timers.register(lambda: bpy.ops.wm.quit_blender(), first_interval=1.0)
"#;
const STARTUP_APPLIED: &str =
    "[narwhal3d] NARWHAL_NATIVE_STARTUP_V1 applied: NARWHAL3D_NATIVE_STARTUP=";

/// The hook replaced an inherited marker with this process's own, and the startup data is
/// session-only, splash-free, empty and in millimetres before Python ran.
fn validate_startup(log: &str) -> Result<(), String> {
    let applied: Vec<&str> = log
        .lines()
        .filter_map(|line| line.strip_prefix(STARTUP_APPLIED))
        .collect();
    let states: Vec<Vec<&str>> = log
        .lines()
        .filter_map(|line| line.strip_prefix("NARWHAL_STARTUP_STATE "))
        .map(|rest| rest.split(' ').collect())
        .collect();
    let ([marker], [state]) = (applied.as_slice(), states.as_slice()) else {
        return Err(format!(
            "expected one native startup line and one state line, got {} and {}",
            applied.len(),
            states.len()
        ));
    };
    let [
        pid,
        seen,
        objects,
        scenes,
        system,
        length,
        mass,
        save,
        splash,
    ] = state.as_slice()
    else {
        return Err(format!("malformed startup state: {state:?}"));
    };
    let own = format!("1:{pid}");
    for (label, actual, expected) in [
        ("hook marker", *marker, own.as_str()),
        ("Python-visible marker", *seen, own.as_str()),
        ("objects", *objects, "0"),
        ("unit system", *system, "METRIC"),
        ("length unit", *length, "MILLIMETERS"),
        ("mass unit", *mass, "KILOGRAMS"),
        ("preferences saved on exit", *save, "0"),
        ("splash", *splash, "0"),
    ] {
        if actual != expected {
            return Err(format!("{label}: expected {expected}, got {actual}"));
        }
    }
    if scenes.parse::<u32>().map_err(|e| e.to_string())? == 0 {
        return Err("startup data has no scene".into());
    }
    Ok(())
}

fn run_startup(
    binary: &Path,
    resources: &Path,
    scripts: &Path,
    work: &Path,
    background: bool,
) -> Result<String, String> {
    fs::create_dir(work).map_err(|e| e.to_string())?;
    for name in ["config", "scripts", "datafiles"] {
        fs::create_dir(work.join(name)).map_err(|e| e.to_string())?;
    }
    let log_path = work.join("startup.log");
    let output = fs::File::create(&log_path).map_err(|e| e.to_string())?;
    let mut command = Command::new(binary);
    if background {
        command.arg("-b");
    }
    command
        .args([
            "--factory-startup",
            // Blender spells it with one dash; "--noaudio" is loaded as a file name.
            "-noaudio",
            "--python-exit-code",
            "1",
            "--python-expr",
            STARTUP_DRIVER,
        ])
        .env("BLENDER_SYSTEM_RESOURCES", resources)
        .env("BLENDER_SYSTEM_SCRIPTS", scripts)
        .env("BLENDER_USER_CONFIG", work.join("config"))
        .env("BLENDER_USER_SCRIPTS", work.join("scripts"))
        .env("BLENDER_USER_DATAFILES", work.join("datafiles"))
        // A marker inherited from a parent must never stand for this process.
        .env("NARWHAL3D_NATIVE_STARTUP", "1:1")
        .current_dir(work)
        .stdin(Stdio::null())
        .stdout(output.try_clone().map_err(|e| e.to_string())?)
        .stderr(output);
    let mut child = OwnedChild(
        command
            .spawn()
            .map_err(|e| format!("cannot launch owned runtime: {e}"))?,
    );
    let status = wait(&mut child, &log_path, DEADLINE)
        .map_err(|e| format!("{e}; log={}", log_path.display()))?;
    if !status.success() {
        return Err(format!(
            "owned runtime exited {status}; log={}",
            log_path.display()
        ));
    }
    fs::read_to_string(&log_path).map_err(|e| e.to_string())
}

#[test]
fn actual_gui_startup() -> Result<(), String> {
    let binary = env::var_os("NARWHAL_HOST_CORE_BLENDER")
        .map(PathBuf::from)
        .ok_or(
            "NARWHAL_HOST_CORE_BLENDER must specify the actual built GUI executable (not a skip)",
        )?
        .canonicalize()
        .map_err(|e| format!("actual Blender runtime unavailable: {e}"))?;
    let resources = env::var_os("NARWHAL_HOST_CORE_RESOURCES")
        .map(PathBuf::from)
        .ok_or("NARWHAL_HOST_CORE_RESOURCES must specify the candidate's compatible resource root")?
        .canonicalize()
        .map_err(|e| format!("candidate Blender resources unavailable: {e}"))?;
    let scripts = env::var_os("NARWHAL_HOST_CORE_SCRIPTS")
        .map(PathBuf::from)
        .unwrap_or_else(|| resources.join("scripts"))
        .canonicalize()
        .map_err(|e| format!("candidate Blender scripts unavailable: {e}"))?;
    let _gui_lock = gui_lock()?;
    let base = env::var_os("NARWHAL_HOST_CORE_ARTIFACTS")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    fs::create_dir_all(&base).map_err(|e| e.to_string())?;
    let root = base.join(format!(
        "host-core-startup-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos()
    ));
    fs::create_dir(&root).map_err(|e| e.to_string())?;
    for (name, background) in [("background", true), ("window", false)] {
        let log = run_startup(&binary, &resources, &scripts, &root.join(name), background)?;
        validate_startup(&log).map_err(|e| format!("{name}: {e}; logs={}", root.display()))?;
    }
    eprintln!(
        "native startup actual PASS: background and windowed starts were session-only, splash-free, empty and millimetre before Python, with this process's own marker; logs={}; Windows/macOS NOT QUALIFIED",
        root.display()
    );
    Ok(())
}

#[test]
fn startup_trace_admission_rejects_faults() {
    let good = format!(
        "{STARTUP_APPLIED}1:77\nNARWHAL_STARTUP_STATE 77 1:77 0 1 METRIC MILLIMETERS KILOGRAMS 0 0\n"
    );
    validate_startup(&good).unwrap();
    for (from, to) in [
        ("V1 applied: ", "V1 skipped: "),
        ("=1:77\n", "=1:78\n"),
        (" 77 1:77 ", " 77 1:1 "),
        (" 77 1:77 ", " 77 - "),
        (" 1:77 0 1 ", " 1:77 3 1 "),
        (" 0 1 METRIC", " 0 0 METRIC"),
        ("METRIC MILLI", "IMPERIAL MILLI"),
        ("MILLIMETERS", "METERS"),
        ("KILOGRAMS", "GRAMS"),
        ("KILOGRAMS 0 0", "KILOGRAMS 1 0"),
        ("KILOGRAMS 0 0", "KILOGRAMS 0 1"),
        ("KILOGRAMS 0 0\n", "KILOGRAMS 0\n"),
    ] {
        let bad = good.replacen(from, to, 1);
        assert_ne!(bad, good, "{from}");
        assert!(validate_startup(&bad).is_err(), "admitted: {from} -> {to}");
    }
    assert!(validate_startup(&format!("{good}{good}")).is_err());
}
