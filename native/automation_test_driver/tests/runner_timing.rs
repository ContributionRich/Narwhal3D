//! Exercise the actual shell producer without loading runtimes or running suites.
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}
fn runner() -> String {
    fs::read_to_string(root().join("run_tests.sh")).unwrap()
}
fn timing_producer(source: &str) -> &str {
    let start = source
        .find("TEST_TIMINGS_FILE=")
        .expect("timing initialization");
    let function = source[start..]
        .find("run() {\n")
        .expect("actual run function")
        + start;
    let end = source[function..].find("\n}\n").expect("run function end") + function + 3;
    &source[start..end]
}

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        static SERIAL: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "narwhal-runner-timing-{}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
fn execute(producer: &str, commands: &str, scratch: &Path, override_file: Option<&Path>) -> Output {
    let script = format!("set -euo pipefail\nexport TMPDIR=\"$1\"\n{producer}\n{commands}\n");
    let mut command = Command::new("timeout");
    command
        .args(["--kill-after=2s", "10s", "bash", "-c", &script, "fixture"])
        .arg(scratch)
        .env_remove("NARWHAL_TEST_TIMINGS_FILE");
    if let Some(path) = override_file {
        command.env("NARWHAL_TEST_TIMINGS_FILE", path);
    }
    command.output().unwrap()
}
#[derive(Debug, PartialEq)]
struct Row {
    label: String,
    status: i32,
    elapsed: u64,
}
fn rows(output: &Output) -> Result<(PathBuf, Vec<Row>), String> {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let paths: Vec<_> = stdout
        .lines()
        .filter_map(|line| line.strip_prefix("Suite timings: "))
        .collect();
    if paths.len() != 1 {
        return Err(format!("missing/ambiguous timing path: {stdout}"));
    }
    let path = PathBuf::from(paths[0]);
    let raw = fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let mut lines = raw.lines();
    if lines.next() != Some("suite\tstatus\telapsed_seconds") {
        return Err("wrong TSV header".into());
    }
    let mut rows = Vec::new();
    for line in lines {
        let fields: Vec<_> = line.split('\t').collect();
        if fields.len() != 3 {
            return Err(format!("bad timing row: {line}"));
        }
        rows.push(Row {
            label: fields[0].into(),
            status: fields[1].parse::<i32>().map_err(|e| e.to_string())?,
            elapsed: fields[2].parse::<u64>().map_err(|e| e.to_string())?,
        });
    }
    Ok((path, rows))
}
const COMMANDS: &str = r#"
run "first: success" bash -c 'printf "first\n" >> "$1"' child "$TMPDIR/effects"
run "second: success" bash -c 'printf "second\n" >> "$1"' child "$TMPDIR/effects"
run "third: failure" bash -c 'printf "third\n" >> "$1"; exit 7' child "$TMPDIR/effects"
printf 'UNREACHABLE\n'
"#;
fn failure_contract(producer: &str) -> Result<(), String> {
    let scratch = Scratch::new();
    let output = execute(producer, COMMANDS, &scratch.0, None);
    if output.status.code() != Some(7) {
        return Err(format!("lost exit 7: {:?}", output.status));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    for label in ["first: success", "second: success"] {
        if !stdout.lines().any(|line| line == format!("PASS: {label}")) {
            return Err(format!("lost PASS: {label}"));
        }
    }
    if stderr != "FAIL: third: failure (exit 7)\n"
        || stdout.contains("UNREACHABLE")
        || stdout.contains("PASS: third: failure")
    {
        return Err(format!("changed failure contract: {stdout}\n{stderr}"));
    }
    let (_, actual) = rows(&output)?;
    let expected = [
        ("first: success", 0),
        ("second: success", 0),
        ("third: failure", 7),
    ];
    if actual.len() != expected.len()
        || !actual
            .iter()
            .zip(expected)
            .all(|(row, (label, status))| row.label == label && row.status == status)
    {
        return Err(format!(
            "missing/unordered success or failure timing rows: {actual:?}"
        ));
    }
    if fs::read_to_string(scratch.0.join("effects")).map_err(|e| e.to_string())?
        != "first\nsecond\nthird\n"
    {
        return Err("commands not executed in order".into());
    }
    Ok(())
}

#[test]
fn actual_run_preserves_success_failure_and_incremental_order_under_errexit() {
    failure_contract(timing_producer(&runner())).unwrap();
    let source = runner();
    let scratch = Scratch::new();
    let output = execute(
        timing_producer(&source),
        "run 'success only' true",
        &scratch.0,
        None,
    );
    assert!(output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .any(|l| l == "PASS: success only")
    );
    assert!(output.stderr.is_empty());
    let (_, actual) = rows(&output).unwrap();
    assert_eq!(actual.len(), 1);
    assert_eq!(actual[0].status, 0);
    assert_eq!(actual[0].label, "success only");
}

#[test]
fn actual_run_outputs_are_per_process_and_never_cache_outcomes() {
    let source = runner();
    let producer = timing_producer(&source);
    let scratch = Scratch::new();
    let first = execute(producer, "run identical true", &scratch.0, None);
    assert!(first.status.success());
    let (path1, rows1) = rows(&first).unwrap();
    let second = execute(producer, "run identical bash -c 'exit 7'", &scratch.0, None);
    assert_eq!(second.status.code(), Some(7));
    let (path2, rows2) = rows(&second).unwrap();
    assert_ne!(path1, path2);
    assert_eq!(rows1[0].status, 0);
    assert_eq!(rows2[0].status, 7);
    assert_eq!(
        rows(&first).unwrap().1,
        rows1,
        "second run overwrote first evidence"
    );

    let explicit = scratch.0.join("explicit.tsv");
    fs::write(&explicit, "identical\t0\t0\nold cached evidence\n").unwrap();
    let output = execute(
        producer,
        r#"
run identical bash -c 'printf "executed\n" >> "$1"' child "$TMPDIR/effects"
run identical bash -c 'printf "executed\n" >> "$1"; exit 7' child "$TMPDIR/effects"
"#,
        &scratch.0,
        Some(&explicit),
    );
    assert_eq!(output.status.code(), Some(7));
    let (actual_path, actual) = rows(&output).unwrap();
    assert_eq!(actual_path, explicit);
    assert_eq!(actual.len(), 2);
    assert_eq!((actual[0].status, actual[1].status), (0, 7));
    assert_eq!(
        fs::read_to_string(scratch.0.join("effects")).unwrap(),
        "executed\nexecuted\n"
    );
}

#[test]
fn actual_producer_append_and_exit_mutants_are_red_then_restored_green() {
    let source = runner();
    let producer = timing_producer(&source);
    failure_contract(producer).unwrap();
    // Mutate the extracted production code, not a reimplementation of run().
    // Nothing in the shared shell file is edited while the tests execute.
    let append = "    printf '%s\\t%d\\t%d\\n' \"$label\" \"$status\" \"$elapsed\" >> \"$TEST_TIMINGS_FILE\"\n";
    for anchor in [append, "        return \"$status\"\n"] {
        assert_eq!(
            producer.matches(anchor).count(),
            1,
            "stale producer mutation"
        );
        let replacement = if anchor == append {
            ""
        } else {
            "        return 0\n"
        };
        let mutant = producer.replacen(anchor, replacement, 1);
        assert!(
            failure_contract(&mutant).is_err(),
            "producer mutation survived: {anchor}"
        );
        failure_contract(producer).unwrap();
    }
    assert_eq!(runner(), source, "shared producer bytes changed");
}

// The three Python preflights (native runtime provenance, deferred presentation patch,
// Windows build contracts) were Blender-host suites and were deleted with it.
const PREFLIGHTS: [(&str, &str); 0] = [];
// Reviewed full dispatch and suite-array identity, including Windows dialog contracts
// and the command-core block plus the native Point host pilot (#203/#205/#207),
// the three TMPDIR-derived GUI-lock drivers run through `host_tmpdir`, and the #234
// native document adapter block (build, fault builds, contracts, compiled mutations)
// plus its Blender-host proof. Preflight additions are checked separately below.
// Intentional future dispatch changes must update this witness, not weaken omissions.
// The reviewed dispatch identity: every planned suite and gate-group line of run_tests.sh.
// A suite change re-pins both hashes; the re-pin history is in version control.
const REVIEWED_BASE_DISPATCH_SHA: &str =
    "a5b06b736416cecc90c90809c5a8b2517e694c6bbee0b35614f01bcb39ce7185";
const REVIEWED_DISPATCH_SHA: &str =
    "a5b06b736416cecc90c90809c5a8b2517e694c6bbee0b35614f01bcb39ce7185";
// Suites added on top of the reviewed base (none since the Blender host was deleted).
const REVIEWED_ADDITIONS: [&str; 0] = [];
// (current, HEAD9853d5b1) text: each current text must occur exactly once and is restored
// to its reviewed base before the base identity is checked.
const REVIEWED_REPLACEMENTS: [(&str, &str); 0] = [];
fn actual_dispatch(source: &str) -> String {
    let mut commands = Vec::new();
    let mut lines = source.lines();
    while let Some(line) = lines.next() {
        let mut command = line.trim().to_owned();
        // Group dependency lines are part of the reviewed dispatch identity:
        // a `--after`/`--uses` change must re-pin the hash like a suite change.
        if command.starts_with("gate_group ") {
            commands.push(command);
            continue;
        }
        if !command.starts_with("run \"") {
            continue;
        }
        while command.ends_with('\\') {
            command.pop();
            command.push_str(lines.next().expect("continued shell command").trim());
        }
        if !command.starts_with("run \"preflight:") {
            commands.push(command);
        }
    }
    for name in ["PURE_SUITES", "BLENDER_SUITES"] {
        // Deleted with the Blender host; a reintroduced array changes the identity.
        let Some((_, rest)) = source.split_once(&format!("{name}=(\n")) else {
            continue;
        };
        let block = rest.split_once("\n)").expect("array end").0;
        commands.push(format!(
            "{name}:{}",
            block.split_whitespace().collect::<Vec<_>>().join(" ")
        ));
    }
    commands.join("\n")
}
fn preflight_contract(source: &str) -> Result<(), String> {
    let expensive = "run \"source-tools Rust contracts\" scripts/source_tools.sh test";
    if source.matches(expensive).count() != 1 {
        return Err("missing exact expensive gate".into());
    }
    let expensive_at = source.find(expensive).unwrap();
    // The automation-core group stages the launch planner for the platform group and the
    // Windows snapshot; with the Blender pure-suite groups gone the stage is not a
    // dispatch line, so it is pinned here.
    let stage = "        cp \"$AUTOMATION_SERVER\" \"$ROOT/artifacts/automation/linux-x86_64/narwhal-automation\"\n";
    if source.matches(stage).count() != 1 {
        return Err("missing launch-planner stage".into());
    }
    let mut previous = 0;
    for (label, path) in PREFLIGHTS {
        let command = format!("run \"{label}\" \"$PYTHON\" -B {path}");
        if source.lines().filter(|line| *line == command).count() != 1 {
            return Err(format!("missing/changed exact preflight: {command}"));
        }
        let at = source.find(&command).unwrap();
        if at <= previous || at >= expensive_at {
            return Err(format!("late/reordered preflight: {label}"));
        }
        previous = at;
        if !root().join(path).is_file() {
            return Err(format!("invented preflight path: {path}"));
        }
    }
    let mut baseline = source.to_owned();
    for registration in REVIEWED_ADDITIONS {
        if baseline.matches(registration).count() != 1 {
            return Err(format!(
                "missing/duplicate reviewed registration: {registration}"
            ));
        }
        baseline = baseline.replacen(registration, "", 1);
    }
    for (current, base) in REVIEWED_REPLACEMENTS {
        if baseline.matches(current).count() != 1 {
            return Err(format!("missing/duplicate reviewed replacement: {current}"));
        }
        baseline = baseline.replacen(current, base, 1);
    }
    if automation_test_driver::hash(actual_dispatch(&baseline).as_bytes())
        != REVIEWED_BASE_DISPATCH_SHA
        || automation_test_driver::hash(actual_dispatch(source).as_bytes()) != REVIEWED_DISPATCH_SHA
    {
        return Err(format!(
            "actual dispatch/suite omission or unreviewed change (base {}, current {})",
            automation_test_driver::hash(actual_dispatch(&baseline).as_bytes()),
            automation_test_driver::hash(actual_dispatch(source).as_bytes())
        ));
    }
    Ok(())
}

#[test]
fn exact_preflights_precede_expensive_gate_without_omitting_actual_suites() {
    let source = runner();
    preflight_contract(&source).unwrap();
    for (label, path) in PREFLIGHTS {
        let command = format!("run \"{label}\" \"$PYTHON\" -B {path}\n");
        let omitted = source.replacen(&command, "", 1);
        assert!(
            preflight_contract(&omitted).is_err(),
            "preflight omission survived"
        );
        let late = format!("{omitted}\n{command}");
        assert!(
            preflight_contract(&late).is_err(),
            "late preflight survived"
        );
        assert!(
            preflight_contract(&source.replacen(
                &command,
                &command.replace(" -B ", " --wrong "),
                1
            ))
            .is_err()
        );
    }
    // Every later suite-array entry and full run command is omission-sensitive.
    for command in actual_dispatch(&source).lines() {
        if command.starts_with("run ") {
            let first_line = command.split('\\').next().unwrap();
            // The identity includes continued commands; omit their unique labels.
            let label_end = first_line[5..].find('"').unwrap() + 5;
            let label = &first_line[..=label_end];
            assert!(
                preflight_contract(&source.replacen(label, "omitted", 1)).is_err(),
                "dispatch omission survived: {label}"
            );
        } else if command.starts_with("gate_group ") {
            assert!(
                preflight_contract(&source.replacen(command, "omitted", 1)).is_err(),
                "gate dependency omission survived: {command}"
            );
        } else {
            let (_, paths) = command.split_once(':').unwrap();
            for path in paths.split_whitespace() {
                let entry = format!("    {path}\n");
                assert!(source.contains(&entry));
                assert!(
                    preflight_contract(&source.replacen(&entry, "", 1)).is_err(),
                    "suite omission survived: {path}"
                );
            }
        }
    }
    preflight_contract(&source).unwrap();
}

#[test]
fn launch_planner_staging_precedes_declared_consumers() {
    // PR #817/#834: the automation-core group builds and stages the Rust
    // launch planner at the fixed artifact location; the platform and pure
    // groups declare `--after automation-core` so the parallel gate cannot
    // start their planner-dependent suites before the stage exists, and a
    // cargo-capable run requires the planner instead of skipping on it.
    let source = runner();
    preflight_contract(&source).unwrap();
    let at = |needle: &str| {
        source
            .find(needle)
            .unwrap_or_else(|| panic!("run_tests.sh lacks {needle:?}"))
    };
    // Its only readers were the deleted Python automation host suites
    // (spike/test_automation_host.py, test_automation_windows_transport.py).
    assert!(
        !source.contains("NARWHAL_REQUIRE_MCP_LAUNCH_PLANNER"),
        "retired planner-requirement export returned"
    );
    let core_group = at("gate_group automation-core --after ui-core,observer");
    let build = at("run \"Rust automation-core build\"");
    let stage = at(
        "cp \"$AUTOMATION_SERVER\" \"$ROOT/artifacts/automation/linux-x86_64/narwhal-automation\"",
    );
    let next_group = at("gate_group automation-driver-build");
    let platform = at("gate_group platform --after packaging,automation-core");
    // The Blender-host pure-suite groups (`pure-N`, the other planner consumer) were
    // deleted with the host; platform is the only declared consumer left.
    assert!(
        !source.contains("gate_group \"pure-"),
        "retired pure-suite group returned"
    );
    assert!(
        core_group < build && build < stage && stage < next_group,
        "staging must run inside the automation-core group after its build"
    );
    assert!(
        stage < platform,
        "planner consumers must be declared after the staging group"
    );
    for (old, new) in [
        (
            "gate_group platform --after packaging,automation-core",
            "gate_group platform --after packaging",
        ),
        (
            "        cp \"$AUTOMATION_SERVER\" \"$ROOT/artifacts/automation/linux-x86_64/narwhal-automation\"\n",
            "",
        ),
    ] {
        assert_eq!(source.matches(old).count(), 1, "mutation anchor: {old}");
        assert!(
            preflight_contract(&source.replacen(old, new, 1)).is_err(),
            "planner staging/dependency mutation survived: {old}"
        );
    }
}

// Per-run scratch ownership. Unowned per-run `/var/tmp` targets once filled the disk
// (thousands of automation-driver targets and suite tempdirs), and a suite's Wine
// prefix registered desktop file associations in the user's profile.
const SCRATCH_START: &str = "# One per-run scratch root";
const SCRATCH_END: &str = "winemenubuilder.exe=d\"\n";
// The three Blender GUI-lock drivers that ran through `host_tmpdir` (uishot.sh,
// spike/v4_live_gui.sh, spike/startup_layout_gui.sh) were deleted with the Blender host;
// none may return. `host_tmpdir` itself stays covered by `scratch_run` below.
const RETIRED_HOST_TMPDIR_DRIVERS: [&str; 3] = [
    "uishot.sh",
    "spike/v4_live_gui.sh",
    "spike/startup_layout_gui.sh",
];
// Fixed paths that are deliberate cross-run caches or records, never per-run scratch.
const VAR_TMP_ALLOWED: [&str; 6] = [
    "TEST_TIMINGS_FILE=\"${NARWHAL_TEST_TIMINGS_FILE:-${TMPDIR:-/var/tmp}/",
    // The deliberately reused AI review build cache; disk-backed so the 1 GiB build scope
    // is not charged for tmpfs pages (MEASURED: the /tmp build was OOM-killed).
    "AI_REVIEW_TARGET=\"/var/tmp/narwhal3d-ai-sustained-v4\"",
    "RUN_SCRATCH_BASE=",
    "OBSERVER_WORK=\"${NARWHAL_OBSERVER_WORK:-/var/tmp/nw-document-observer}\"",
    "UI_CORE_TARGET=\"${NARWHAL_UI_CORE_GATE_TARGET:-/var/tmp/nwug/target}\"",
    "env TMPDIR=\"${TMPDIR:-/var/tmp}\"",
];

fn scratch_producer(source: &str) -> Result<&str, String> {
    let start = source
        .find(SCRATCH_START)
        .ok_or("missing run scratch root")?;
    let end = source[start..]
        .find(SCRATCH_END)
        .ok_or("missing Wine menu-builder override")?
        + start
        + SCRATCH_END.len();
    Ok(&source[start..end])
}

fn scratch_layout(source: &str) -> Result<&str, String> {
    let producer = scratch_producer(source)?;
    let at = source.find(producer).unwrap();
    let timings = source
        .find("TEST_TIMINGS_FILE=")
        .ok_or("missing timing record")?;
    let first_run = source.find("\nrun \"").ok_or("missing suites")?;
    if !(timings < at && at < first_run) {
        return Err("scratch root must follow the timing record and precede every suite".into());
    }
    let traps = source
        .lines()
        .filter(|l| l.trim_start().starts_with("trap ") && l.contains("EXIT"))
        .collect::<Vec<_>>();
    if traps != ["trap finish_run EXIT"] {
        return Err(format!(
            "scratch root needs exactly one removing EXIT trap: {traps:?}"
        ));
    }
    let mktemps = source
        .lines()
        .filter(|l| l.contains("mktemp"))
        .collect::<Vec<_>>();
    if mktemps != ["RUN_SCRATCH=\"$(mktemp -d \"$RUN_SCRATCH_BASE/narwhal-run-XXXXXX\")\""] {
        return Err(format!(
            "only the scratch root may be made with mktemp: {mktemps:?}"
        ));
    }
    for line in source.lines().filter(|l| l.contains("/var/tmp")) {
        if !VAR_TMP_ALLOWED.iter().any(|allowed| line.contains(allowed)) {
            return Err(format!(
                "unowned per-run scratch outside the run root: {line}"
            ));
        }
    }
    for owned in [
        "    AUTOMATION_DRIVER_TARGET=\"$RUN_SCRATCH/",
        "\nPRECLOSE_TEST_DIR=\"$RUN_SCRATCH/",
    ] {
        if source.matches(owned).count() != 1 {
            return Err(format!(
                "per-run target not under the scratch root: {owned}"
            ));
        }
    }
    for driver in RETIRED_HOST_TMPDIR_DRIVERS {
        if source.contains(driver) {
            return Err(format!("retired Blender GUI driver returned: {driver}"));
        }
    }
    Ok(producer)
}

fn scratch_run(producer: &str, root: &Path, tmpdir: Option<&Path>, last: &str) -> Output {
    let commands = r#"
printf 'SCRATCH=%s\nTMP=%s\nWINE=%s\n' "$RUN_SCRATCH" "$TMPDIR" "$WINEDLLOVERRIDES"
touch "$TMPDIR/suite-tempfile"
host_tmpdir bash -c 'printf "HOST=%s\nLOCK=%s\n" "${TMPDIR-unset}" "${NARWHAL_LOCK_DIR-unset}"; mkdir "$TMPDIR/blender_gui"'
"#;
    // The default receipt lives beside the run root, in the caller's directory.
    let receipt = r#"TEST_TIMINGS_FILE="${TMPDIR:-/var/tmp}/narwhal-test-timings-$$.tsv"
: > "$TEST_TIMINGS_FILE"
printf 'RECEIPT=%s\n' "$TEST_TIMINGS_FILE"
"#;
    let script = format!("set -euo pipefail\nROOT=\"$1\"\n{receipt}{producer}{commands}{last}\n");
    let mut command = Command::new("timeout");
    command
        .args(["--kill-after=2s", "10s", "bash", "-c", &script, "fixture"])
        .arg(root)
        .env_remove("WINEDLLOVERRIDES")
        .env_remove("NARWHAL_TEST_TIMINGS_FILE")
        .env_remove("NARWHAL_LOCK_DIR");
    match tmpdir {
        Some(path) => command.env("TMPDIR", path),
        None => command.env_remove("TMPDIR"),
    };
    command.output().unwrap()
}

fn field(output: &Output, key: &str) -> Result<String, String> {
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout
        .lines()
        .find_map(|l| l.strip_prefix(&format!("{key}=")).map(str::to_owned))
        .ok_or_else(|| format!("missing {key}: {stdout}"))
}

fn scratch_contract(source: &str) -> Result<(), String> {
    let producer = scratch_layout(source)?;
    let scratch = Scratch::new();
    let root = scratch.0.join("checkout");
    let host = scratch.0.join("host tmp");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&host).unwrap();
    let inside = root.join("tmp");
    fs::create_dir_all(&inside).unwrap();
    let cases: [(Option<&Path>, &str, Option<i32>, &str); 5] = [
        (Some(&host), "true", Some(0), &host.display().to_string()),
        (Some(&host), "exit 7", Some(7), &host.display().to_string()),
        (Some(&host), "false", Some(1), &host.display().to_string()),
        (
            Some(&host),
            "kill -TERM $$; sleep 5",
            Some(143),
            &host.display().to_string(),
        ),
        // TMPDIR inside the checkout falls back; unset TMPDIR stays unset for GUI drivers.
        (
            Some(&inside),
            "true",
            Some(0),
            &inside.display().to_string(),
        ),
    ];
    for (tmpdir, last, code, expected_host) in cases {
        let output = scratch_run(producer, &root, tmpdir, last);
        if output.status.code() != code {
            return Err(format!("{last}: exit {:?}", output.status));
        }
        let run = PathBuf::from(field(&output, "SCRATCH")?);
        let base = if tmpdir == Some(&inside) {
            Path::new("/var/tmp")
        } else {
            &host
        };
        if run.parent() != Some(base)
            || !run
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("narwhal-run-")
        {
            return Err(format!(
                "{last}: scratch root {run:?} not directly under {base:?}"
            ));
        }
        if field(&output, "TMP")? != run.join("tmp").display().to_string() {
            return Err(format!(
                "{last}: suites do not inherit a TMPDIR inside the run root"
            ));
        }
        if field(&output, "HOST")? != run.join("tmp").display().to_string() {
            return Err(format!(
                "{last}: GUI drivers write scratch outside the run root"
            ));
        }
        if field(&output, "LOCK")? != expected_host {
            return Err(format!("{last}: GUI drivers lost the caller's GUI lock"));
        }
        if field(&output, "WINE")? != "winemenubuilder.exe=d" {
            return Err(format!("{last}: Wine menu builder not disabled"));
        }
        if run.exists() {
            let _ = fs::remove_dir_all(&run);
            return Err(format!("{last}: run scratch survived the run"));
        }
        // Nothing is left behind in the caller's directory, except a failed run's receipt.
        let receipt = PathBuf::from(field(&output, "RECEIPT")?);
        let left: Vec<_> = fs::read_dir(base)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| tmpdir != Some(&inside) || *p == receipt)
            .collect();
        let _ = fs::remove_file(&receipt);
        let kept = if code == Some(0) {
            vec![]
        } else {
            vec![receipt]
        };
        if left != kept {
            return Err(format!("{last}: left behind {left:?}, expected {kept:?}"));
        }
    }
    let unset = scratch_run(producer, &root, None, "true");
    if !unset.status.success() || field(&unset, "LOCK")? != "/tmp" {
        return Err("unset TMPDIR must keep the GUI drivers' /tmp lock".into());
    }
    if Path::new(&field(&unset, "RECEIPT")?).exists() {
        return Err("default receipt survived a passing run".into());
    }
    if !field(&unset, "SCRATCH")?.starts_with("/var/tmp/narwhal-run-") {
        return Err("unset TMPDIR scratch must default to /var/tmp".into());
    }
    if Path::new(&field(&unset, "SCRATCH")?).exists() {
        return Err("default scratch survived the run".into());
    }
    let mut preserve = Command::new("bash");
    preserve
        .args([
            "-c",
            &format!("ROOT=\"$1\"\n{producer}printf 'WINE=%s\\n' \"$WINEDLLOVERRIDES\""),
            "x",
        ])
        .arg(&root)
        .env("TMPDIR", &host)
        .env("WINEDLLOVERRIDES", "mshtml=d");
    let preserved = preserve.output().unwrap();
    if field(&preserved, "WINE")? != "mshtml=d;winemenubuilder.exe=d" {
        return Err("caller Wine overrides must be kept and menu builder disabled last".into());
    }
    Ok(())
}

