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
// and the command-core block plus the native Point host pilot (#203/#205/#207).
// Preflight additions are checked separately below.
// Intentional future dispatch changes must update this witness, not weaken omissions.
const ORIGINAL_DISPATCH_SHA: &str =
    "86ad03b2b676a9bade81f81b44d60aa8cb48a41bd5c22734220db327c9f5e6a8";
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
    if automation_test_driver::hash(actual_dispatch(source).as_bytes()) != ORIGINAL_DISPATCH_SHA {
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
