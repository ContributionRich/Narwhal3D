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

const PREFLIGHTS: [(&str, &str); 4] = [
    (
        "preflight: exact native provenance",
        "spike/test_native_runtime_provenance.py",
    ),
    (
        "preflight: native presentation provenance",
        "spike/test_deferred_present_patch.py",
    ),
    (
        "preflight: Windows build contracts",
        "spike/test_windows_build.py",
    ),
    (
        "preflight: Linux release contracts",
        "spike/test_linux_release.py",
    ),
];
// Reviewed full dispatch and suite-array identity, including Windows dialog contracts
// and the command-core block plus the native Point host pilot (#203/#205/#207),
// the three TMPDIR-derived GUI-lock drivers run through `host_tmpdir`, and the #234
// native document adapter block (build, fault builds, contracts, compiled mutations)
// plus its Blender-host proof. Preflight additions are checked separately below.
// Intentional future dispatch changes must update this witness, not weaken omissions.
const ORIGINAL_DISPATCH_SHA: &str =
    "662a8966b7d6b4f54e8fbc09388b465aa0cc1268f7b87807d744e346fd989e0f";
// Independently compared against public base 352b06c9: removing exactly these
// five registrations preserves every baseline dispatch byte and suite order.
const REVIEWED_DISPATCH_SHA: &str =
    "7e82e074544a7f4e27f79088eeb2f9845e4869717013912c83b31018641161bb";
const REVIEWED_ADDITIONS: [&str; 5] = [
    concat!(
        "run \"native converter supervisor tests\" cargo +1.95.0 test --release --locked ",
        "\\\n    --manifest-path native/converter_supervisor/Cargo.toml\n"
    ),
    "    spike/test_bounding_box_command.py\n",
    "    spike/test_native_picture_frame.py\n",
    "    spike/test_linetype_lifetime.py\n",
    "    spike/test_import_3dm_resources.py\n",
];
fn actual_dispatch(source: &str) -> String {
    let mut commands = Vec::new();
    let mut lines = source.lines();
    while let Some(line) = lines.next() {
        let mut command = line.trim().to_owned();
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
        let block = source
            .split_once(&format!("{name}=(\n"))
            .expect("suite array")
            .1
            .split_once("\n)")
            .expect("array end")
            .0;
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
    if automation_test_driver::hash(actual_dispatch(&baseline).as_bytes()) != ORIGINAL_DISPATCH_SHA
        || automation_test_driver::hash(actual_dispatch(source).as_bytes()) != REVIEWED_DISPATCH_SHA
    {
        return Err("actual dispatch/suite omission or unreviewed change".into());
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

// Per-run scratch ownership. Unowned per-run `/var/tmp` targets once filled the disk
// (thousands of automation-driver targets and suite tempdirs), and a suite's Wine
// prefix registered desktop file associations in the user's profile.
const SCRATCH_START: &str = "# One per-run scratch root";
const SCRATCH_END: &str = "winemenubuilder.exe=d\"\n";
const HOST_TMPDIR_RUNS: [&str; 3] = [
    r#"run "UI screenshot suite" host_tmpdir ./uishot.sh"#,
    r#"run "v4 real UI interactions" host_tmpdir bash spike/v4_live_gui.sh"#,
    r#"run "startup layout via the welcome's X11 route" host_tmpdir spike/startup_layout_gui.sh"#,
];
// Fixed paths that are deliberate cross-run caches or records, never per-run scratch.
const VAR_TMP_ALLOWED: [&str; 5] = [
    "TEST_TIMINGS_FILE=\"${NARWHAL_TEST_TIMINGS_FILE:-${TMPDIR:-/var/tmp}/",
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
    if traps != ["trap 'rm -rf -- \"$RUN_SCRATCH\"' EXIT"] {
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
    for line in HOST_TMPDIR_RUNS {
        if source.lines().filter(|l| l.trim() == line).count() != 1 {
            return Err(format!("GUI lock driver lost the caller's TMPDIR: {line}"));
        }
    }
    Ok(producer)
}

fn scratch_run(producer: &str, root: &Path, tmpdir: Option<&Path>, last: &str) -> Output {
    let commands = r#"
printf 'SCRATCH=%s\nTMP=%s\nWINE=%s\n' "$RUN_SCRATCH" "$TMPDIR" "$WINEDLLOVERRIDES"
touch "$TMPDIR/suite-tempfile"
host_tmpdir bash -c 'printf "HOST=%s\n" "${TMPDIR-unset}"'
"#;
    let script = format!("set -euo pipefail\nROOT=\"$1\"\n{producer}{commands}{last}\n");
    let mut command = Command::new("timeout");
    command
        .args(["--kill-after=2s", "10s", "bash", "-c", &script, "fixture"])
        .arg(root)
        .env_remove("WINEDLLOVERRIDES");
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
        if field(&output, "HOST")? != expected_host {
            return Err(format!("{last}: GUI drivers lost the caller's TMPDIR"));
        }
        if field(&output, "WINE")? != "winemenubuilder.exe=d" {
            return Err(format!("{last}: Wine menu builder not disabled"));
        }
        if run.exists() {
            let _ = fs::remove_dir_all(&run);
            return Err(format!("{last}: run scratch survived the run"));
        }
    }
    let unset = scratch_run(producer, &root, None, "true");
    if !unset.status.success() || field(&unset, "HOST")? != "unset" {
        return Err("unset TMPDIR must stay unset for GUI drivers".into());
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
        ("trap 'rm -rf -- \"$RUN_SCRATCH\"' EXIT\n", ""),
        ("trap 'rm -rf -- \"$RUN_SCRATCH\"' EXIT", "trap 'true' EXIT"),
        ("trap 'exit 143' TERM\n", ""),
        ("export TMPDIR=\"$RUN_SCRATCH/tmp\"", ":"),
        (
            "    \"$(realpath -- \"$ROOT\")\"/*) RUN_SCRATCH_BASE=/var/tmp ;;\n",
            "",
        ),
        ("        TMPDIR=\"$HOST_TMPDIR\" \"$@\"", "        \"$@\""),
        ("        env -u TMPDIR \"$@\"", "        \"$@\""),
        (
            "AUTOMATION_DRIVER_TARGET=\"$RUN_SCRATCH/automation-driver\"",
            "AUTOMATION_DRIVER_TARGET=\"$(mktemp -d \"/var/tmp/narwhal-automation-driver-XXXXXX\")\"",
        ),
        (
            "PRECLOSE_TEST_DIR=\"$RUN_SCRATCH/preclose\"",
            "PRECLOSE_TEST_DIR=\"${TMPDIR:-/var/tmp}/narwhal-preclose-$$\"",
        ),
        (
            HOST_TMPDIR_RUNS[1],
            r#"run "v4 real UI interactions" bash spike/v4_live_gui.sh"#,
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
