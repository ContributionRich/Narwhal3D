//! Actual-runtime qualification of the native hooks (R1 clipboard, R2 natively attached
//! input receiver with region-local coordinates, R3 repeating timers). The runtime loads
//! ui_core itself (NARWHAL_UI_CORE_LIBRARY) and ui_core's probe reports what reaches Rust.
//!   rustc +1.95.0 --edition=2024 --test native/host_core/host/actual_hooks.rs -o /tmp/hooks
//!   NARWHAL_HOOKS_BLENDER=/abs/blender NARWHAL_HOOKS_RESOURCES=/abs/5.2 \
//!   NARWHAL_UI_CORE_LIBRARY=/abs/libnarwhal_ui_core.so /tmp/hooks --ignored
//! Needs a private display and session bus (never the desktop): run it under Xvfb with
//! dbus-run-session. Without the variables only the trace-admission tests run.
use std::{
    env, fs,
    path::PathBuf,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const PROBE: &str = "NARWHAL_UI_HOOKS ";
const DRIVER_PREFIX: &str = "NARWHAL_UI_HOOKS_TEST ";
const ATTACH: &str = "NARWHAL_HOST_CORE_ATTACH ";
const PROBE_TEXT: &str = "narwhal hooks \u{20ac} probe";
const HOST_TEXT: &str = "from host \u{e9} side";
const DEADLINE: Duration = Duration::from_secs(60);

// Unavoidable host test glue only: simulated events enter the real window queue and the
// host's own clipboard property is read and written for the cross-check. No native
// registration, routing, clipboard or timer call happens in Python.
const DRIVER: &str = r#"import bpy, json
def out(**kw):
    print('NARWHAL_UI_HOOKS_TEST ' + json.dumps(kw), flush=True)
def target():
    win = bpy.context.window_manager.windows[0]
    for index, area in enumerate(win.screen.areas, 1):
        if area.type == 'VIEW_3D':
            for region in area.regions:
                if region.type == 'WINDOW':
                    return win, index, region
def press():
    win, index, region = target()
    x, y = region.x + 37, region.y + 23
    out(step='press', x=x, y=y, area_index=index, rw=region.width, rh=region.height)
    win.event_simulate('MOUSEMOVE', 'NOTHING', x=x, y=y)
    win.event_simulate('LEFTMOUSE', 'PRESS', x=x, y=y)
    win.event_simulate('LEFTMOUSE', 'RELEASE', x=x, y=y)
    win.event_simulate('F20', 'PRESS', x=x, y=y)
    win.event_simulate('F20', 'RELEASE', x=x, y=y)
    bpy.app.timers.register(read_back, first_interval=0.5)
def read_back():
    wm = bpy.context.window_manager
    out(step='host_clipboard', text=wm.clipboard)
    wm.clipboard = 'from host é side'
    win, index, region = target()
    win.event_simulate('F19', 'PRESS', x=region.x + 5, y=region.y + 5)
    win.event_simulate('F19', 'RELEASE', x=region.x + 5, y=region.y + 5)
    bpy.app.timers.register(pixel, first_interval=1.0)
_handle = []
def read_pixels():
    # R4: the region source paints a magenta square at region-local (10..34) of the 3D
    # view right after the host composes it; a window overlay runs later in the same
    # frame and reads the window framebuffer back (host test glue only).
    import gpu
    if _handle[1:]:
        return
    _handle.append(True)
    win, index, region = target()
    fb = gpu.state.active_framebuffer_get()
    def at(x, y):
        v = fb.read_color(x, y, 1, 1, 4, 0, 'FLOAT')
        return ' '.join('%.2f' % c for c in list(v.to_list()[0][0])[:3])
    out(step='pixel', inside=at(region.x + 20, region.y + 20), outside=at(region.x + 60, region.y + 60))
    bpy.app.timers.register(finish, first_interval=0.2)
def pixel():
    _handle.append(bpy.types.Window.draw_handler_add(read_pixels, (), 'POST_PIXEL'))
    for area in target()[0].screen.areas:
        area.tag_redraw()
def finish():
    bpy.types.Window.draw_handler_remove(_handle[0])
    out(step='quit')
    bpy.ops.wm.quit_blender()
bpy.app.timers.register(press, first_interval=2.0)
"#;

fn json_lines(log: &str, prefix: &str) -> Vec<serde_like::Value> {
    log.lines()
        .filter_map(|l| l.find(prefix).map(|at| &l[at + prefix.len()..]))
        .map(serde_like::parse)
        .collect()
}

/// Admission of one run's trace. Every hook must be observed through Rust.
fn validate(log: &str) -> Result<(), String> {
    let attach = json_lines(log, ATTACH);
    if attach.len() != 1
        || attach[0].get("loaded") != Some("true")
        || attach[0].get("status") != Some("0")
    {
        return Err(format!("runtime did not attach ui_core exactly once: {attach:?}"));
    }
    let probe = json_lines(log, PROBE);
    let driver = json_lines(log, DRIVER_PREFIX);
    let find = |v: &[serde_like::Value], key: &str, val: &str| -> Vec<serde_like::Value> {
        v.iter().filter(|e| e.get(key) == Some(val)).cloned().collect()
    };
    let attached = find(&probe, "event", "attach");
    if attached.len() != 1
        || attached[0].get("status") != Some("0")
        || attached[0].get("timer") != Some("0")
    {
        return Err(format!("ui_core attach/register/timer refused: {attached:?}"));
    }
    // R2: the press reaches Rust with the region under the pointer, region-local.
    let expect = find(&driver, "step", "press");
    let [expect] = expect.as_slice() else {
        return Err("driver press step missing".into());
    };
    let presses: Vec<_> = find(&probe, "event", "input")
        .into_iter()
        .filter(|e| e.get("kind") == Some("2") && e.get("value") == Some("1"))
        .collect();
    let [press] = presses.as_slice() else {
        return Err(format!("expected one button press in Rust, got {presses:?}"));
    };
    for (got, want) in [
        ("x", "x"),
        ("y", "y"),
        ("area_index", "area_index"),
        ("rw", "rw"),
        ("rh", "rh"),
    ] {
        if press.get(got) != expect.get(want) {
            return Err(format!("press {got}: {:?} != {:?}", press.get(got), expect.get(want)));
        }
    }
    for (key, want) in [("area", "1"), ("region", "1"), ("rx", "37"), ("ry", "23"), ("code", "1")]
    {
        if press.get(key) != Some(want) {
            return Err(format!("press {key}: {:?} != {want}", press.get(key)));
        }
    }
    // R1: Rust writes, Rust and the host read it back; the host writes, Rust reads it.
    let write = find(&probe, "event", "clipboard_write");
    let [write] = write.as_slice() else {
        return Err("F20 clipboard write never reached Rust".into());
    };
    if write.get("set") != Some("0")
        || write.get("get") != Some("0")
        || write.get("text") != Some(PROBE_TEXT)
    {
        return Err(format!("Rust clipboard round trip failed: {write:?}"));
    }
    let host = find(&driver, "step", "host_clipboard");
    if host.len() != 1 || host[0].get("text") != Some(PROBE_TEXT) {
        return Err(format!("host clipboard does not hold Rust's text: {host:?}"));
    }
    let read = find(&probe, "event", "clipboard_read");
    if read.len() != 1 || read[0].get("get") != Some("0") || read[0].get("text") != Some(HOST_TEXT)
    {
        return Err(format!("Rust did not read the host's clipboard text: {read:?}"));
    }
    // R3: the repeating timer fired 1..=5 in order on the main-loop pump, then stopped.
    let fired: Vec<String> = find(&probe, "event", "timer")
        .iter()
        .filter_map(|e| e.get("fired").map(str::to_owned))
        .collect();
    if fired != ["1", "2", "3", "4", "5"] {
        return Err(format!("timer did not repeat 1..=5 then stop: {fired:?}"));
    }
    // R4: the paint-time source was asked for the 3D view's main region and its list was
    // composed into the window: magenta inside the square, the host's own pixels outside.
    let paint = find(&probe, "event", "paint");
    if paint.len() != 1 || paint[0].get("area") != Some("1") || paint[0].get("region") != Some("1") {
        return Err(format!("region source never asked for the 3D view: {paint:?}"));
    }
    let pixel = find(&driver, "step", "pixel");
    let magenta = "1.00 0.00 1.00";
    if pixel.len() != 1
        || pixel[0].get("inside") != Some(magenta)
        || pixel[0].get("outside") == Some(magenta)
    {
        return Err(format!("source list not composed into the window: {pixel:?}"));
    }
    if find(&driver, "step", "quit").len() != 1 {
        return Err("driver did not reach quit".into());
    }
    Ok(())
}

#[test]
#[ignore = "needs the patched runtime, ui_core and a private display"]
fn actual_runtime_hooks() -> Result<(), String> {
    let var = |name: &str| {
        env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or(format!("{name} must be an absolute path"))
    };
    let blender = var("NARWHAL_HOOKS_BLENDER")?;
    let resources = var("NARWHAL_HOOKS_RESOURCES")?;
    let library = var("NARWHAL_UI_CORE_LIBRARY")?;
    if env::var_os("DISPLAY").is_none() {
        return Err("no private DISPLAY".into());
    }
    let work = env::temp_dir().join(format!("narwhal-hooks-{}", std::process::id()));
    fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    for name in ["config", "scripts", "datafiles"] {
        fs::create_dir_all(work.join(name)).map_err(|e| e.to_string())?;
    }
    let log_path = work.join("gui.log");
    let log = fs::File::create(&log_path).map_err(|e| e.to_string())?;
    let mut child = Command::new(&blender)
        .args([
            "--enable-event-simulate",
            "--factory-startup",
            "--noaudio",
            "--python-exit-code",
            "1",
            "--python-expr",
            DRIVER,
        ])
        .env("BLENDER_SYSTEM_RESOURCES", &resources)
        .env("BLENDER_USER_CONFIG", work.join("config"))
        .env("BLENDER_USER_SCRIPTS", work.join("scripts"))
        .env("BLENDER_USER_DATAFILES", work.join("datafiles"))
        .env("NARWHAL_UI_CORE_LIBRARY", &library)
        .env("NARWHAL_UI_CORE_HOOKS_PROBE", "1")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("NARWHAL_HOST_CORE_PILOT")
        .env_remove("NARWHAL_HOST_CORE_INPUT_PILOT")
        .current_dir(&work)
        .stdin(Stdio::null())
        .stdout(log.try_clone().map_err(|e| e.to_string())?)
        .stderr(log)
        .spawn()
        .map_err(|e| format!("cannot launch runtime: {e}"))?;
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            break status;
        }
        if start.elapsed() > DEADLINE {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("runtime exceeded deadline; log={}", log_path.display()));
        }
        thread::sleep(Duration::from_millis(100));
    };
    let text = fs::read_to_string(&log_path).map_err(|e| e.to_string())?;
    eprintln!("{text}");
    if !status.success() {
        return Err(format!("runtime exited {status}"));
    }
    validate(&text)?;
    let _ = fs::remove_dir_all(&work);
    Ok(())
}

