//! OURS: disposable release-runner fixture, never a simulator for application APIs.
//! The existing Python unittest framework installs copies under fake tool names.
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env,
    error::Error,
    fs::{self, OpenOptions, TryLockError},
    io::Write,
    path::{Path, PathBuf},
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// `$NARWHAL_LOCK_DIR` when set and non-empty, else the fixture's own `$TMPDIR`.
fn lock_dir() -> Result<PathBuf> {
    match env::var_os("NARWHAL_LOCK_DIR").filter(|d| !d.is_empty()) {
        Some(dir) => Ok(dir.into()),
        None => Ok(env::var_os("TMPDIR").ok_or("TMPDIR missing")?.into()),
    }
}

fn marker(suite: &str) -> Option<&'static str> {
    Some(match suite {
        "test_extrude_preview_gpu.py" => "EXTRUDE PREVIEW GPU PASSED",
        "test_v4_live.py" => "V4_LIVE_RESULT",
        "test_shell_fixes_gui.py" => "SHELL_FIXES_RESULT",
        "test_render_quality_gui.py" => "RENDER_QUALITY_RESULT",
        "test_component_fillet_gui.py" => "COMPONENT_FILLET_RESULT",
        "test_fillet_mouse_gui.py" => "FILLET_MOUSE_RESULT",
        "test_face_pick_gui.py" => "FACE_PICK_RESULT",
        "test_preferences_gui.py" => "PREFERENCES_GUI_RESULT",
        "test_window_overlay_gui.py" => "WINDOW_OVERLAY_RESULT",
        "test_native_painter_gui.py" => "NATIVE_PAINTER_RESULT",
        "test_gumball_extrude_scale_gui.py" => "GUMBALL_GUI_RESULT",
        "test_edge_pick_gui.py" => "EDGE_PICK_RESULT",
        "test_split_isocurve_pick_gui.py" => "SPLIT_PICK_RESULT",
        "test_workspace_dialogs_gui.py" | "test_report121_124_gui.py" => "WORKSPACE_DIALOGS_RESULT",
        "test_right_dock_rmb_gui.py" => "RIGHT_DOCK_RMB_RESULT",
        "test_project_to_cplane_gui.py" => "PROJECT_TO_CPLANE_GUI_RESULT",
        "test_trim_live_performance_gui.py" => "TRIM_LIVE_RESULT",
        _ => return None,
    })
}

fn basename(path: &str) -> &str {
    Path::new(path)
        .file_name()
        .and_then(|p| p.to_str())
        .unwrap_or("")
}

fn lock_free(path: &Path) -> Result<bool> {
    let lock = OpenOptions::new().create(true).append(true).open(path)?;
    match lock.try_lock() {
        Ok(()) => Ok(true),
        Err(TryLockError::WouldBlock) => Ok(false),
        Err(e) => Err(e.into()),
    }
}

fn live_result(suite: &str, phase: &Value, gpu: bool, mode: &str) -> Result<(Vec<String>, i32)> {
    let marker = marker(suite).ok_or_else(|| format!("unknown harness suite: {suite}"))?;
    let mut lines = Vec::new();
    if mode != "missing-marker" {
        lines.push(if suite == "test_trim_live_performance_gui.py" {
            format!(
                "{marker} {} checks 1 failures {}",
                if mode == "failed-result" {
                    "failed"
                } else {
                    "passed"
                },
                u8::from(mode == "failed-result")
            )
        } else if gpu {
            if mode == "failed-result" {
                "GPU FAILED".into()
            } else {
                marker.into()
            }
        } else {
            // Match the reference's JSON spacing and field order, including null phase.
            format!(
                "{marker} {{\"phase\": {phase}, \"status\": {}}}",
                json!(if mode == "failed-result" {
                    "failed"
                } else {
                    "passed"
                })
            )
        });
    }
    if suite != "test_trim_live_performance_gui.py" {
        if mode == "draw-error" {
            lines.push("panel failed: asynchronous fixture failure".into());
        }
        if mode == "viewport-error" {
            lines.push("viewport setup fixture failed".into());
        }
    }
    Ok((lines, if mode == "exit-error" { 7 } else { 0 }))
}