#[test]
fn run_scratch_root_owns_and_removes_every_per_run_target() {
    let source = runner();
    scratch_contract(&source).unwrap();
    let mutations = [
        ("trap finish_run EXIT\n", ""),
        ("    rm -rf -- \"$RUN_SCRATCH\"\n", ""),
        (
            "    ((status != 0)) || [[ -z \"$DEFAULT_TIMINGS_FILE\" ]] || rm -f -- \"$DEFAULT_TIMINGS_FILE\"\n",
            "",
        ),
        ("    local status=$?\n", "    local status=1\n"),
        ("trap 'exit 143' TERM\n", ""),
        ("export TMPDIR=\"$RUN_SCRATCH/tmp\"", ":"),
        (
            "    \"$(realpath -- \"$ROOT\")\"/*) RUN_SCRATCH_BASE=/var/tmp ;;\n",
            "",
        ),
        (
            "    NARWHAL_LOCK_DIR=\"${NARWHAL_LOCK_DIR:-${HOST_TMPDIR:-/tmp}}\" \"$@\"",
            "    TMPDIR=\"$HOST_TMPDIR\" \"$@\"",
        ),
        (
            "    NARWHAL_LOCK_DIR=\"${NARWHAL_LOCK_DIR:-${HOST_TMPDIR:-/tmp}}\" \"$@\"",
            "    \"$@\"",
        ),
        (
            "AUTOMATION_DRIVER_TARGET=\"$RUN_SCRATCH/automation-driver\"",
            "AUTOMATION_DRIVER_TARGET=\"$(mktemp -d \"/var/tmp/narwhal-automation-driver-XXXXXX\")\"",
        ),
        (
            "PRECLOSE_TEST_DIR=\"$RUN_SCRATCH/preclose\"",
            "PRECLOSE_TEST_DIR=\"${TMPDIR:-/var/tmp}/narwhal-preclose-$$\"",
        ),
        (
            "trap finish_run EXIT\n",
            "trap finish_run EXIT\nrun \"v4 real UI interactions\" host_tmpdir bash spike/v4_live_gui.sh\n",
        ),
        ("winemenubuilder.exe=d\"\n", "\"\n"),
    ];
    for (old, new) in mutations {
        assert_eq!(source.matches(old).count(), 1, "mutation anchor: {old}");
        assert!(
            scratch_contract(&source.replacen(old, new, 1)).is_err(),
            "scratch mutation survived: {old}"
        );
    }
    let moved = source.replacen(
        "PRECLOSE_TEST_DIR=\"$RUN_SCRATCH/preclose\"",
        "PRECLOSE_TEST_DIR=\"$RUN_SCRATCH/preclose\"\nX=\"$(mktemp -d /var/tmp/x-XXXXXX)\"",
        1,
    );
    assert!(
        scratch_contract(&moved).is_err(),
        "extra /var/tmp mktemp survived"
    );
    scratch_contract(&source).unwrap();
    assert_eq!(runner(), source, "shared runner bytes changed");
}

