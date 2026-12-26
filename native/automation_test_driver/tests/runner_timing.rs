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
// Historical preflight baseline: 662a8966b7d6b4f54e8fbc09388b465aa0cc1268f7b87807d744e346fd989e0f.
// Independently inverted against reviewed integration HEAD9853d5b1: removing
// only these exact backend registrations/options preserves every existing command,
// argument and suite-array entry in order, including reviewed PRs256-269/271.
// B8b: base re-pinned after the unsupported platform native build contracts suite was removed.
// B8c: base re-pinned after the unsupported platform source-build suite was removed.
// g38: base re-pinned for the detmath (format, Clippy, rounding+lint), UI wgpu painter and
// native host (host_document, narwhal_host, host_automation after geometry_core) suites.
// g38 lean gate (6a8353ec): re-pinned after the lean profile and the split source-tools contract groups.
// g38 OCCT patches (a00c15eb): re-pinned after the "OCCT patch series applies" gate line.
// g38: re-pinned after the exact narwhal_host step (supervisor build + --features exact).
// g38: re-pinned after the #161 line-width restore suite (b248da30).
// g38: re-pinned after splitting ui-core behaviour suites into ui-core-tests (KEEP_GOING edges).
// g49: re-based on the merged wave (c-launch .. #1345) and c-blender-out: the native GUI
// gate group (A8), the exact,dialogs host test and the Blender patcher/owned-GUI and
// Blender-host suites removed (no suite launches Blender; the gui group folded into gui-heavy).
// g49: the memory-bound suite stays (spike/memory_bound.py was still the Rust gates' bound).
// g51: the Blender app's Python is deleted: - the four Python AI library suites, the
// Python document adapter groups and the mirror mutation/parity/host/shadow campaigns;
// the mutation driver takes no --python.
// c-rem-mcp: - the Python memory-bound suite (spike/test_memory_bound.py; its tests are
// native/source_tools/tests/memory_bound.rs, run by the source-tools contracts).
// c-rem-runtime: the geometry-core source closure runs the Rust `geometry-inventory`.
// g54 (c-pyzero-a): - the three retired Python packaging coverage scripts
// (test_release_automation/application_core/ui_core; linux_native_build.rs covers them).
// g55 (c-pyzero-c): - the packaging release-contract and bootstrap self-check suites (their
// Python scripts are retired) and the patched-rhino3dm build + snapshot SDK install.
const REVIEWED_BASE_DISPATCH_SHA: &str =
    "6b36254370381fda187f54f5119a48c93154853259ec61412b7079838c92b726";
