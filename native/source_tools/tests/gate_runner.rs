//! The actual parallel runner driving the actual `run_tests.sh` producer code
//! (mode capture, `gate_group`, `gate_live` and `run`) over small fixture groups.
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn between<'a>(source: &'a str, start: &str, end: &str) -> &'a str {
    let a = source.find(start).expect("producer start");
    let b = source[a..].find(end).expect("producer end") + a + end.len();
    &source[a..b]
}

/// The production mode capture and timing/run producer, verbatim.
fn producer() -> String {
    let source = fs::read_to_string(root().join("run_tests.sh")).unwrap();
    let modes = between(&source, "GATE_MODE=\"${NARWHAL_GATE_MODE-}\"", "esac\n");
    let start = source.find("TEST_TIMINGS_FILE=").expect("timing producer");
    let function = source[start..].find("\nrun() {\n").expect("run function") + start;
    let end = source[function + 1..].find("\n}\n").expect("run end") + function + 4;
    let scratch = between(
        &source,
        "# One per-run scratch root",
        "winemenubuilder.exe=d\"\n",
    );
    format!("{modes}{}{scratch}", &source[start..end])
}

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let p = std::env::temp_dir().join(format!(
            "narwhal-gate-runner-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&p).unwrap();
        Self(p)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Run `suites` (shell lines using `run`/`gate_group`) through the real runner.
fn gate(suites: &str, lanes: usize) -> (Output, String, PathBuf, Scratch) {
    let s = Scratch::new();
    let script = s.0.join("run_tests.sh");
    let scratch = s.0.join("scratch");
    fs::create_dir_all(&scratch).unwrap();
    let effects = s.0.join("effects");
    fs::write(
        &script,
        format!(
            "set -euo pipefail\nexport E={}\nROOT={}\n{}\n{suites}\n",
            effects.display(),
            s.0.display(),
            producer()
        ),
    )
    .unwrap();
    let timings = s.0.join("timings.tsv");
    fs::write(&timings, "suite\tstatus\telapsed_seconds\n").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_narwhal-source-tools"))
        .args(["gate-run", "--script"])
        .arg(&script)
        .arg("--scratch")
        .arg(&scratch)
        .arg("--timings")
        .arg(&timings)
        .args(["--lanes", &lanes.to_string()])
        .env_remove("NARWHAL_TEST_TIMINGS_FILE")
        .output()
        .unwrap();
    let ledger = fs::read_to_string(&timings).unwrap();
    (output, ledger, effects, s)
}

fn labels(ledger: &str) -> Vec<(String, String)> {
    ledger
        .lines()
        .skip(1)
        .map(|l| {
            let f: Vec<_> = l.split('\t').collect();
            (f[0].to_owned(), f[1].to_owned())
        })
        .collect()
}

fn ordered(stdout: &str, needles: &[&str]) -> bool {
    let mut at = 0;
    for n in needles {
        match stdout[at..].find(n) {
            Some(i) => at += i + n.len(),
            None => return false,
        }
    }
    true
}

fn read(p: &Path) -> String {
    fs::read_to_string(p).unwrap_or_default()
}

#[test]
fn independent_groups_overlap_and_report_in_file_order() {
    let (out, ledger, effects, _s) = gate(
        r#"
gate_group slow
run "slow 1" bash -c 'sleep 2; echo slow >> "$E"'
gate_group fast
run "fast 1" bash -c 'echo fast >> "$E"'
run "fast 2" true
gate_group last --after fast
run "last 1" bash -c 'echo last >> "$E"'
"#,
        3,
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    // Effects prove concurrency: fast and last finish while slow sleeps ...
    assert_eq!(read(&effects), "fast\nlast\nslow\n");
    // ... yet the transcript and ledger keep the file's order.
    assert!(
        ordered(
            &stdout,
            &[
                "PASS: slow 1",
                "PASS: fast 1",
                "PASS: fast 2",
                "PASS: last 1"
            ]
        ),
        "{stdout}"
    );
    assert_eq!(
        labels(&ledger),
        [
            ("slow 1", "0"),
            ("fast 1", "0"),
            ("fast 2", "0"),
            ("last 1", "0")
        ]
        .map(|(a, b)| (a.to_owned(), b.to_owned()))
    );
    assert_eq!(stdout.matches("TIME: ").count(), 4);
}

#[test]
fn shared_resources_never_overlap() {
    let (out, _, effects, _s) = gate(
        r#"
gate_group one --uses heavy
run "one" bash -c 'echo start >> "$E"; sleep 1; echo end >> "$E"'
gate_group two --uses heavy,gui
run "two" bash -c 'echo start >> "$E"; sleep 1; echo end >> "$E"'
"#,
        4,
    );
    assert!(out.status.success());
    assert_eq!(read(&effects), "start\nend\nstart\nend\n");
}

#[test]
fn shared_holders_overlap_and_exclude_exclusive_ones() {
    let (out, _, effects, _s) = gate(
        r#"
gate_group s1 --uses heavy:shared
run "s1" bash -c 'echo s1 >> "$E"; sleep 2; echo s1-end >> "$E"'
gate_group s2 --uses heavy:shared
run "s2" bash -c 'sleep 0.5; echo s2 >> "$E"; echo s2-end >> "$E"'
gate_group x --uses heavy
run "x" bash -c 'echo x >> "$E"'
"#,
        4,
    );
    assert!(out.status.success());
    assert_eq!(read(&effects), "s1\ns2\ns2-end\ns1-end\nx\n");
}

#[test]
fn first_failure_starts_nothing_new_and_reports_running_groups() {
    let (out, ledger, effects, _s) = gate(
        r#"
gate_group broken
run "broken 1" true
run "broken 2" bash -c 'exit 7'
run "broken 3" bash -c 'echo never >> "$E"'
gate_group running
run "running 1" bash -c 'sleep 1; echo running >> "$E"'
gate_group later --after broken
run "later 1" bash -c 'echo later >> "$E"'
gate_group queued --after running
run "queued 1" bash -c 'echo queued >> "$E"'
"#,
        2,
    );
    assert_eq!(out.status.code(), Some(7));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        ordered(
            &stdout,
            &[
                "PASS: broken 1",
                "FAIL: broken 2 (exit 7)",
                "PASS: running 1"
            ]
        ),
        "{stdout}"
    );
    assert_eq!(read(&effects), "running\n");
    assert_eq!(
        labels(&ledger),
        [("broken 1", "0"), ("broken 2", "7"), ("running 1", "0")]
            .map(|(a, b)| (a.to_owned(), b.to_owned()))
    );
    assert!(!stdout.contains("All public tests passed"));
    assert!(!stdout.to_lowercase().contains("skip"));
}

#[test]
fn a_replay_that_diverges_from_its_plan_fails() {
    let (out, ledger, _, _s) = gate(
        r#"
gate_group only
run "planned and run" true
if [[ "$GATE_MODE" == plan ]]; then run "planned only" true; fi
"#,
        2,
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("exited 0 but executed 1 of 2"));
    assert_eq!(labels(&ledger).len(), 1);
}

#[test]
fn inter_suite_code_runs_only_where_its_group_executes() {
    let (out, _, effects, _s) = gate(
        r#"
gate_group a
run "a" true
gate_note 'note from a\n'
if gate_live; then echo "live a" >> "$E"; fi
gate_group b
run "b" true
"#,
        2,
    );
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(stdout.matches("note from a").count(), 1);
    assert_eq!(read(&effects), "live a\n");
}

#[test]
fn the_earliest_failing_group_in_file_order_sets_the_exit_status() {
    let (out, ledger, _, _s) = gate(
        r#"
gate_group first
run "first" bash -c 'exit 3'
gate_group second
run "second" bash -c 'sleep 1; exit 5'
"#,
        2,
    );
    assert_eq!(out.status.code(), Some(3));
    assert_eq!(
        labels(&ledger),
        [("first", "3"), ("second", "5")].map(|(a, b)| (a.to_owned(), b.to_owned()))
    );
}

#[test]
fn a_group_process_stops_replaying_after_its_own_group() {
    let (out, _, effects, _s) = gate(
        r#"
gate_group a
run "a" true
gate_group b
echo replayed >> "$E"
run "b" true
"#,
        1,
    );
    assert!(out.status.success());
    // The planner and group b pass the line; group a's process has already left.
    assert_eq!(read(&effects), "replayed\nreplayed\n");
}

/// (governing group line, suite line) for every `run "` line, in file order.
fn governed(source: &str) -> Vec<(Option<String>, String)> {
    let mut group = None;
    let mut out = Vec::new();
    for line in source.lines() {
        let t = line.trim_start();
        if t.starts_with("gate_group ") {
            group = Some(t.to_owned());
        } else if t.starts_with("run \"") {
            out.push((group.clone(), t.to_owned()));
        }
    }
    out
}

fn group_contract(source: &str) -> Result<(), String> {
    let declared: Vec<&str> = source
        .lines()
        .filter_map(|l| l.trim_start().strip_prefix("gate_group "))
        .map(|rest| rest.split_whitespace().next().unwrap_or(""))
        .collect();
    let literal: Vec<&str> = declared
        .iter()
        .copied()
        .filter(|n| !n.contains('$'))
        .collect();
    for (i, n) in literal.iter().enumerate() {
        if literal[..i].contains(n) {
            return Err(format!("group {n} declared twice"));
        }
    }
    for line in source
        .lines()
        .filter(|l| l.trim_start().starts_with("gate_group "))
    {
        let words: Vec<&str> = line.split_whitespace().collect();
        if let Some(i) = words.iter().position(|w| *w == "--after") {
            for name in words.get(i + 1).ok_or("--after without names")?.split(',') {
                if !literal.contains(&name) {
                    return Err(format!("--after names undeclared group {name}"));
                }
            }
        }
    }
    let suites = governed(source);
    if suites.iter().any(|(g, _)| g.is_none()) {
        return Err("a suite precedes the first gate group".into());
    }
    // Every group's resources, by the label prefix of a suite it governs.
    let uses_of = |label: &str| -> Result<Vec<String>, String> {
        let (group, _) = suites
            .iter()
            .find(|(_, s)| s.starts_with(label))
            .ok_or(format!("missing suite {label}"))?;
        Ok(group
            .as_deref()
            .unwrap()
            .split_whitespace()
            .skip_while(|w| *w != "--uses")
            .nth(1)
            .unwrap_or("")
            .split(',')
            .map(str::to_owned)
            .collect())
    };
    // Exclusive holders of the host heavy-build lock (several try it without waiting,
    // GUI drivers take it with the display lock) need `heavy`. Bounded one-job builders
    // that take it in shared mode need `heavy` or `heavy:shared`, never alongside an
    // exclusive holder. Every display/GUI-lock holder needs `gui`. Suites with
    // per-operation wall-clock budgets run alone: their groups use `solo`.
    let exclusive = [
        "run \"Rust application-core source gate\"",
        "run \"document observer source gate\"",
        "run \"compact observer actual-host",
        "run \"Rust UI-core source gate\"",
        "run \"Rust automation test-driver tests and source registration\"",
    ];
    let shared = [
        "run \"Rust object-registry compiled mutations\"",
        "run \"Rust observation decoder mutations\"",
        "run \"Rust witnessed-registry mutations\"",
        "run \"Rust live-registry mutations\"",
        "run \"Rust shared-witness mutations\"",
        "run \"Rust automation mutation driver: $suite\"",
        "run \"AI accepted-review native fixture\"",
        "run \"document observer qualification against the snapshot SDK",
    ];
    let exclusive_gui = [
        "run \"ordered mouse and typed Sweep1 command\"",
        "run \"Rust UI-core editor live\"",
        "run \"Rust UI-core popup live\"",
        "run \"Rust UI-core popup failure recovery live\"",
        "run \"Custom shell empty-space right-click routing live\"",
        "run \"Rust transcript actual startup/recall live\"",
        "run \"installed AI workflow live\"",
        "run \"drawing constraints live\"",
        "run \"Curve degree and AI evidence live\"",
        "run \"Polygon direction and constraints live\"",
        "run \"typed multi-section Sweep1 live\"",
        "run \"ordered mouse Sweep1 live\"",
    ];
    let gui = [
        "run \"Rust document-session integration\"",
        "run \"Rust unified history integration\"",
        "run \"UI screenshot suite\"",
        "run \"v4 real UI interactions\"",
        "run \"AI accepted-review actual publisher\"",
        "run \"AI settings popup live\"",
        "run \"preview responsiveness live\"",
        "run \"Library actual capture",
        "run \"Zoom reference-scale actual projection live\"",
        "run \"Trim box live\"",
        "run \"overlap selection menu live\"",
        "run \"click-local selection menu live\"",
        "run \"first overlap chooser visible: $first\"",
        "run \"gumball release latency and exact geometry\"",
        "run \"AI visible approval and fresh geometry round-trip\"",
        "run \"AI actual window close: $close_case\"",
        "run \"AI integrated lifecycle: $ai_case\"",
        "run \"startup layout via the welcome's X11 route\"",
    ];
    let solo = [
        "run \"Rust geometry-core multi-arc extrusion movability matrix\"",
        "run \"Rust geometry-core movability catalog",
        "run \"Rust geometry-core surface movability",
    ];
    let has = |uses: &[String], want: &str| uses.iter().any(|u| u == want);
    for label in exclusive.iter().chain(&exclusive_gui) {
        if !has(&uses_of(label)?, "heavy") {
            return Err(format!("{label} runs in a group without exclusive heavy"));
        }
    }
    for label in shared {
        let uses = uses_of(label)?;
        if !has(&uses, "heavy") && !has(&uses, "heavy:shared") {
            return Err(format!(
                "{label} runs in a group without heavy or heavy:shared"
            ));
        }
    }
    for label in exclusive_gui.iter().chain(&gui) {
        if !has(&uses_of(label)?, "gui") {
            return Err(format!("{label} runs in a group without gui"));
        }
    }
    for label in solo {
        if !has(&uses_of(label)?, "solo") {
            return Err(format!("{label} runs in a group without solo"));
        }
    }
    Ok(())
}

#[test]
fn the_real_file_declares_a_closed_group_graph_and_separates_lock_holders() {
    let source = fs::read_to_string(root().join("run_tests.sh")).unwrap();
    group_contract(&source).unwrap();
    for (old, new) in [
        ("gate_group gui --after ai,", "gate_group gui --after aj,"),
        (
            "gate_group ai --after automation-core,automation-driver-build --uses heavy:shared,gui",
            "gate_group ai --after automation-core,automation-driver-build --uses heavy:shared",
        ),
        (
            "gate_group ai --after automation-core,automation-driver-build --uses heavy:shared,gui",
            "gate_group ai --after automation-core,automation-driver-build --uses gui",
        ),
        (
            "gate_group gui-heavy --after gui --uses heavy,gui",
            "gate_group gui-heavy --after gui --uses heavy:shared,gui",
        ),
        (
            "gate_group gui-sweep --after gui-display --uses heavy,gui",
            "gate_group gui-sweep --after gui-display --uses gui",
        ),
        (
            "gate_group automation-driver-build --after automation-core --uses heavy",
            "gate_group automation-driver-build --after automation-core --uses heavy:shared",
        ),
        (
            "gate_group registry-mutations-2 --after app-core,observer,ui-core,automation-driver-build --uses heavy:shared",
            "gate_group registry-mutations-2 --after app-core,observer,ui-core,automation-driver-build",
        ),
        (
            "gate_group history --after native-products,ui-core,observer --uses gui",
            "gate_group history --after native-products,ui-core,observer",
        ),
        ("gate_group packaging --uses heavy\n", ""),
        (
            "gate_group movability --after geometry-build,ui-core,observer --uses solo",
            "gate_group movability --after geometry-build,ui-core,observer",
        ),
        (
            "gate_group app-core --after packaging --uses heavy",
            "gate_group observer --after packaging --uses heavy",
        ),
    ] {
        assert_eq!(
            source.matches(old).count(),
            1,
            "stale mutation anchor {old}"
        );
        assert!(
            group_contract(&source.replacen(old, new, 1)).is_err(),
            "survived: {old}"
        );
    }
}

#[test]
fn each_group_gets_a_private_tmpdir_no_longer_than_the_serial_one() {
    let (out, _, effects, s) = gate(
        r#"
gate_group first
run "first" bash -c 'printf "%s\n" "$TMPDIR" >> "$E"; [[ -d "$TMPDIR" ]]'
gate_group second
run "second" bash -c 'printf "%s\n" "$TMPDIR" >> "$E"; [[ -d "$TMPDIR" ]]'
"#,
        2,
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let serial = s.0.join("scratch").join("tmp").display().to_string();
    let dirs: Vec<String> = read(&effects).lines().map(str::to_owned).collect();
    assert_eq!(dirs.len(), 2);
    assert_ne!(dirs[0], dirs[1]);
    for d in &dirs {
        assert!(
            d.starts_with(&s.0.join("scratch").display().to_string()),
            "{d}"
        );
        assert!(d.len() <= serial.len(), "{d} longer than {serial}");
    }
}

#[test]
/// KEEP_GOING is a trial, never a verdict: a failed group still orders its dependents but no
/// longer stops them, so one run surfaces every layer of failures. The exit stays the failure.
fn keep_going_runs_every_group_even_after_a_failed_dependency() {
    let s = Scratch::new();
    let script = s.0.join("run_tests.sh");
    let scratch = s.0.join("scratch");
    fs::create_dir_all(&scratch).unwrap();
    let effects = s.0.join("effects");
    fs::write(
        &script,
        format!(
            "set -euo pipefail\nexport E={}\nROOT={}\n{}\n{}\n",
            effects.display(),
            s.0.display(),
            producer(),
            r#"
gate_group broken
run "broken" bash -c 'exit 4'
gate_group after-broken --after broken
run "after broken" bash -c 'echo after-broken >> "$E"'
gate_group independent
run "independent" bash -c 'sleep 1; echo independent >> "$E"'
gate_group after-independent --after independent
run "after independent" bash -c 'echo after-independent >> "$E"'
"#
        ),
    )
    .unwrap();
    let timings = s.0.join("timings.tsv");
    fs::write(&timings, "suite\tstatus\telapsed_seconds\n").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_narwhal-source-tools"))
        .args(["gate-run", "--keep-going", "--script"])
        .arg(&script)
        .arg("--scratch")
        .arg(&scratch)
        .arg("--timings")
        .arg(&timings)
        .args(["--lanes", "1"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(4));
    assert_eq!(
        read(&effects),
        "independent\nafter-broken\nafter-independent\n"
    );
    assert_eq!(
        labels(&fs::read_to_string(&timings).unwrap()),
        [
            ("broken", "4"),
            ("after broken", "0"),
            ("independent", "0"),
            ("after independent", "0")
        ]
        .map(|(a, b)| (a.to_owned(), b.to_owned()))
    );
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(said.contains(" 0 not started"), "{said}");
    assert!(!said.contains("not started after the failure"), "{said}");
}

/// The production profile block and `lean_skips` selector, verbatim, asked about
/// labels in groups: `full` never skips; `lean` skips whole groups, keeps only the
/// GUI smoke labels in smoke groups, skips the listed release labels, and skips the
/// Blender build only when blender_patches is unchanged since the base.
#[test]
fn lean_skips_selects_exactly_the_reviewed_suites() {
    let source = fs::read_to_string(root().join("run_tests.sh")).unwrap();
    let a = source.find("# Gate profiles").expect("profile block");
    let b = source[a..].find("\n}\nrun() {").expect("lean_skips end") + a + 3;
    let block = &source[a..b];
    let cases: &[(&str, &str, &str, bool)] = &[
        ("full", "mirror-build", "anything", false),
        ("full", "gui", "spike/test_cad_mode.py", false),
        (
            "full",
            "packaging",
            "packaging: assemble Windows release",
            false,
        ),
        ("lean", "mirror-build", "anything", true),
        ("lean", "adapter-snapshot", "anything", true),
        ("lean", "gui", "spike/ui_smoke.py", false),
        ("lean", "gui", "spike/test_cad_mode.py", true),
        ("lean", "blender-extra", "spike/test_boolean.py", false),
        ("lean", "blender-extra", "spike/other.py", true),
        (
            "lean",
            "packaging",
            "packaging: assemble Windows release",
            true,
        ),
        (
            "lean",
            "source-tools",
            "source-tools Rust release-qualification contracts",
            true,
        ),
        (
            "lean",
            "source-tools",
            "source-tools Rust contracts: rest",
            false,
        ),
        ("lean", "host-native", "packaging: Blender build", true),
        ("lean", "observer", "spike/ui_smoke.py", false),
    ];
    let mut script = format!(
        "set -euo pipefail\nROOT={:?}\nNW_GATE_BASE=HEAD\n{block}\n",
        root()
    );
    for (profile, group, label, _) in cases {
        script += &format!(
            "NW_GATE_PROFILE={profile} GATE_CURRENT={group}; if lean_skips {label:?}; then echo skip; else echo run; fi\n"
        );
    }
    let out = Command::new("bash")
        .arg("-c")
        .arg(&script)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let got: Vec<String> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    let want: Vec<&str> = cases
        .iter()
        .map(|c| if c.3 { "skip" } else { "run" })
        .collect();
    for ((c, g), w) in cases.iter().zip(&got).zip(&want) {
        assert_eq!(g, w, "{c:?}");
    }
    assert_eq!(got.len(), cases.len());
    let bad = Command::new("bash")
        .arg("-c")
        .arg(format!("NW_GATE_PROFILE=fast\n{block}"))
        .output()
        .unwrap();
    assert_eq!(bad.status.code(), Some(2), "unknown profile is refused");
}