#[test]
fn every_suite_runs_isolated_from_the_owners_data_and_session_log() {
    // Report #158: a launched test app rotated the holder's real session log. Every suite must
    // see a private data directory and session-log directory, set before
    // the first suite runs.
    let source = runner();
    let first_run = source.find("\nrun \"").expect("run_tests.sh runs suites");
    for export in [
        "export NARWHAL3D_DATA_DIR=\"$RUN_SCRATCH/owner-isolation/data\"\n",
        "export NARWHAL3D_LOG_DIR=\"$RUN_SCRATCH/owner-isolation/logs\"\n",
        "export NARWHAL_RUN_TESTS_ISOLATED=1\n",
    ] {
        let at = source
            .find(export)
            .unwrap_or_else(|| panic!("run_tests.sh lacks {export:?}"));
        assert!(at < first_run, "{export:?} must precede the first suite");
    }
    for unset in [
        "unset NARWHAL3D_DATA_DIR",
        "unset NARWHAL3D_LOG_DIR",
        "-u NARWHAL3D_DATA_DIR",
        "-u NARWHAL3D_LOG_DIR",
    ] {
        assert!(
            !source.contains(unset),
            "run_tests.sh must not drop the isolation ({unset})"
        );
    }
}

// Host-wide lock files. Every holder resolves them in `$NARWHAL_LOCK_DIR` (unset: the
// historical default), so a worker in another checkout can keep its suites off the
// full gate's locks. A hard-coded directory silently rejoins the shared host lock.
const HOST_LOCKS: [&str; 2] = ["narwhal3d-heavy-build.lock", "narwhal3d_gui.lock"];