fn copy_executable(output: &Path) -> Result<()> {
    fs::copy(env::current_exe()?, output)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(output, fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

fn following<'a>(args: &'a [String], flag: &str) -> Result<&'a str> {
    args.iter()
        .position(|s| s == flag)
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
        .ok_or_else(|| format!("missing harness argument after {flag}").into())
}

fn run() -> Result<i32> {
    // Refuse outside this explicitly disposable harness, before producing any verdict.
    let log = env::var_os("HARNESS_CALLS")
        .filter(|s| !s.is_empty())
        .ok_or("runner-fixture requires the disposable release harness (HARNESS_CALLS)")?;
    let args: Vec<_> = env::args().skip(1).collect();
    let environment: BTreeMap<_, _> = env::vars().collect();
    let invoked = env::args().next().ok_or("missing executable argument")?;
    // A shebang interpreter received the PATH-resolved script name; a native
    // process receives bare argv[0] instead. Preserve the reference's log identity.
    let executable = if Path::new(&invoked).components().count() == 1 {
        env::current_exe()?.to_string_lossy().into_owned()
    } else {
        invoked
    };
    let live = args.iter().any(|s| s == "--enable-event-simulate");
    let gpu = args
        .iter()
        .any(|s| basename(s) == "test_extrude_preview_gpu.py");
    let host = args.iter().any(|s| {
        matches!(
            basename(s),
            "test_ai_settings_popup_gui.py"
                | "test_preview_responsiveness_gui.py"
                | "test_trim_box_gui.py"
        )
    });
    let mut row =
        json!({"executable":executable,"args":args,"env":environment,"cwd":env::current_dir()?});
    if host {
        let temp = lock_dir()?;
        row["locks_free"] = json!([
            lock_free(&temp.join("narwhal3d_gui.lock"))?,
            lock_free(&temp.join("narwhal3d-heavy-build.lock"))?,
        ]);
    }
    let mut suite = None;
    let phase = environment
        .get("NARWHAL_PREF_TEST_PHASE")
        .map_or(Value::Null, |s| json!(s));
    if live || gpu {
        let selected = args
            .windows(2)
            .filter(|p| p[0] == "--python")
            .map(|p| basename(&p[1]))
            .find(|p| *p != "bootstrap.py")
            .ok_or("live harness suite missing")?
            .to_owned();
        let prefs =
            PathBuf::from(env::var_os("NARWHAL3D_SETTINGS_FILE").ok_or("settings file missing")?);
        let existed = prefs.exists();
        row["suite"] = json!(selected);
        row["phase"] = phase.clone();
        row["prefs"] = json!(prefs);
        row["existed"] = json!(existed);
        row["previous"] = if existed {
            json!(fs::read_to_string(&prefs)?)
        } else {
            Value::Null
        };
        row["locked"] = json!(!lock_free(&lock_dir()?.join("narwhal3d_gui.lock"))?);
        fs::write(
            prefs,
            format!("{{\"suite\": {}, \"phase\": {phase}}}", json!(selected)),
        )?;
        suite = Some(selected);
    }
    let mut log = OpenOptions::new().create(true).append(true).open(log)?;
    log.write_all(format!("{row}\n").as_bytes())?;
    if let Some(suite) = suite {
        let mode = if environment.get("HARNESS_FAIL_SUITE") == Some(&suite) {
            environment
                .get("HARNESS_FAILURE")
                .map_or("", String::as_str)
        } else {
            ""
        };
        let (lines, code) = live_result(&suite, &phase, gpu, mode)?;
        for line in lines {
            println!("{line}");
        }
        return Ok(code);
    }
    if environment
        .get("HARNESS_FAIL_SUITE")
        .is_some_and(|s| args.contains(s))
    {
        return Ok(7);
    }
    let name = basename(&executable);
    if name == "cargo"
        && args.iter().any(|s| s == "build")
        && args
            .iter()
            .any(|s| s == "native/automation_test_driver/Cargo.toml")
    {
        let output =
            Path::new(following(&args, "--target-dir")?).join("debug/automation-test-driver");
        fs::create_dir_all(output.parent().unwrap())?;
        copy_executable(&output)?;
    }
    // run_tests.sh executes the compact observer qualifier and the snapshot-SDK lifetime
    // qualifier mutations it just built; the stub build must materialize both (as itself)
    // so each recorded call is the next suite, not exit 127.
    if name == "cargo"
        && args.iter().any(|s| s == "build")
        && args
            .iter()
            .any(|s| s == "native/document_observer/tests/Cargo.toml")
    {
        let target = Path::new(following(&args, "--target-dir")?);
        for binary in [
            "debug/qualify",
            "debug/lifetime_sdk_mutations",
            "debug/observer-gate",
            "debug/observer-qualify",
            "debug/observer-qualify-lifetime",
        ] {
            let output = target.join(binary);
            fs::create_dir_all(output.parent().unwrap())?;
            copy_executable(&output)?;
        }
    }
    // The real qualifier leaves exactly one receipt under <output>/qualification/qualify-*/,
    // which run_tests.sh consumes for the compact verification suite (argument 6 is <output>).
    if name == "qualify" {
        let output = args
            .get(5)
            .ok_or("qualify: missing output directory argument")?;
        let receipt = Path::new(output).join("qualification/qualify-fixture");
        fs::create_dir_all(&receipt)?;
        fs::write(receipt.join("receipt.json"), "{}\n")?;
    }
    if name == "automation-test-driver"
        && environment
            .get("HARNESS_FAIL_DRIVER_SUITE")
            .is_some_and(|s| Some(s.as_str()) == following(&args, "--suite").ok())
    {
        return Ok(7);
    }
    if matches!(name, "rustc" | "cc") && args.iter().any(|s| s == "-o") {
        copy_executable(Path::new(following(&args, "-o")?))?;
    }
    Ok(0)
}