fn good_trace() -> String {
    [
        "NARWHAL_HOST_CORE_ATTACH {\"schema\":1,\"variable\":\"NARWHAL_UI_CORE_LIBRARY\",\"loaded\":true,\"status\":0}",
        "NARWHAL_UI_HOOKS {\"event\":\"attach\",\"status\":0,\"timer\":0}",
        "NARWHAL_UI_HOOKS {\"event\":\"timer\",\"fired\":1}",
        "NARWHAL_UI_HOOKS {\"area\":1,\"event\":\"paint\",\"h\":700,\"region\":1,\"w\":900}",
        "NARWHAL_UI_HOOKS_TEST {\"step\": \"press\", \"x\": 100, \"y\": 80, \"area_index\": 4, \"rw\": 900, \"rh\": 700}",
        "NARWHAL_UI_HOOKS {\"area\":1,\"area_index\":4,\"code\":1,\"event\":\"input\",\"kind\":2,\"region\":1,\"rh\":700,\"rw\":900,\"rx\":37,\"ry\":23,\"value\":1,\"x\":100,\"y\":80}",
        "NARWHAL_UI_HOOKS {\"area\":1,\"area_index\":4,\"code\":1,\"event\":\"input\",\"kind\":2,\"region\":1,\"rh\":700,\"rw\":900,\"rx\":37,\"ry\":23,\"value\":2,\"x\":100,\"y\":80}",
        "NARWHAL_UI_HOOKS {\"event\":\"clipboard_write\",\"get\":0,\"set\":0,\"text\":\"narwhal hooks \u{20ac} probe\"}",
        "NARWHAL_UI_HOOKS {\"event\":\"timer\",\"fired\":2}",
        "NARWHAL_UI_HOOKS_TEST {\"step\": \"host_clipboard\", \"text\": \"narwhal hooks \\u20ac probe\"}",
        "NARWHAL_UI_HOOKS {\"event\":\"clipboard_read\",\"get\":0,\"text\":\"from host \u{e9} side\"}",
        "NARWHAL_UI_HOOKS {\"event\":\"timer\",\"fired\":3}",
        "NARWHAL_UI_HOOKS {\"event\":\"timer\",\"fired\":4}",
        "NARWHAL_UI_HOOKS {\"event\":\"timer\",\"fired\":5}",
        "NARWHAL_UI_HOOKS_TEST {\"step\": \"pixel\", \"inside\": \"1.00 0.00 1.00\", \"outside\": \"0.24 0.24 0.24\"}",
        "NARWHAL_UI_HOOKS_TEST {\"step\": \"quit\"}",
    ]
    .join("\n")
}