fn hard_coded_lock_sites(text: &str) -> Vec<String> {
    let fixed = [
        "/tmp/",
        concat!("TMPDIR:-", "/tmp}/"),
        concat!("temp_dir()", ".join(\""),
    ];
    let mut sites = Vec::new();
    for (number, line) in text.lines().enumerate() {
        for name in HOST_LOCKS {
            for (at, _) in line.match_indices(name) {
                if fixed.iter().any(|f| line[..at].ends_with(f)) {
                    sites.push(format!("{}: {}", number + 1, line.trim()));
                }
            }
        }
    }
    sites
}

#[test]
fn host_lock_paths_honour_narwhal_lock_dir() {
    // The detector itself: each hard-coded form is caught, each overridable form passes.
    for bad in [
        concat!("open('/tmp", "/narwhal3d-heavy-build.lock')"),
        concat!("open('/var/tmp", "/narwhal3d_gui.lock')"),
        concat!("LOCK=\"${TMPDIR:-", "/tmp}/narwhal3d_gui.lock\""),
        concat!("env::temp_dir()", ".join(\"narwhal3d_gui.lock\")"),
    ] {
        assert_eq!(hard_coded_lock_sites(bad).len(), 1, "{bad}");
    }
    for good in [
        concat!(
            "flock \"${NARWHAL_LOCK_DIR:-",
            "/tmp}/narwhal3d-heavy-build.lock\""
        ),
        concat!(
            "\"${NARWHAL_LOCK_DIR:-${TMPDIR:-",
            "/tmp}}/narwhal3d_gui.lock\""
        ),
        "memory_bound.lock_path('narwhal3d_gui.lock', '/var/tmp')",
        "lock_dir()?.join(\"narwhal3d_gui.lock\")",
    ] {
        assert!(hard_coded_lock_sites(good).is_empty(), "{good}");
    }
    let listed = Command::new("git")
        .args(["ls-files", "-z"])
        .current_dir(root())
        .output()
        .unwrap();
    assert!(listed.status.success(), "git ls-files failed");
    let mut found = Vec::new();
    let mut scanned = 0;
    for path in listed.stdout.split(|b| *b == 0).filter(|p| !p.is_empty()) {
        let path = String::from_utf8_lossy(path).into_owned();
        let Ok(bytes) = fs::read(root().join(&path)) else {
            continue; // deleted in the working tree, or a directory entry
        };
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        scanned += 1;
        for site in hard_coded_lock_sites(&text) {
            found.push(format!("{path}:{site}"));
        }
    }
    assert!(scanned > 1000, "scanned only {scanned} tracked text files");
    assert!(
        found.is_empty(),
        "hard-coded host lock path; resolve it in $NARWHAL_LOCK_DIR:\n{}",
        found.join("\n")
    );
}