// The mirror host suites run under the installed snapshot SDK (the only host the mirror
// admits): its install, the disposable app copy with its SDK-qualified observer, the adapter
// qualification under that SDK and the hook-mutation SDK options are additions; the four
// host-mode commands are one reviewed replacement whose base text is HEAD9853d5b1's.
// #234 blockers: the native recipe replay parity suite and the snapshot-SDK observer
// lifetime qualification, its snapshot-only qualifier mutations and its two lifetime suites
// are additions, as are reviewed
// PRs #272-#274 (Gumball Object frame, Picture AroundCurve, completion layout) and the
// Gumball Align-to-Object production UI suite, reviewed PRs #276/#278/#279 (Revolve
// options under Blender, Catenary modes, Ellipse AroundCurve), and the document-core
// Rust suite (container plus .3dm/.narwhal file previews and the launcher thumbnailer),
// and the stage-S2/S4 out-of-process native save shadow and native writer suite (the app
// on the stock SDK, the job under the snapshot SDK) and its mutation qualification,
// and the source-tools Python retirement ledger check,
// and reviewed PR #294 (Cylinder/Cone/Sphere construction modes),
// and reviewed PR #295 (Shell EditThickness, OffsetSrf ThroughPoint),
// and reviewed PR #296 (Move Normal and Rotate3D SurfaceNormal),
// and reviewed PR #291 (Ghosted display mode; X-Ray refused by name),
// and reviewed PR #289 (BlendCrv BlendStart=PickPoint, Trim, Point),
// and reviewed PR #293 (Line Normal, Extension, PointOnCurve, 2Curves),
// and reviewed PR #281 (Helix/Spiral AroundCurve),
// and reviewed PR #285 (Circle AroundCurve/FitPoints/Orientation),
// and reviewed PR #286 (shared SubCrv input step),
// and reviewed PR #288 (Conic Tangent/Perpendicular),
// and reviewed PR #290 (Pipe Diameter/Radius, Cap=Round, Thick, Multiple),
// and reviewed PR #282 (Loft Closed, Point),
// and reviewed PR #280 (Split Isocurve and Shrink),
// and reviewed PR #277 (LayerStateManager Import and Units custom scale),
// and reviewed PR #287 (CPlane options),
// and reviewed PR #297 (Project Loose, Direction=View, OutputLayer),
// and reviewed PR #292 (Sweep1/Sweep2 remaining options),
// and reviewed PR #284 (Offset corner/trim options),
// and reviewed PR #392 (Gumball Extrude Face),
// and reviewed PR #390 (CageEdit controllers),
// and reviewed PR #283 (MoveFace/MoveEdge constraints),
// and reviewed PR #275 (retire numpy object-snap fallbacks),
// and reviewed PR #408 (ground-shadow footprint to Rust),
// and reviewed PR #409 (Split/Trim cut-parameter policy to Rust),
// and reviewed PR #419 (Check NURBS FFI input/output overlap before derefe),
// and reviewed PR #413 (SVG/vector-export suites to Rust),
// and reviewed PR #414 (STL/OBJ/DXF suites to Rust),
// and reviewed PR #417 (alias/macro/command-search suites to Rust),
// and reviewed PR #418 (PR418),
// and reviewed PR #391 Implement remaining FilletEdge and ChamferEdge options (Refs,
// and reviewed PR #420 Port print2d curve-to-cubic conversion and page layout to pu,
// and reviewed PR #426 Port SVG import document walk to pure_core and retire Python,
// and reviewed PR #435 Retire curve-construction Python test suites into pure_core ,
// and reviewed PR #429 Port closest point on a NURBS surface to Rust pure_core (#30,
// and reviewed PR #436 Add MatchCrvDir: reverse curves to run the way a reference c,
// and reviewed PR #434 UI Rust port: point-object and control-point marker geometry,
// and reviewed PR #444 Retire nearest, curve-hit and pick-constraint Python suites ,
// and reviewed PR #428 Retire calc, numparse, coords, and bearing Python tests into,
// and reviewed PR #439 UI Rust port: Blender shortcut-competition and keymap claim ,
// and reviewed PR #441 Port curve-pass fold/dirty policy and zoom re-tessellation s,
// and the native input-event actual-host suite (#216),
// and the native startup entry (#218: native/startup replaces spike/test_open_arg.py),
// and the out-of-process save shadow and S4 native writer suites,
// and the native startup runtime hook (#218: patcher tests and the owned-runtime check),
// and the native scene-publication equivalence suite (blocker A5),
// and the opt-in A7 native automation servicing owned-GUI suite,
// and the native painter runtime patch (A4 #214/#217: patcher tests).
// and PR #298 (ExtrudeCrv / ExtrudeSrf options).
// and the Gumball Alt-copy perf suite; dead-model (#518) suite removals.
// and the ExtrudeCrv options suite (spike/test_extrude_options.py), never registered before.
// and user_settings (#520) retirement into application_core.
// and the Gumball Alt-copy perf suite; dead-model (#518) suite removals; Array typed spacing (#466).
// and the Gumball Alt-copy perf suite; dead-model (#518) suite removals; ArrayPolar partial fill (#465).
// and ExtrudeCrvTapered Corners=Smooth (#513).
// and the Plan command GUI suite (spike/test_plan_gui.py, #359).
// and #299 (Rust retirement of Divide polyline placement arithmetic).
// Gate30 review: union of public-base registration and issue #341 fetch-locked retirement.
// and #825 grip visibility and #828 sweep markers Rust UI-core suites (uisnap combined review).
// fixfwd: + PR #593 PlaneThroughPt suite and actual-document suites for #593, #556 and #555.
// and #838 CAD boundary-wire patcher suites (gate31-int union).
// oldgeo: union with PR #534 (spike/test_tangent_circle.py) PR #567 (spike/test_surface_mass.py) and PR #564 (spike/test_rectangle_plane_around_curve.py).
// and PR #456 (Extend Join=Yes and Join=No output planner and integration suite).
// Gate29 integration: union of the #456 Extend Join suite and the selection-state suite.
// and Flip/Dir master-bearing open surface/curve reversal (#506).
// and Issue #458 (Divide Split=Yes + EqualChordLength suite: spike/test_divide_split_equal_chord.py).
// and PR #421 / Issue #303 (Rust retirement: Extend curve-end geometry suite).
// Gate30 review: union of public-base registration and issue #341 fetch-locked retirement.
// natq: union of #421/#446/#558/#573 suite registrations on base 808fb2de.
// Gate31 prep: blender-N groups wait for automation-core (their AI host suites load its
// debug library) and the AI review cache moves to disk-backed /var/tmp; no suite added.
// gate32: Windows release self-check now runs the Rust source_tools port.
// and B8b: unsupported platform scripts retired (their native build contracts suite removed).
// and B8c: unsupported platform source-build suite removed.
// and g32-prupd: + native Line UI-state suite.
// and g32-int: release-package contracts run label renamed (reviewed replacement).
// and g32-pkg: + in-app layer colour popup Blender suite.
// and g32-bh: + typed object sets Blender suite.
// and g32-perf2: + native_master_ref recipes suite, #160 first-move guard.
// and g32-drag2: + drag grip-table cache and drag Undo pre-capture suites.
// and g32 diag2: the two snapshot-SDK master lifetime suites select NWOBS01 (NARWHAL_COMPACT_OBSERVER=0),
// the format that snapshot pair is qualified for; no suite added or removed.
// and g33-compactpkg: + compact observer packaged admission / stray-source closure suite.
// and g33-export: + four exact-producer in-session export suites.
// and g33-cmds: + nine bug-hunt command repro suites in PURE_SUITES.
// and g33-adopt: + sub-tolerance edge adoption suite.
// and g33-dir: + Dir display suite (PURE_SUITES) and Dir live GUI suite (BH-0024).
// and g33-prs2: + #578 surface x surface Intersect suite (PURE_SUITES).
// and g34-io: + after-save preview suite (BH-0027).
// and g34-pytest: - six AI policy suites, now automation_core contracts.
// and issue #335: UI-core gate in source_tools ui-gate (on main's ui_core_probe); no suite added.
// and ChangeDegree exact save/host suites and selection-core artifact verification.
// and issue #338 (document-observer build, qualification, staging, and contract tests to Rust).
// and the plain-Python copy-set rollback suite (spike/test_copy_set_rollback.py, #493).
// and g37-layers: + native layer commands host suite.
// and g37: - five dead host-wrapper smokes (calc, bearing, svgpath, unitformat, macro_plan) now Rust-pinned.
// and g37-offset: + native curve Offset Blender host suite; - the retired Python Offset dispatch suites.
// and g37-hooks: native hooks harness (R1-R3) and the R4 command-bar UI-core paint suite.
// and #381: + Rust UI-core gumball policy suite.
// #1051: + curve offset/split/trim modeling batch host suite (BLENDER_SUITES).
// g39: + #1098 view-cube cell mutation cargo test (UI-core block) and the #1051
// curve-ops host suite now present in BLENDER_SUITES; base unchanged.
// #1253: - the obsolete CAD boundary-wire patcher compile/test.
// g43 K1: the five geometry-core movability/cap suites run cargo tests (reviewed replacements).
// g44 K1: - spike/test_surfacing_probe.py (native witness; reviewed replacement).
// #312: - the three curve sample suites and their three export gates (reviewed replacements).
// K1 last: - spike/test_local_brep_move_oracle.py (Rust local_move_oracle tests); the
// geometry-core release build adds --features test-fixtures and the gate uses the patched
// OCCT kernel from tools/occt-patched (reviewed replacements).
// pyret-b: - spike/test_catenary_modes.py (catenary.rs mode unit tests; adapter checks in
// spike/test_catenary_owned.py).
// #1237: - spike/test_native_fillet.py (its adapter is retired; command_core/tests/fillet.rs).
// g46: pin covers both reviewed removals above (pyret-b and #1237).
// A8: + the native GUI gate group (mouse-qa tests/build, host release build, scenario).
// g49/g51/g53/g54/g55 (c-rem-mcp, c-rem-runtime, c-pyzero-a, c-pyzero-c): pinned with the base (see REVIEWED_BASE_DISPATCH_SHA).
const REVIEWED_DISPATCH_SHA: &str =
    "6b36254370381fda187f54f5119a48c93154853259ec61412b7079838c92b726";