#[test]
fn trace_admission_accepts_good_and_rejects_each_missing_hook() {
    let good = good_trace();
    validate(&good).unwrap();
    let faults: [(&str, &str); 11] = [
        ("\"loaded\":true", "\"loaded\":false"),
        ("\"rx\":37,\"ry\":23,\"value\":1", "\"rx\":0,\"ry\":0,\"value\":1"),
        ("\"region\":1,\"rh\":700,\"rw\":900,\"rx\":37,\"ry\":23,\"value\":1", "\"region\":0,\"rh\":700,\"rw\":900,\"rx\":37,\"ry\":23,\"value\":1"),
        ("\"step\": \"host_clipboard\", \"text\": \"narwhal hooks \\u20ac probe\"", "\"step\": \"host_clipboard\", \"text\": \"\""),
        ("\"get\":0,\"text\":\"from host", "\"get\":4,\"text\":\"from host"),
        ("{\"event\":\"timer\",\"fired\":5}", "{\"event\":\"timer\",\"fired\":6}"),
        ("\"set\":0", "\"set\":-1"),
        ("\"timer\":0}", "\"timer\":-1}"),
        ("{\"step\": \"quit\"}", "{\"step\": \"other\"}"),
        ("\"inside\": \"1.00 0.00 1.00\"", "\"inside\": \"0.24 0.24 0.24\""),
        ("\"event\":\"paint\"", "\"event\":\"unpainted\""),
    ];
    for (from, to) in faults {
        assert!(good.contains(from), "fault anchor missing: {from}");
        let bad = good.replacen(from, to, 1);
        assert!(validate(&bad).is_err(), "accepted fault {from} -> {to}");
    }
    // A sixth timer call (no stop) and a duplicated attach are refused too.
    let extra = format!("{good}\nNARWHAL_UI_HOOKS {{\"event\":\"timer\",\"fired\":6}}");
    assert!(validate(&extra).is_err());
    let twice = good.replacen("NARWHAL_HOST_CORE_ATTACH", "NARWHAL_HOST_CORE_ATTACH {}\nNARWHAL_HOST_CORE_ATTACH", 1);
    assert!(validate(&twice).is_err());
}