/// The Blender app is gone: no planned suite launches the Blender binary, applies a Blender
/// source patch or belongs to a Blender-app gate group, and the runner has no opt-in that
/// would bring one back (`NW_NO_BLENDER`, `NARWHAL3D_HOST=blender`).
fn no_blender_contract(source: &str) -> Result<(), String> {
    for forbidden in [
        "BLENDER=\"$RUNTIME_ROOT/blender\"",
        "NW_NO_BLENDER",
        "NARWHAL3D_HOST=\"${NARWHAL3D_HOST:-blender}\"",
    ] {
        if source.contains(forbidden) {
            return Err(format!("Blender opt-in left in the runner: {forbidden}"));
        }
    }
    for command in actual_dispatch(source).lines() {
        if let Some(group) = command.strip_prefix("gate_group ") {
            let name = group.split_whitespace().next().unwrap_or("");
            if name.starts_with("blender-")
                || ["gui-display", "gui-sweep", "history", "surfacing-sweep"].contains(&name)
            {
                return Err(format!("Blender-app gate group planned: {command}"));
            }
            continue;
        }
        for needle in [
            "\"$BLENDER\"",
            "$BLENDER ",
            "blender_patches/",
            "--blender ",
            "uishot.sh",
        ] {
            if command.contains(needle) {
                return Err(format!("a suite launches Blender: {command}"));
            }
        }
    }
    Ok(())
}

#[test]
fn no_suite_launches_blender() {
    let source = runner();
    no_blender_contract(&source).unwrap();
    // Re-admitting any Blender route must go red.
    let anchor = "run \"Rust automation-core build\"";
    assert_eq!(source.matches(anchor).count(), 1, "stale mutation anchor");
    for injected in [
        "run \"Exact polygon component movement\" \"$BLENDER\" -b --factory-startup\n",
        "run \"Rust preclose patcher compilation\" rustc --test blender_patches/apply_preclose.rs\n",
        "run \"hook mutations\" native/document_mirror/mutate_hooks.sh --blender \"$B\"\n",
        "gate_group blender-1 --after ui-core\n",
        "gate_group gui-display --after gui-heavy\n",
        "run \"native-close\" env BLENDER_USER_CONFIG=x \"$BLENDER\"\n",
        "NW_NO_BLENDER=\"${NW_NO_BLENDER:-0}\"\n",
    ] {
        let mutant = source.replacen(anchor, &format!("{injected}{anchor}"), 1);
        assert!(
            no_blender_contract(&mutant).is_err(),
            "mutation survived: {injected}"
        );
    }
}