fn main() {
    match run() {
        Ok(code) => std::process::exit(code),
        Err(error) => {
            eprintln!("runner-fixture: {error}");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_markers_and_all_failure_modes() {
        let suites = [
            ("test_extrude_preview_gpu.py", "EXTRUDE PREVIEW GPU PASSED"),
            ("test_v4_live.py", "V4_LIVE_RESULT"),
            ("test_shell_fixes_gui.py", "SHELL_FIXES_RESULT"),
            ("test_render_quality_gui.py", "RENDER_QUALITY_RESULT"),
            ("test_component_fillet_gui.py", "COMPONENT_FILLET_RESULT"),
            ("test_fillet_mouse_gui.py", "FILLET_MOUSE_RESULT"),
            ("test_face_pick_gui.py", "FACE_PICK_RESULT"),
            ("test_preferences_gui.py", "PREFERENCES_GUI_RESULT"),
            ("test_window_overlay_gui.py", "WINDOW_OVERLAY_RESULT"),
            ("test_native_painter_gui.py", "NATIVE_PAINTER_RESULT"),
            ("test_gumball_extrude_scale_gui.py", "GUMBALL_GUI_RESULT"),
            ("test_edge_pick_gui.py", "EDGE_PICK_RESULT"),
            ("test_split_isocurve_pick_gui.py", "SPLIT_PICK_RESULT"),
            ("test_workspace_dialogs_gui.py", "WORKSPACE_DIALOGS_RESULT"),
            ("test_report121_124_gui.py", "WORKSPACE_DIALOGS_RESULT"),
            ("test_right_dock_rmb_gui.py", "RIGHT_DOCK_RMB_RESULT"),
            (
                "test_project_to_cplane_gui.py",
                "PROJECT_TO_CPLANE_GUI_RESULT",
            ),
            ("test_trim_live_performance_gui.py", "TRIM_LIVE_RESULT"),
        ];
        for (suite, expected) in suites {
            assert_eq!(marker(suite), Some(expected));
            let gpu = suite == "test_extrude_preview_gpu.py";
            for mode in [
                "",
                "missing-marker",
                "failed-result",
                "exit-error",
                "draw-error",
                "viewport-error",
            ] {
                let (lines, code) = live_result(suite, &json!("write"), gpu, mode).unwrap();
                assert_eq!(code, if mode == "exit-error" { 7 } else { 0 });
                assert_eq!(lines.is_empty(), mode == "missing-marker");
                if mode == "failed-result" {
                    assert!(lines[0].contains(if gpu { "FAILED" } else { "failed" }));
                } else if !lines.is_empty() {
                    assert!(lines[0].starts_with(expected));
                }
                assert_eq!(
                    lines.len() > 1,
                    suite != "test_trim_live_performance_gui.py"
                        && matches!(mode, "draw-error" | "viewport-error")
                );
            }
        }
        assert!(live_result("not-a-suite", &Value::Null, false, "").is_err());
    }
}