/// Flat JSON objects of scalars only (what both producers emit); no external crates.
mod serde_like {
    #[derive(Clone, Debug, Default)]
    pub struct Value(pub Vec<(String, String)>);
    impl Value {
        pub fn get(&self, key: &str) -> Option<&str> {
            self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
        }
    }
    fn string(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Option<String> {
        let mut out = String::new();
        loop {
            match chars.next()? {
                '"' => return Some(out),
                '\\' => match chars.next()? {
                    'u' => {
                        let hex: String = (0..4).filter_map(|_| chars.next()).collect();
                        out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
                    }
                    'n' => out.push('\n'),
                    c => out.push(c),
                },
                c => out.push(c),
            }
        }
    }
    pub fn parse(text: &str) -> Value {
        let mut value = Value::default();
        let mut chars = text.trim().chars().peekable();
        if chars.next() != Some('{') {
            return value;
        }
        loop {
            while matches!(chars.peek(), Some(' ' | ',')) {
                chars.next();
            }
            if chars.next() != Some('"') {
                return value;
            }
            let Some(key) = string(&mut chars) else { return value };
            while matches!(chars.peek(), Some(' ' | ':')) {
                chars.next();
            }
            let scalar = if chars.peek() == Some(&'"') {
                chars.next();
                string(&mut chars)
            } else {
                let mut raw = String::new();
                while let Some(&c) = chars.peek() {
                    if c == ',' || c == '}' {
                        break;
                    }
                    raw.push(c);
                    chars.next();
                }
                Some(raw.trim().to_owned())
            };
            let Some(scalar) = scalar else { return value };
            value.0.push((key, scalar));
        }
    }
}