// g45 #1320: geometry-core release cargo suites carry NARWHAL_OCCT_SOURCE_DIR/LIB_DIR.
// g32-rect: + Rectangle (#415/#320) Blender host suite with EdgeMidpoint/AroundCurve native.
// g32-prupd: + native Line UI-state suite (#620/#219).
// g32-perf: + save-after-open reuse, save preview framing, drag redraw scope suites,
// and native_master_ref recipes with every older save; g32-perf2: + #160 first-move guard;
// g32-drag2: + drag grip-table cache and drag Undo pre-capture suites;
// g33-compactpkg: + compact observer packaged admission suite;
// g33-export: + four exact-producer in-session export suites.
// g33-cmds: + nine bug-hunt command repro suites (BH-0006..0013, BH-0019).
// g33-adopt: + sub-tolerance edge adoption suite.
// g33-dir: + Dir display and Dir live GUI suites (BH-0024).
// g33-prs2: + #578 surface x surface Intersect suite (PURE_SUITES).
// g34-io: + after-save preview suite (BH-0027).
// #457: + dynamic Extend in the real app.
// #484: the custom-unit suite runs after the document core it needs is built.
// #565: + OffsetSrf BothSides host suite (BLENDER_SUITES).
// #617: + native Loft command host suite (BLENDER_SUITES).
// Divide exact stations: - the sampled-polyline divide adapter suite (adapter deleted).
// Native Extend: - the Python extend.py / native_extend.py suites (modules deleted).
// Native Extend preview: + Extend host session suite (PURE_SUITES).
// g37-wiring: + toolbar UI actions and AutoSave Options suite (BLENDER_SUITES).
// g37-layers: + native layer commands host suite (PURE_SUITES).
// g37-layers: + native layer commands host suite (BLENDER_SUITES).
// launcher-env: + welcome entry release build (the document core's thumbnailer
// install test runs the built entry).
// g37: + command-bar text selection live GUI suite (#1028).
// g37 (#1073): + application-core real-kernel STEP export job against the gate-built geometry core.
// g37-hooks: + native hooks harness (R1-R3) and the R4 command-bar UI-core paint suite.
// #381: + Rust UI-core gumball policy suite.
// #1051: + curve offset/split/trim modeling batch host suite (BLENDER_SUITES).
// c-blender-out re-baseline: the Blender host and every suite that ran its Python were
// deleted, so the reviewed base is the current dispatch and nothing is added on top.
// The reviewed dispatch identity: every planned suite and gate-group line of run_tests.sh.
// A suite change re-pins both hashes; the re-pin history is in version control.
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
