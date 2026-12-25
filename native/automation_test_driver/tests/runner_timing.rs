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

const PREFLIGHTS: [(&str, &str); 3] = [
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
];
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
const REVIEWED_BASE_DISPATCH_SHA: &str =
    "45a0582721b44df254898d623136c37ce3f5a0ba4c18f1ed942047e05eed0633";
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
// curve-ops host suite now present in BLENDER_SUITES; #1307 adds the separate
// view-gizmo depth/axis mutation command alongside the cube test; base unchanged.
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
// g49 c-launch: + exact,dialogs on the exact host test.
const REVIEWED_DISPATCH_SHA: &str =
    "7d5f43279ffc57f8d4bd47df2c164b90a62acb4ae783a0abdf1d53025f09c163";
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
const REVIEWED_ADDITIONS: [&str; 162] = [
    // A8: NW_NO_BLENDER skip in `run` (Blender-only suites planned as K) and the native
    // GUI gate group (native host on a hidden display, goldens), replacing gui* without Blender.
    r#"# Suites of these groups test only the Blender-hosted app (the deletion branch drops them whole).
BLENDER_APP_GROUPS=" gui gui-heavy gui-display gui-sweep history surfacing-sweep desktop-startup desktop mirror-app mirror-hosts "
blender_skips() {
    [[ "${NW_NO_BLENDER:-0}" == 1 ]] || return 1
    local group=${GATE_CURRENT:-} arg
    [[ "$BLENDER_APP_GROUPS" != *" $group "* && "$group" != blender-* ]] || return 0
    for arg in "$@"; do
        [[ "$arg" != *"$RUNTIME_ROOT/"* ]] || return 0
    done
    return 1
}
"#,
    r#"    if blender_skips "$@"; then
        if [[ "${GATE_MODE:-}" == plan ]]; then
            printf 'K\t%s\n' "$label" >> "$GATE_PLAN"
        elif gate_live; then
            printf '\nSKIPPED (no Blender runtime): %s\n' "$label"
        fi
        return 0
    fi
"#,
    r#"# Native GUI gate (no Blender): the native host on a private invisible screen, driven by real
# X input -- create a Box, click-select, SaveAs, reopen in a fresh host -- asserting UI-ready,
# key pixels, golden regions and the exact reopened solid (native/mouse_qa/bin/native-gate.sh).
if command -v cargo >/dev/null 2>&1 && [[ -d "${OCCT_SOURCE:-}/src" && -d "${OCCT_LIBS:-}" ]] \
    && command -v kwin_wayland >/dev/null 2>&1 && command -v Xwayland >/dev/null 2>&1; then
    gate_group native-gui --after geometry-suites --uses heavy:shared
    run "native GUI gate: mouse-qa assertion tests" cargo +1.95.0 test --release \
        --manifest-path native/mouse_qa/Cargo.toml --locked --offline -- --test-threads=1
    run "native GUI gate: mouse-qa build" cargo +1.95.0 build --release \
        --manifest-path native/mouse_qa/Cargo.toml --locked --offline
    run "native GUI gate: native host release build" \
        env NARWHAL_HOST_REQUIRE_OPENNURBS=1 NARWHAL_HOSTDOC_REQUIRE_GEOMETRY_CORE=1 \
        NARWHAL_OPENNURBS_TREE="$OBSERVER_WORK/rhino3dm-8.35.0" NARWHAL_OPENNURBS_BUILD="$OBSERVER_WORK/on-observe-pic" \
        NARWHAL_GEOMETRY_CORE_DIR="$ROOT/native/geometry_core/target/release" \
        NARWHAL_GEOMETRY_CORE_LIBRARY="$ROOT/native/geometry_core/target/release/libnarwhal_geometry_core.so" \
        NARWHAL_OCCT_INCLUDE_DIR="$(ls -td "$ROOT"/native/geometry_core/target/release/build/narwhal-geometry-core-*/out/occt-include 2>/dev/null | head -1)" \
        NARWHAL_OCCT_LIB_DIR="$OCCT_LIBS" \
        NARWHAL_CONVERTER_SUPERVISOR="$ROOT/native/converter_supervisor/target/release/narwhal-converter-supervisor" \
        LD_LIBRARY_PATH="$OCCT_LIBS:$ROOT/native/geometry_core/target/release" \
        cargo +1.95.0 build --release --manifest-path native/narwhal_host/Cargo.toml --features exact,dialogs --locked --offline --jobs 2
    run "native GUI gate: box, select, save, reopen (hidden display, goldens)" \
        env NATIVE_BIN="$ROOT/native/narwhal_host/target/release/narwhal-host" \
        MOUSE_QA="$ROOT/native/mouse_qa/target/release/mouse-qa" \
        NW_LD="$OCCT_LIBS:$ROOT/native/geometry_core/target/release" \
        NARWHAL_CONVERTER_SUPERVISOR="$ROOT/native/converter_supervisor/target/release/narwhal-converter-supervisor" \
        native/mouse_qa/bin/native-gate.sh "$RUN_SCRATCH/native-gui"
else
    gate_note '\nSKIP: native GUI gate (needs cargo, the patched OCCT kernel, kwin_wayland and Xwayland)\n'
fi
"#,
    // #1307: view-gizmo depth/axis red/green mutation cargo test in the UI-core block.
    r#"    run "Rust UI-core view-gizmo depth/axis mutation (red/green)" cargo +1.95.0 test \
        --manifest-path native/ui_core/Cargo.toml --test view_gizmo_mutations \
        --locked --offline -- --ignored --nocapture
"#,
    r#"    run "Rust welcome entry build" cargo +1.95.0 build --release \
        --manifest-path native/welcome/Cargo.toml --locked --offline
"#,
    r#"    spike/test_toolbar_ui_actions.py
"#,
    r#"    run "command-bar text selection live" "$PYTHON" spike/test_cmdbar_select_gui.py --launch
"#,
    r#"        run "Rust application-core real-kernel STEP export job" env \
            NARWHAL_GEOMETRY_CORE="$ROOT/native/geometry_core/target/release/libnarwhal_geometry_core.so" \
            LD_LIBRARY_PATH="$OCCT_LIBS" cargo +1.95.0 test --manifest-path native/application_core/Cargo.toml \
            --target-dir "$PRECLOSE_TEST_DIR/application-step" --offline --locked \
            --test step_export_job -- --ignored
"#,
    r#"    spike/test_changedegree.py
"#,
    r#"    spike/test_changedegree_host.py
"#,
    r#"    spike/test_offset_native_host.py
"#,
    r#"run "document observer qualification against the snapshot SDK (disposable copy)" env PYTHONPATH="$SNAPSHOT_SDK:$PYTHONPATH" \
    "$RUN_SCRATCH/compact-tools/debug/observer-qualify" --root "$MIRROR_APP" --sdist "$OBSERVER_WORK/rhino3dm-8.35.0.tar.gz" \
    --source-tree "$OBSERVER_WORK/rhino3dm-8.35.0" --pic-build "$OBSERVER_WORK/on-observe-pic" --python "$PYTHON" \
    --python-include "$OBSERVER_INCLUDE" --rust-check "$OBSERVER_TARGET/debug/examples/observation_check" \
    --core "$NARWHAL_APPLICATION_CORE" --output-root "$MIRROR_WORK/observer-qualification" --mutations --stage-dev
"#,
    r#"run "document observer lifetime qualification against the snapshot SDK (disposable copy)" \
    env PYTHONPATH="$SNAPSHOT_SDK:$PYTHONPATH" "$RUN_SCRATCH/compact-tools/debug/observer-qualify-lifetime" \
    --root "$MIRROR_APP" --sdk-source snapshot --receipt "$SNAPSHOT_OBSERVER/build.json" \
    --library "$SNAPSHOT_OBSERVER/_narwhal_document_observer.so" --python "$PYTHON" \
    --python-include "$OBSERVER_INCLUDE" --core "$NARWHAL_APPLICATION_CORE" \
    --rust-check "$OBSERVER_TARGET/debug/examples/observation_check" \
    --output "$MIRROR_WORK/lifetime-qualification" --stage-dev
run "document observer native master lifetime against the snapshot SDK" env PYTHONPATH="$SNAPSHOT_SDK:$PYTHONPATH" NARWHAL_COMPACT_OBSERVER=0 \
    "$PYTHON" "$MIRROR_APP/native/document_observer/test_master_lifetime.py"
run "document observer product master lifetime against the snapshot SDK" env PYTHONPATH="$SNAPSHOT_SDK:$PYTHONPATH" NARWHAL_COMPACT_OBSERVER=0 \
    "$PYTHON" "$MIRROR_APP/native/document_observer/test_master_lifetime_product.py"
"#,
    r#"    spike/test_extend_dynamic_host.py
"#,
    r#"    spike/test_offsetsrf_both_sides_host.py
"#,
    r#"    spike/test_loft_command_host.py
"#,
    r#"    spike/test_copy_set_rollback.py
"#,
    r#"    spike/test_surface_intersect.py
"#,
    r#"    spike/test_dir_display.py
"#,
    r#"    run "Dir arrows, click flip and hover live" "$PYTHON" -B spike/test_dir_gui.py --launch
"#,
    // Keep this complete inserted entry separate from the existing adjacency witnesses.
    r#"    spike/test_changedegree_lower.py
"#,
    r#"run "Rust statusbar-height patcher compilation" rustc +1.95.0 --edition=2024 --test \
    blender_patches/apply_statusbar_height.rs -o "$HOST_CORE_TEST_DIR/statusbar-height-patcher"
"#,
    r#"run "Rust statusbar-height patcher tests" "$HOST_CORE_TEST_DIR/statusbar-height-patcher"
"#,
    r#"run "Rust window-overlay patcher compilation" rustc +1.95.0 --edition=2024 --test \
    blender_patches/apply_window_overlay.rs -o "$HOST_CORE_TEST_DIR/window-overlay-patcher"
"#,
    r#"run "Rust window-overlay patcher tests" "$HOST_CORE_TEST_DIR/window-overlay-patcher"
"#,
    r#"    if [[ -n "${NARWHAL_AUTOMATION_PUMP_BLENDER:-}" ]]; then
        # A7 owned GUI (takes the shared GUI lock): needs a runtime built with the host-core
        # service export and the automation library from this source staged where the app loads it.
        run "Native automation servicing on the host-core pump (owned GUI)" cargo +1.95.0 test \
            --manifest-path native/automation_core/Cargo.toml --target-dir "$AUTOMATION_TARGET" \
            --locked --offline --test native_pump_actual -- --ignored --nocapture
    fi
"#,
    r#"run "Rust native-painter patcher compilation" rustc +1.95.0 --edition=2024 --test \
    blender_patches/apply_native_painter.rs -o "$HOST_CORE_TEST_DIR/painter-patcher"
"#,
    r#"run "Rust native-painter patcher tests" "$HOST_CORE_TEST_DIR/painter-patcher"
"#,
    r#"    spike/test_pointdisplay.py
"#,
    r#"run "Rust native-startup patcher compilation" rustc +1.95.0 --edition=2024 --test \
    blender_patches/apply_native_startup.rs -o "$HOST_CORE_TEST_DIR/startup-patcher"
"#,
    r#"run "Rust native-startup patcher tests" "$HOST_CORE_TEST_DIR/startup-patcher"
"#,
    r#"    run "Native startup hook in the owned runtime" "$HOST_CORE_TEST_DIR/actual-host" --exact actual_gui_startup --nocapture
"#,
    r#"    run "Native host-core owned GUI input" "$HOST_CORE_TEST_DIR/actual-host" --exact actual_gui_input --nocapture
"#,
    r#"    run "Rust native startup entry" cargo +1.95.0 test \
        --manifest-path native/startup/Cargo.toml --locked --offline
"#,
    r#"run "native document save shadow and native writer (stages S2/S4, out of process)" env \
    NARWHAL_DOCUMENT_MIRROR="$MIRROR_LIB" NARWHAL_DOCUMENT_MIRROR_SDK="$SNAPSHOT_SDK" \
    NARWHAL_DOCUMENT_CORE="$DOCUMENT_CORE" "$PYTHON" -B spike/test_native_document_mirror_shadow.py
"#,
    r#"run "native document save shadow and native writer mutations" env NARWHAL_DOCUMENT_MIRROR="$MIRROR_LIB" \
    NARWHAL_DOCUMENT_MIRROR_SDK="$SNAPSHOT_SDK" NARWHAL_DOCUMENT_CORE="$DOCUMENT_CORE" \
    NARWHAL_MIRROR_WORK="$MIRROR_WORK" native/document_mirror/mutate_shadow.sh --python "$PYTHON"
"#,
    r#"run "Python retirement ledger" scripts/source_tools.sh python-retirement
"#,
    r#"run "native document core and file previews (Rust)" env \
    NARWHAL_WELCOME_BIN="$ROOT/native/welcome/target/release/narwhal-welcome" \
    cargo +1.95.0 test --locked --offline --manifest-path native/document_core/Cargo.toml
"#,
    r#"run "AI current geometry verification" "$PYTHON" spike/test_ai_verify_geometry.py --library "$AUTOMATION_LIBRARY" \
        --observer-library "$OBSERVER_DIR/_narwhal_document_observer.so" --observer-receipt "$OBSERVER_DIR/build.json" --mutations
"#,
    r#"run "AI compact current geometry verification" "$PYTHON" spike/test_ai_verify_geometry.py --library "$AUTOMATION_LIBRARY" \
        --observer-library "${COMPACT_VERIFY_RECEIPTS[0]%/receipt.json}/control/_narwhal_document_observer.so" \
        --observer-receipt "${COMPACT_VERIFY_RECEIPTS[0]}" --compact --large-fixture "$RUN_SCRATCH/compact-observer/large.3dm" --mutations
"#,
    r#"run "compact observer qualification tools" cargo +1.95.0 build --locked --offline --jobs 2 \
    --manifest-path native/document_observer/tests/Cargo.toml --target-dir "$RUN_SCRATCH/compact-tools"
"#,
    r#"run "compact observer actual-host large fixture, provider and rollback mutations" \
    "$RUN_SCRATCH/compact-tools/debug/qualify" "$ROOT" "$PYTHON" "$OBSERVER_WORK" "$OBSERVER_INCLUDE" \
    "$NARWHAL_APPLICATION_CORE" "$RUN_SCRATCH/compact-observer" "$OBSERVER_TARGET/debug/examples/observation_check"
"#,
    r#"run "Narwhal rhino3dm build (document snapshot patch)" env NARWHAL_RHINO3DM_SDIST="$OBSERVER_WORK/rhino3dm-8.35.0.tar.gz" \
    rhino3dm_patches/build_rhino3dm.sh \
    --keep-build --out "$RHINO3DM_BUILD"
"#,
    r#"run "rhino3dm snapshot patch compiled mutations" rhino3dm_patches/mutate.sh --tree-out "$RHINO3DM_BUILD" \
    --mirror "$MIRROR_LIB" --python "$PYTHON" --document-core "$DOCUMENT_CORE"
"#,
    r#" --rhino3dm "$RHINO3DM_BUILD/site""#,
    r#"run "Narwhal rhino3dm snapshot SDK install (disposable prefix)" cargo +1.95.0 run --offline --locked --quiet --jobs 2 \
    --manifest-path native/source_tools/Cargo.toml --target-dir "$ROOT/artifacts/snapshot-provenance-target" \
    --bin snapshot-package -- install "$RHINO3DM_BUILD" "$SNAPSHOT_SDK" "$PYTHON"
"#,
    r#"run "document mirror disposable application copy" rsync -a --exclude .git --exclude 'target/' --exclude /tools \
    --exclude /vendor --exclude /More_Data --include /artifacts/ --include '/artifacts/automation/***' \
    --exclude '/artifacts/*' --exclude __pycache__ "$ROOT/" "$MIRROR_APP/"
"#,
    r#"run "document adapter contracts and SDK selection against the snapshot SDK" env PYTHONPATH="$SNAPSHOT_SDK:$PYTHONPATH" \
    "$PYTHON" -B native/document_adapter/test_adapter.py --library "$ADAPTER_BUILD/build/_narwhal_document_adapter.so" \
    --core "$NARWHAL_APPLICATION_CORE" --observer "$SNAPSHOT_OBSERVER/_narwhal_document_observer.so" \
    --snapshot-sdk "$SNAPSHOT_SDK" \
    --fault-library "$ADAPTER_BUILD/build-after_insert/_narwhal_document_adapter.so" \
    --fault-library "$ADAPTER_BUILD/build-at_publish/_narwhal_document_adapter.so" \
    --fault-library "$ADAPTER_BUILD/build-compensation/_narwhal_document_adapter.so"
"#,
    r#"run "document adapter compiled mutations against the snapshot SDK" env PYTHONPATH="$SNAPSHOT_SDK:$PYTHONPATH" \
    native/document_adapter/mutate.sh --core "$NARWHAL_APPLICATION_CORE" --python "$PYTHON" \
    --work "$ADAPTER_BUILD/mutants-snapshot" --reuse-builds "$ADAPTER_BUILD/mutants"
"#,
    r#"    --rhino3dm "$SNAPSHOT_SDK" --observer-dir "$SNAPSHOT_OBSERVER" \
"#,
    r#"run "Rust geometry-core native recipe replay parity" env \
            NARWHAL_GEOMETRY_CORE="$ROOT/native/geometry_core/target/release/libnarwhal_geometry_core.so" \
            LD_LIBRARY_PATH="$OCCT_LIBS" "$PYTHON" spike/test_native_recipe_replay.py
"#,
    r#"run "document observer lifetime qualifier snapshot-SDK mutations (disposable copy)" \
    env PYTHONPATH="$SNAPSHOT_SDK:$PYTHONPATH" "$RUN_SCRATCH/compact-tools/debug/lifetime_sdk_mutations" \
    "$MIRROR_APP" "$PYTHON" "$MIRROR_WORK/lifetime-sdk-mutations" -- \
    --sdk-source snapshot --receipt "$SNAPSHOT_OBSERVER/build.json" \
    --library "$SNAPSHOT_OBSERVER/_narwhal_document_observer.so" --python "$PYTHON" \
    --python-include "$OBSERVER_INCLUDE" --core "$NARWHAL_APPLICATION_CORE" \
    --rust-check "$OBSERVER_TARGET/debug/examples/observation_check"
"#,
    r#"    spike/test_native_scene_publish.py
"#,
    r#"    run "Rust UI-core theme ABI" env NARWHAL_UI_CORE_LIBRARY="$UI_CORE_LIBRARY" \
        "$PYTHON" -B spike/test_ui_theme_abi.py
"#,
    r#"    run "Rust UI-core sweep markers" env NARWHAL_UI_CORE_LIBRARY="$UI_CORE_LIBRARY" \
        "$PYTHON" -B spike/test_ui_sweep_markers.py
"#,
    r#"    spike/test_gumball_align_object.py
"#,
    r#"    spike/test_sweep_options.py
"#,
    r#"    spike/test_gumball_extrude_face.py
"#,
    r#"    spike/test_gumball_alt_copy_perf.py
"#,
    r#"    spike/test_adopt_degenerate_edges.py
"#,
    r#"    spike/test_save_after_open_summary_reuse.py
    spike/test_save_preview_framing.py
    spike/test_save_preview_deferred.py
"#,
    r#"    spike/test_drag_redraw_scope.py
"#,
    // g32-drag2: per-drag layer check and grip-table cache Blender suite.
    r#"    spike/test_drag_grip_cache.py
"#,
    // g32-perf2: #160 first grip-drag move regression guard.
    r#"    spike/test_grip_drag_first_move.py
"#,
    // g32-drag2 (aef128c6): idle Undo pre-capture of a drag's first move.
    r#"    spike/test_drag_undo_precapture.py
"#,
    // g32-bh: BH-0003 typed object sets Blender suite.
    r#"    spike/test_typed_object_sets.py
"#,
    // g33-export: BH-0014/0020/0021/0022 in-session export of exact producer output.
    r#"    spike/test_planar_face_step_export.py
"#,
    r#"    spike/test_explode_primitive_step_export.py
"#,
    r#"    spike/test_offsetsrf_solidno_step.py
"#,
    r#"    spike/test_rebuild_surface_step_export.py
"#,
    // g33-compactpkg: source-free package compact admission and declared-closure suite.
    r#"run "compact observer packaged (source-free) admission and stray-source closure" "$PYTHON" -B \
    spike/test_compact_package_admission.py --library "$OBSERVER_DIR/_narwhal_document_observer.so" \
    --core "$NARWHAL_APPLICATION_CORE" --mutations
"#,
    r#"run "native_master_ref recipes and every older save" env PYTHONPATH="$ROOT/vendor/occt" \
    NARWHAL_DOCUMENT_CORE="$DOCUMENT_CORE" "$BLENDER" -b --factory-startup --python-exit-code 1 \
    --python spike/test_native_master_ref.py
"#,
    r#"    spike/test_picture_around_curve.py
"#,
    r#"    spike/test_gumball_align_object_ui.py
"#,
    r#"    spike/test_ellipse_around_curve.py
"#,
    r#"    spike/test_revolve_options.py
"#,
    r#"    spike/test_native_master_store.py
"#,
    r#"    spike/test_primitive_modes.py
"#,
    // g33-cmds: bug-hunt command repro suites (pure, after the primitive-modes suite).
    r#"    spike/test_closec_endpoints_not_closed.py
"#,
    r#"    spike/test_primitive_mode_enter_cancels.py
"#,
    r#"    spike/test_fitpoints_typed_dropped.py
"#,
    r#"    spike/test_cylinder_vertical_semantics.py
"#,
    r#"    spike/test_revolve_tangent_default_fails.py
"#,
    r#"    spike/test_undo_identity_phantoms.py
"#,
    r#"    spike/test_polygon_automatic_ignored.py
"#,
    r#"    spike/test_deformable_silent_noop.py
"#,
    r#"    spike/test_ellipse_markfoci_ignored.py
"#,
    r#"    spike/test_offset_shell.py
"#,
    r#"    spike/test_transform_normal_options.py
"#,
    r#"    spike/test_distribute.py
"#,
    r#"    spike/test_array_linear_spacing.py
"#,
    r#"    spike/test_array_polar_partial_fill.py
"#,
    r#"    spike/test_display_modes_ghosted_xray.py
"#,
    r#"    spike/test_display_modes_blender.py
"#,
    r#"    spike/test_blend_crv_options.py
"#,
    r#"    spike/test_pure_core_line_modes.py
"#,
    r#"    spike/test_coil_around_curve.py
"#,
    r#"    spike/test_circle_modes.py
"#,
    r#"    spike/test_subcrv_input.py
"#,
    r#"    spike/test_conic_modes.py
"#,
    r#"    spike/test_pipe_options.py
"#,
    r#"    spike/test_loft_closed_point.py
"#,
    r#"    spike/test_sweep_frames_native.py
"#,
    r#"    spike/test_split_isocurve_shrink.py
"#,
    r#"run "custom unit fields in saved files, and layer-state import" env \
    NARWHAL_DOCUMENT_CORE="$DOCUMENT_CORE" "$PYTHON" \
    spike/test_units_custom_and_layer_state_import.py
"#,
    r#"    spike/test_cplane_options.py
"#,
    r#"    spike/test_project_cmd.py
"#,
    r#"    spike/test_extrude_plan_options.py
"#,
    r#"    spike/test_extrude_options.py
"#,
    r#"    spike/test_extrude_tapered_smooth.py
"#,
    r#"    spike/test_cage_controllers.py
"#,
    r#"    spike/test_move_face_edge_constraints.py
"#,
    r#"run "Rust selection-core unit and osnap retirement tests" cargo +1.95.0 test \
    --manifest-path native/selection_core/Cargo.toml --locked --offline --jobs 2 \
    --lib --test osnap_retirement
"#,
    r#"    run "Rust selection-core retirement and refusal" env NARWHAL_SELECTION_CORE="$SELECTION_CORE" \
        "$PYTHON" spike/test_selection_core_retirement.py
"#,
    r#"    spike/test_ground_shadow.py
"#,
    r#"    spike/test_cut_policy.py
"#,
    r#"    spike/test_tangent_circle.py
"#,
    r#"    run "Native painter exact pixels live (Draw-list ABI 4)" "$PYTHON" spike/test_native_painter_gui.py --launch
"#,
    r#"    spike/test_fillet_chamfer_options.py
"#,
    r#"    spike/test_native_print2d.py
"#,
    r#"    spike/test_svg_import_native.py
"#,
    r#"    spike/test_surface_nearest.py
"#,
    r#"    spike/test_matchcrvdir.py
"#,
    r#"    run "Rust UI-core keymap policy" env NARWHAL_UI_CORE_LIBRARY="$UI_CORE_LIBRARY" \
        "$PYTHON" -B spike/test_ui_keymap_policy.py
"#,
    r#"    run "Rust UI-core selection gesture" env NARWHAL_UI_CORE_LIBRARY="$UI_CORE_LIBRARY" \
        "$PYTHON" -B spike/test_ui_selection_gesture.py
"#,
    r#"    run "Rust UI-core gumball policy" env NARWHAL_UI_CORE_LIBRARY="$UI_CORE_LIBRARY" \
        "$PYTHON" -B spike/test_gumball_policy.py
"#,
    r#"    run "Rust UI-core curve pass" env NARWHAL_UI_CORE_LIBRARY="$UI_CORE_LIBRARY" \
        "$PYTHON" -B spike/test_ui_curve_pass.py
"#,
    r#"    run "Rust UI-core grip visibility" env NARWHAL_UI_CORE_LIBRARY="$UI_CORE_LIBRARY" \
        "$PYTHON" -B spike/test_ui_grip_visibility.py
"#,
    r#"    spike/test_native_selection_state.py
"#,
    r#"    spike/test_rebuild_surface.py
"#,
    r#"    run "Rust UI-core statusbar" env NARWHAL_UI_CORE_LIBRARY="$UI_CORE_LIBRARY" \
        "$PYTHON" -B spike/test_ui_statusbar.py
"#,
    r#"    run "Rust UI-core navigation and view math" env NARWHAL_UI_CORE_LIBRARY="$UI_CORE_LIBRARY" \
        "$PYTHON" -B spike/test_ui_navigate_views.py
"#,
    r#"        run "Rust UI-core viewport RMB/MMB navigation live" env NARWHAL_UI_CORE_LIBRARY="$UI_CORE_LIBRARY" \
            "$PYTHON" -B spike/test_ui_navigate_views_gui.py --launch
"#,
    r#"    run "Rust UI-core toolbar layout" env NARWHAL_UI_CORE_LIBRARY="$UI_CORE_LIBRARY" \
        "$PYTHON" -B spike/test_ui_toolbars.py
"#,
    r#"    run "Rust UI-core viewport chrome" env NARWHAL_UI_CORE_LIBRARY="$UI_CORE_LIBRARY" \
        "$PYTHON" -B spike/test_ui_viewport_chrome.py
"#,
    r#"    spike/test_object_properties_native.py
"#,
    r#"    spike/test_grid_settings_native.py
"#,
    r#"    spike/test_gumball_rotate_view.py
"#,
    // PR #817/#834: in a cargo-capable qualification run the planner-dependent
    // host suites must execute the staged Rust planner, never pass by skipping.
    r#"# The automation host suites execute the Rust launch planner staged by the
# automation-core group; in a cargo-capable qualification run their
# planner-dependent tests must execute, never pass by skipping.
if command -v cargo >/dev/null 2>&1; then
    export NARWHAL_REQUIRE_MCP_LAUNCH_PLANNER=1
fi
"#,
    // PR #817/#834: stage the fresh automation-core build at the fixed artifact
    // location the Python launcher resolves; a missing or unstaged planner is
    // a qualification error, not a silent skip.
    r#"    # Stage the fresh planner/server binary at the fixed artifact location the
    # Python launcher resolves (scripts/setup_dev_native.sh does the same for
    # release builds); the platform and pure groups consume it through
    # narwhal_mcp.py. Qualification must not proceed on a missing/stale stage:
    # planner-dependent host tests would otherwise skip and pass unseen.
    if [[ "$(uname -s)-$(uname -m)" == "Linux-x86_64" ]] && gate_live; then
        [[ -x "$AUTOMATION_SERVER" ]] || {
            echo "error: automation-core build produced no planner binary at $AUTOMATION_SERVER" >&2
            exit 1
        }
        mkdir -p "$ROOT/artifacts/automation/linux-x86_64"
        cp "$AUTOMATION_SERVER" "$ROOT/artifacts/automation/linux-x86_64/narwhal-automation"
        [[ -x "$ROOT/artifacts/automation/linux-x86_64/narwhal-automation" ]] || {
            echo "error: failed to stage launch planner at artifacts/automation/linux-x86_64/narwhal-automation" >&2
            exit 1
        }
    fi
"#,
    r#"    run "AI bounded organic control-net variation (in-app and MCP)" "$PYTHON" spike/test_ai_organic_control_net.py --library "$AUTOMATION_LIBRARY"
"#, // PR #593: PlaneThroughPt suite.
    r#"    spike/test_plane_through_pt.py
"#,
    // PR #593 follow-up: actual-document PlaneThroughPt Blender suite.
    r#"    spike/test_plane_through_pt_host.py
"#,
    // PR #556 follow-up: actual-document Rectangle/Plane EdgeMidpoint Blender suite.
    r#"    spike/test_primitive_edge_midpoint_host.py
"#,
    // PR #555 follow-up: actual-document Fillet/Chamfer ExtendArcsBy=Line Blender suite.
    r#"    spike/test_fillet_extend_arcs_host.py
    spike/test_fillet_handle_input.py
"#,
    r#"    spike/test_surface_mass.py
"#,
    r#"    spike/test_rectangle_plane_around_curve.py
"#,
    r#"    spike/test_arc_native.py
"#,
    r#"    spike/test_ellipse_native.py
"#,
    r#"    run "Plan parallel CPlane view live" "$PYTHON" spike/test_plan_gui.py --launch
"#,
    r#"    spike/test_divide_split_equal_chord.py
"#,
    r#"    spike/test_extend_host_session.py
"#,
    r#"    spike/test_flip_dir.py
"#,
    r#"    spike/test_layer_commands_host.py
"#,
    r#"run "native Rectangle command (Blender host, exact curve, one Undo record, published revision)" \
    "$BLENDER" -b --factory-startup --python-exit-code 1 --python spike/test_rectangle_command_core.py
"#,
    // g32-pkg: in-app layer colour popup replaces the kdialog/zenity colour picker.
    r#"run "Layer colour popup (in-app Blender colour picker, no host program)" \
    "$BLENDER" -b --factory-startup --python-exit-code 1 --python spike/test_layer_color_popup.py
"#,
    r#"    spike/test_line_native.py
"#,
    // g36: platform_host crate suites (shared host folders, memory, library names).
    r#"        run "Rust platform-host format" cargo +1.95.0 fmt --manifest-path native/platform_host/Cargo.toml --check
        run "Rust platform-host Clippy" cargo +1.95.0 clippy \
            --manifest-path native/platform_host/Cargo.toml --all-targets --locked --offline -- -D warnings
        run "Rust platform-host tests" cargo +1.95.0 test \
            --manifest-path native/platform_host/Cargo.toml --locked --offline
"#,
    r#"run "Rust host-core native hooks harness compilation" rustc +1.95.0 --edition=2024 --test \
    native/host_core/host/actual_hooks.rs -o "$HOST_CORE_TEST_DIR/actual-hooks"
run "Rust host-core native hooks trace admission" "$HOST_CORE_TEST_DIR/actual-hooks"
if [[ -n "${NARWHAL_HOOKS_BLENDER:-}" ]]; then
    # Needs NARWHAL_HOOKS_RESOURCES, NARWHAL_UI_CORE_LIBRARY and a private display + bus.
    run "Native hooks (clipboard, region input, timers) in the owned runtime" \
        "$HOST_CORE_TEST_DIR/actual-hooks" --ignored --exact actual_runtime_hooks --nocapture
fi
"#,
    r#"    run "Command bar painted by the UI core (R4)" "$PYTHON" spike/test_cmdbar_native_paint_gui.py --launch
"#,
    // #1051: curve offset/split/trim modeling batch host suite.
    r#"    spike/test_ai_curve_ops_host.py
"#,
    // #1098: view-cube cell red/green mutation cargo test in the UI-core block.
    r#"    run "Rust UI-core view-cube cell mutation (red/green)" cargo +1.95.0 test \
        --manifest-path native/ui_core/Cargo.toml --test view_cube_cell_mutations \
        --locked --offline -- --ignored --nocapture
"#,
    // #1307: view-gizmo depth/axis red/green mutation cargo test in the UI-core block.
    r#"    run "Rust UI-core view-gizmo depth/axis mutation (red/green)" cargo +1.95.0 test \
        --manifest-path native/ui_core/Cargo.toml --test view_gizmo_mutations \
        --locked --offline -- --ignored --nocapture
"#,
];
// (current, HEAD9853d5b1) text: each current text must occur exactly once and is restored
// to its reviewed base before the base identity is checked.
const REVIEWED_REPLACEMENTS: [(&str, &str); 69] = [
    // g49 c-launch: the exact host test builds exact,dialogs (the preflight and every staged
    // host need the file dialogs).
    (
        "cargo +1.95.0 test --manifest-path native/narwhal_host/Cargo.toml --features exact,dialogs --locked",
        "cargo +1.95.0 test --manifest-path native/narwhal_host/Cargo.toml --features exact --locked",
    ),
    // #312: the line, polyline and polycurve sample suites and their export gates are Rust
    // tests now (native/pure_core/tests/line_samples_host_cases.rs, sample_witnesses.rs).
    (
        "    spike/test_offset_fit.py\n    spike/test_dxf_approx.py\n",
        "    spike/test_line_samples.py\n    spike/test_polyline_samples.py\n    spike/test_polycurve_samples.py\n    spike/test_offset_fit.py\n    spike/test_dxf_approx.py\n",
    ),
    (
        "    spike/test_native_coil_preview.py\n",
        "    spike/test_pure_core_line_samples_gate.py\n    spike/test_pure_core_polyline_samples_gate.py\n    spike/test_pure_core_polycurve_samples_gate.py\n    spike/test_native_coil_preview.py\n",
    ),
    // #1320: the release-mode geometry-core cargo suites get the same patched kernel env as
    // the crate's other steps, so cargo never rebuilds against a different kernel.
    (
        r#"        run "Rust geometry-core smooth six-edge cap (reference parity)" env \
            NARWHAL_OCCT_SOURCE_DIR="$OCCT_SOURCE" NARWHAL_OCCT_LIB_DIR="$OCCT_LIBS" \
"#,
        r#"        run "Rust geometry-core smooth six-edge cap (reference parity)" env \
"#,
    ),
    (
        r#"        run "Rust geometry-core sequential six-edge cap edits" env \
            NARWHAL_OCCT_SOURCE_DIR="$OCCT_SOURCE" NARWHAL_OCCT_LIB_DIR="$OCCT_LIBS" \
"#,
        r#"        run "Rust geometry-core sequential six-edge cap edits" env \
"#,
    ),
    (
        r#"        run "Rust geometry-core multi-arc extrusion movability matrix" env \
            NARWHAL_OCCT_SOURCE_DIR="$OCCT_SOURCE" NARWHAL_OCCT_LIB_DIR="$OCCT_LIBS" \
"#,
        r#"        run "Rust geometry-core multi-arc extrusion movability matrix" env \
"#,
    ),
    (
        r#"        run "Rust geometry-core movability catalog (every solid, every part)" env \
            NARWHAL_OCCT_SOURCE_DIR="$OCCT_SOURCE" NARWHAL_OCCT_LIB_DIR="$OCCT_LIBS" \
"#,
        r#"        run "Rust geometry-core movability catalog (every solid, every part)" env \
"#,
    ),
    (
        r#"        run "Rust geometry-core surface movability (every open surface, every part)" env \
            NARWHAL_OCCT_SOURCE_DIR="$OCCT_SOURCE" NARWHAL_OCCT_LIB_DIR="$OCCT_LIBS" \
"#,
        r#"        run "Rust geometry-core surface movability (every open surface, every part)" env \
"#,
    ),
    // K1 last: the gate builds and tests against the patched OCCT kernel (the one kernel),
    // links it beside the test library for its $ORIGIN/occt RUNPATH, and still checks the
    // series against the pinned official source.
    (
        r#"    # The one kernel: pinned OCCT plus the occt_patches series (scripts/build_patched_occt.sh).
    OCCT_SOURCE="$ROOT/tools/occt-patched/src"
    OCCT_LIBS="$ROOT/tools/occt-patched/lib"
"#,
        r#"    OCCT_SOURCE="$ROOT/vendor/occt-src"
    OCCT_LIBS="$RUNTIME_ROOT/5.2/python/lib/python3.13/site-packages/cadquery_ocp_novtk.libs"
"#,
    ),
    (
        r#"        # geometry_core's RUNPATH is $ORIGIN/occt: every loader of the test library finds the patched kernel.
        ln -sfn "$OCCT_LIBS" "$ROOT/native/geometry_core/target/release/occt"
        run "OCCT patch series applies" scripts/source_tools.sh occt-patches check --source "$ROOT/vendor/occt-src"
"#,
        r#"        run "OCCT patch series applies" scripts/source_tools.sh occt-patches check --source "$OCCT_SOURCE"
"#,
    ),
    // K1 last: the gate's test library carries the test-only fixture/oracle exports.
    (
        "cargo +1.95.0 build --release --features test-fixtures --manifest-path native/geometry_core/Cargo.toml",
        "cargo +1.95.0 build --release --manifest-path native/geometry_core/Cargo.toml",
    ),
    // g44 K1: the surfacing probe suite is a native witness now (removed from PURE_SUITES).
    (
        "    spike/test_extrude_preview.py\n    spike/test_surfacing_parallel.py",
        "    spike/test_extrude_preview.py\n    spike/test_surfacing_probe.py\n    spike/test_surfacing_parallel.py",
    ),
    // g43 K1: the bug108/109/110 and movability suites run the Rust ports (names unchanged).
    (
        r#"            LD_LIBRARY_PATH="$OCCT_LIBS" cargo +1.95.0 test --release --locked --offline \
            --manifest-path native/geometry_core/Cargo.toml --lib -- --ignored --exact \
            cap_edit_tests::bug108_lifting_a_six_edge_cap_corner_gives_the_reference_smooth_cap"#,
        r#"            NARWHAL_GEOMETRY_CORE="$ROOT/native/geometry_core/target/release/libnarwhal_geometry_core.so" \
            LD_LIBRARY_PATH="$OCCT_LIBS" "$PYTHON" spike/test_bug108.py"#,
    ),
    (
        r#"            LD_LIBRARY_PATH="$OCCT_LIBS" cargo +1.95.0 test --release --locked --offline \
            --manifest-path native/geometry_core/Cargo.toml --lib -- --ignored --exact \
            cap_edit_tests::bug109_sequential_six_edge_cap_edits_stay_smooth_exact_and_fast"#,
        r#"            NARWHAL_GEOMETRY_CORE="$ROOT/native/geometry_core/target/release/libnarwhal_geometry_core.so" \
            LD_LIBRARY_PATH="$OCCT_LIBS" "$PYTHON" spike/test_bug109.py"#,
    ),
    (
        r#"            LD_LIBRARY_PATH="$OCCT_LIBS" cargo +1.95.0 test --release --locked --offline \
            --manifest-path native/geometry_core/Cargo.toml --lib -- --ignored --exact \
            movability_matrix_tests::bug110_multi_arc_extrusion_moves_every_part"#,
        r#"            NARWHAL_GEOMETRY_CORE="$ROOT/native/geometry_core/target/release/libnarwhal_geometry_core.so" \
            LD_LIBRARY_PATH="$OCCT_LIBS" "$PYTHON" spike/test_bug110.py"#,
    ),
    (
        r#"            LD_LIBRARY_PATH="$OCCT_LIBS" cargo +1.95.0 test --release --locked --offline \
            --manifest-path native/geometry_core/Cargo.toml --lib -- --ignored --exact \
            movability_catalog_tests::catalog_every_solid_moves_every_part"#,
        r#"            NARWHAL_GEOMETRY_CORE="$ROOT/native/geometry_core/target/release/libnarwhal_geometry_core.so" \
            LD_LIBRARY_PATH="$OCCT_LIBS" "$PYTHON" spike/test_movability_catalog.py"#,
    ),
    (
        r#"            LD_LIBRARY_PATH="$OCCT_LIBS" cargo +1.95.0 test --release --locked --offline \
            --manifest-path native/geometry_core/Cargo.toml --lib -- --ignored \
            movability_catalog_tests::surface_"#,
        r#"            NARWHAL_GEOMETRY_CORE="$ROOT/native/geometry_core/target/release/libnarwhal_geometry_core.so" \
            LD_LIBRARY_PATH="$OCCT_LIBS" "$PYTHON" spike/test_surface_movability.py"#,
    ),
    // g38-lean-gate: the gate profile selector and lean skip in `run`, and the lean
    // source-tools contracts split; the full profile runs exactly the base suites.
    (
        r#"# Gate profiles (NW_GATE_PROFILE): `full` runs every suite; `lean` (the default for parallel
# gates, NARWHAL_GATE_LANES>1) skips Blender build, packaging, platform and release
# qualification -- the rhino3dm document mirror groups, the Windows/Linux release builds and
# the release-qualification source-tools contracts -- and keeps only a Blender GUI smoke
# set (startup, draw, pick, one command, save/reopen, the exact-geometry audits). Nothing
# is deleted: a skipped suite is planned as `K` (never `S`), printed as
# "SKIPPED (lean profile)" and never counted as passed. The Blender self-check runs in lean
# only when blender_patches/ changed since NW_GATE_BASE (unset: it always runs).
if [[ -z "${NW_GATE_PROFILE:-}" ]]; then
    if [[ -n "${GATE_MODE:-}" || "${GATE_LANES:-1}" != 1 ]]; then NW_GATE_PROFILE=lean; else NW_GATE_PROFILE=full; fi
fi
case "$NW_GATE_PROFILE" in
    full | lean) export NW_GATE_PROFILE ;;
    *) echo "error: unknown NW_GATE_PROFILE: $NW_GATE_PROFILE" >&2; exit 2 ;;
esac
LEAN_SKIP_GROUPS=" mirror-build mirror-mutations mirror-app mirror-hosts adapter-snapshot "
LEAN_SMOKE_GROUPS=" gui gui-heavy gui-display gui-sweep history surfacing-sweep "
LEAN_SKIP_LABELS=$'packaging: assemble Windows release\npreflight: Windows build contracts\nRust platform-core Windows release\nRust platform-core Linux release\nsource-tools Rust release-qualification contracts'
LEAN_SMOKE_LABELS=$'spike/ui_smoke.py\nspike/test_startup_layout.py\nspike/test_app_drawn.py\nspike/test_group_pick.py\nspike/addon_e2e.py\nspike/test_file_commands.py\nspike/audit_representation.py\nspike/test_tessellate.py\nspike/test_boolean.py\nspike/test_boolean_multiple.py\nexact Join command publication mutations'
lean_skips() {
    local label=$1 group=${GATE_CURRENT:-}
    [[ "$NW_GATE_PROFILE" == lean ]] || return 1
    [[ "$LEAN_SKIP_GROUPS" != *" $group "* ]] || return 0
    if [[ "$LEAN_SMOKE_GROUPS" == *" $group "* || "$group" == blender-* ]]; then
        grep -qxF -- "$label" <<<"$LEAN_SMOKE_LABELS" && return 1
        return 0
    fi
    grep -qxF -- "$label" <<<"$LEAN_SKIP_LABELS" && return 0
    if [[ "$label" == "packaging: Blender build" && -n "${NW_GATE_BASE:-}" ]]; then
        git -C "$ROOT" diff --quiet "$NW_GATE_BASE" HEAD -- blender_patches && return 0
    fi
    return 1
}
run() {
    local label=$1
    shift
    if lean_skips "$label"; then
        if [[ "${GATE_MODE:-}" == plan ]]; then
            printf 'K\t%s\n' "$label" >> "$GATE_PLAN"
        elif gate_live; then
            printf '\nSKIPPED (lean profile): %s\n' "$label"
        fi
        return 0
    fi
"#,
        r#"run() {
    local label=$1
    shift
"#,
    ),
    (
        r#"if [[ "$NW_GATE_PROFILE" == lean ]]; then
    # One compile, then the slow test binaries run as parallel groups from it.
    run "source-tools Rust contracts build (lean: release qualification excluded)" \
        env NW_SOURCE_TOOLS_TESTS=lean-build scripts/source_tools.sh test
    run "source-tools Rust release-qualification contracts" false   # planned as K: never runs in lean
else
    run "source-tools Rust contracts" scripts/source_tools.sh test
fi
run "public preview and document producer qualification" "$PYTHON" scripts/test_source_tools_host.py
if [[ "$NW_GATE_PROFILE" == lean ]]; then
    for piece in pure_gate mutations python_retirement rest; do
        gate_group "source-tools-${piece//_/-}" --after source-tools
        run "source-tools Rust contracts: $piece" \
            env "NW_SOURCE_TOOLS_TESTS=lean:$piece" scripts/source_tools.sh test
    done
fi
"#,
        r#"run "source-tools Rust contracts" scripts/source_tools.sh test
run "public preview and document producer qualification" "$PYTHON" scripts/test_source_tools_host.py
"#,
    ),
    (
        "    spike/test_line_samples.py\n",
        "    spike/test_offset_fit_native.py\n    spike/test_line_samples.py\n",
    ),
    (
        "    spike/test_surface_display_params.py\n    spike/test_report121_124.py\n",
        "    spike/test_surface_display_params.py\n    spike/test_offset_compact.py\n    spike/test_offset_report127.py\n    spike/test_report121_124.py\n",
    ),
    // launcher-env: the document core waits for the welcome entry it runs.
    (
        "gate_group document-core --after native-products,ui-core,observer,welcome\n",
        "gate_group document-core --after native-products,ui-core,observer\n",
    ),
    // Issue #335: the UI-core gate moved into source_tools ui-gate + tests/ui_gate.rs, and the
    // transcript ABI/stress suites into ui_core Rust tests. These come first: they restore text
    // that later entries match.
    (
        "    \"$PYTHON\" scripts/test_release_ui_core.py\nrun \"packaging: public-tree audit\"",
        "    \"$PYTHON\" scripts/test_release_ui_core.py\nrun \"UI-core source gate contracts + mutations\" env TMPDIR=\"${TMPDIR:-/var/tmp}\" \\\n    \"$PYTHON\" spike/test_ui_core_gate.py\nrun \"packaging: public-tree audit\"",
    ),
    (
        "run \"Rust UI-core source gate\" scripts/source_tools.sh ui-gate --target-dir \"$UI_CORE_TARGET\"",
        "run \"Rust UI-core source gate\" \"$PYTHON\" scripts/check_ui_core.py --target-dir \"$UI_CORE_TARGET\"",
    ),
    (
        "run \"Rust UI-core post-test source binding\" scripts/source_tools.sh ui-gate --library \"$UI_CORE_LIBRARY\"",
        "run \"Rust UI-core post-test source binding\" \"$PYTHON\" scripts/check_ui_core.py --library \"$UI_CORE_LIBRARY\"",
    ),
    (
        "for suite in model consumers; do\n",
        "for suite in abi model consumers stress; do\n",
    ),
    (
        "run \"Rust UI-core pre-GUI source binding\" scripts/source_tools.sh ui-gate --library \"$UI_CORE_LIBRARY\"",
        "run \"Rust UI-core pre-GUI source binding\" \"$PYTHON\" scripts/check_ui_core.py --library \"$UI_CORE_LIBRARY\"",
    ),
    (
        "run \"AI close-test UI source binding\" scripts/source_tools.sh ui-gate --library \"$UI_CORE_LIBRARY\"",
        "run \"AI close-test UI source binding\" \"$PYTHON\" scripts/check_ui_core.py --library \"$UI_CORE_LIBRARY\"",
    ),
    // g34-pytest: AI policy suites converted to automation_core contracts (docs/RUST_TEST_RETIREMENT_34.md).
    (
        r#"    run "AI disabled primitive prototype policy""#,
        r#"    run "AI approved additive box policy" "$PYTHON" spike/test_ai_box.py --library "$AUTOMATION_LIBRARY"
    run "AI plans and truthful verification" "$PYTHON" spike/test_ai_plan.py --library "$AUTOMATION_LIBRARY"
    run "AI disabled primitive prototype policy""#,
    ),
    (
        r#"    run "AI display eviction and mutations""#,
        r#"    run "AI canonical replay and bounded display (fixture + normal native)" "$PYTHON" -B spike/test_ai_v8_long_session.py
    run "AI review plan revisions" "$PYTHON" -B spike/test_ai_v8_plans.py
    run "AI native lifecycle" "$PYTHON" -B spike/test_ai_v8_lifetime.py
    run "AI display eviction and mutations""#,
    ),
    (
        r#"    run "automation source live bridge (background Blender)""#,
        r#"    run "AI canonical publisher races and mutations" "$PYTHON" -B spike/test_ai_v9_races.py --mutations
    run "automation source live bridge (background Blender)""#,
    ),
    // Gate31 prep: blender-N groups also wait for automation-core (debug library race).
    (
        "gate_group \"blender-$((gate_index / 32 + 1))\" --after native-products,ui-core,observer,automation-core $gate_uses",
        "gate_group \"blender-$((gate_index / 32 + 1))\" --after native-products,ui-core,observer $gate_uses",
    ),
    // Gate31 prep: the AI review build cache is disk-backed (tmpfs build was OOM-killed).
    (
        "AI_REVIEW_TARGET=\"/var/tmp/narwhal3d-ai-sustained-v4\"",
        "AI_REVIEW_TARGET=\"/tmp/narwhal3d-ai-sustained-v4\"",
    ),
    // gate32: Linux release assembler/verifier ported to Rust (source_tools linux-release);
    // its self-check covers both, and the completeness/preflight suites are Rust tests.
    (
        r#"run "packaging: assemble release" scripts/source_tools.sh linux-release self-check
"#,
        r#"run "packaging: assemble release" "$PYTHON" scripts/assemble_linux_release.py --self-check
"#,
    ),
    (
        r#"    "$PYTHON" spike/test_ui_core_gate.py
run "packaging: public-tree audit""#,
        r#"    "$PYTHON" spike/test_ui_core_gate.py
run "packaging: verify release" "$PYTHON" scripts/verify_linux_release.py --self-check
run "packaging: cross-platform completeness" "$PYTHON" spike/test_package_completeness.py
run "packaging: public-tree audit""#,
    ),
    (
        r#"-B spike/test_windows_build.py
gate_group source-tools"#,
        r#"-B spike/test_windows_build.py
run "preflight: Linux release contracts" "$PYTHON" -B spike/test_linux_release.py
gate_group source-tools"#,
    ),
    // gate32: Windows release assembler/verifier ported to Rust (source_tools windows-release).
    (
        r#"run "packaging: assemble Windows release" scripts/source_tools.sh windows-release self-check
"#,
        r#"run "packaging: assemble Windows release" "$PYTHON" scripts/assemble_windows_release.py --self-check
"#,
    ),
    (
        r#"    spike/test_preferences.py
    spike/test_grid_render.py
"#,
        r#"    spike/test_preferences.py
    spike/test_user_settings.py
    spike/test_grid_render.py
"#,
    ),
    (
        r#"    spike/test_document_clipboard.py
    spike/test_set_document_user_text.py
"#,
        r#"    spike/test_document_clipboard.py
    spike/test_document_user_text.py
    spike/test_set_document_user_text.py
"#,
    ),
    (
        r#"    spike/test_set_user_text_object.py
    spike/test_sessionlog.py
"#,
        r#"    spike/test_set_user_text_object.py
    spike/review_v4/test_document_import.py
    spike/test_sessionlog.py
"#,
    ),
    (
        r#"    spike/test_native_joinchain.py
    spike/test_interpolate.py
    spike/test_native_vector_export.py
"#,
        r#"    spike/test_native_macro_plan.py
    spike/test_svgpath.py
    spike/test_native_svgpath.py
    spike/test_native_joinchain.py
    spike/test_interpolate.py
    spike/test_vector_export.py
    spike/test_native_vector_export.py
"#,
    ),
    (
        r#"    spike/test_automation_windows_transport.py
    spike/test_printdialog.py
"#,
        r#"    spike/test_automation_windows_transport.py
    spike/test_open_arg.py
    spike/test_printdialog.py
"#,
    ),
    (
        r#"run "native document mirror host exit test (Python edits)" env NARWHAL_DOCUMENT_MIRROR="$MIRROR_LIB" \
    NARWHAL_MIRROR_TEST_ROOT="$MIRROR_APP" NARWHAL_MIRROR_TEST_SDK="$SNAPSHOT_SDK" PYTHONNOUSERSITE=1 \
    PYTHONPATH="$SNAPSHOT_SDK:$PYTHONPATH" "$BLENDER" -b --factory-startup --python-use-system-env \
    --python-exit-code 1 --python spike/test_native_document_mirror_host.py
run "native document mirror host exit test (adapter)" env NARWHAL_DOCUMENT_MIRROR="$MIRROR_LIB" \
    NARWHAL_DOCUMENT_ADAPTER="$ADAPTER_BUILD/build/_narwhal_document_adapter.so" \
    NARWHAL_MIRROR_TEST_ROOT="$MIRROR_APP" NARWHAL_MIRROR_TEST_SDK="$SNAPSHOT_SDK" PYTHONNOUSERSITE=1 \
    PYTHONPATH="$SNAPSHOT_SDK:$PYTHONPATH" "$BLENDER" -b --factory-startup --python-use-system-env \
    --python-exit-code 1 --python spike/test_native_document_mirror_host.py
for fault in after_insert compensation; do
    run "native document mirror host exit test (adapter $fault fault)" env NARWHAL_DOCUMENT_MIRROR="$MIRROR_LIB" \
        NARWHAL_DOCUMENT_ADAPTER="$ADAPTER_BUILD/build-$fault/_narwhal_document_adapter.so" \
        NARWHAL_MIRROR_HOST_FAULT="$fault" \
        NARWHAL_MIRROR_TEST_ROOT="$MIRROR_APP" NARWHAL_MIRROR_TEST_SDK="$SNAPSHOT_SDK" PYTHONNOUSERSITE=1 \
        PYTHONPATH="$SNAPSHOT_SDK:$PYTHONPATH" "$BLENDER" -b --factory-startup --python-use-system-env \
        --python-exit-code 1 --python spike/test_native_document_mirror_host.py
done
"#,
        r#"run "native document mirror host exit test (Python edits)" env NARWHAL_DOCUMENT_MIRROR="$MIRROR_LIB" \
    "$BLENDER" -b --factory-startup --python-exit-code 1 --python spike/test_native_document_mirror_host.py
run "native document mirror host exit test (adapter)" env NARWHAL_DOCUMENT_MIRROR="$MIRROR_LIB" \
    NARWHAL_DOCUMENT_ADAPTER="$ADAPTER_BUILD/build/_narwhal_document_adapter.so" \
    "$BLENDER" -b --factory-startup --python-exit-code 1 --python spike/test_native_document_mirror_host.py
for fault in after_insert compensation; do
    run "native document mirror host exit test (adapter $fault fault)" env NARWHAL_DOCUMENT_MIRROR="$MIRROR_LIB" \
        NARWHAL_DOCUMENT_ADAPTER="$ADAPTER_BUILD/build-$fault/_narwhal_document_adapter.so" \
        NARWHAL_MIRROR_HOST_FAULT="$fault" \
        "$BLENDER" -b --factory-startup --python-exit-code 1 --python spike/test_native_document_mirror_host.py
done
"#,
    ),
    (
        r#"    spike/test_native_joinchain.py
    spike/test_interpolate.py
    spike/test_vector_export.py
"#,
        r#"    spike/test_native_joinchain.py
    spike/test_pure_core_gate.py
    spike/test_vector_export.py
"#,
    ),
    (
        r#"    spike/test_kernel.py
    spike/test_native_local_brep_replay.py
"#,
        r#"    spike/test_kernel.py
    spike/test_local_brep_move.py
    spike/test_native_local_brep_replay.py
"#,
    ),
    (
        r#"run "overlap pick candidates (native selection core)""#,
        r#"run "overlap pick candidates (native/fallback)""#,
    ),
    (
        r#"run "Gumball handle picking (native selection core)""#,
        r#"run "Gumball handle picking (native/Python parity)""#,
    ),
    (
        r#"run "object snaps (native selection core vs retired-Python capture)""#,
        r#"run "object snaps (native/Python parity)""#,
    ),
    (
        r#"    spike/test_import_dialog.py
    spike/test_dxf_reader24_boundaries.py
    spike/test_dxf_writer_owned.py
    spike/test_native_dxf.py
    spike/test_native_obj.py
    spike/test_native_stl.py
    spike/test_stl_import_boundary.py
"#,
        r#"    spike/test_import_dialog.py
    spike/test_dxf_reader.py
    spike/test_dxf_reader24_boundaries.py
    spike/test_dxf_writer.py
    spike/test_dxf_writer_owned.py
    spike/test_native_dxf.py
    spike/test_obj_reader.py
    spike/test_obj_writer.py
    spike/test_native_obj.py
    spike/test_stl_writer.py
    spike/test_native_stl.py
    spike/test_stl_import_boundary.py
"#,
    ),
    (
        r#"    spike/test_macro.py
    spike/test_native_macro_plan.py
"#,
        r#"    spike/test_macro.py
    spike/test_native_macro.py
    spike/test_macro_plan.py
    spike/test_native_macro_plan.py
"#,
    ),
    (
        r#"    spike/test_native_search02_adapter.py
"#,
        r#"    spike/test_native_command_search.py
"#,
    ),
    (
        r#"    spike/test_native_command_search.py
    spike/test_coil_owned.py
"#,
        r#"    spike/test_native_command_search.py
    spike/test_native_coil.py
    spike/test_coil_owned.py
"#,
    ),
    (
        r#"    spike/test_rebuild_performance.py
    spike/test_native_tween.py
"#,
        r#"    spike/test_rebuild_performance.py
    spike/test_native_interpolate.py
    spike/test_interpolate_owned_boundary.py
    spike/test_native_tween.py
"#,
    ),
    (
        r#"    spike/test_native_intersect.py
    spike/test_pure_core_line_samples_gate.py
    spike/test_pure_core_polyline_samples_gate.py
    spike/test_pure_core_polycurve_samples_gate.py
    spike/test_native_coil_preview.py
"#,
        r#"    spike/test_native_intersect.py
    spike/test_pure_core_nurbs_record_gate.py
    spike/test_pure_core_line_samples_gate.py
    spike/test_pure_core_polyline_samples_gate.py
    spike/test_pure_core_polycurve_samples_gate.py
    spike/test_native_coil_preview.py
"#,
    ),
    (
        r#"    spike/test_native_intersect.py
    spike/test_pure_core_nurbs_record_gate.py
"#,
        r#"    spike/test_native_intersect.py
    spike/test_pure_core_curve_hits_gate.py
    spike/test_pure_core_curve_record_hits_gate.py
    spike/test_polyline_curve_hits.py
    spike/test_pure_core_polyline_nearest_gate.py
    spike/test_polyline_nearest.py
    spike/test_pure_core_nurbs_record_gate.py
"#,
    ),
    (
        r#"    spike/test_native_nearest.py
    spike/test_native_curve_samples.py
"#,
        r#"    spike/test_native_nearest.py
    spike/test_pure_core_nearest_batch_gate.py
    spike/test_native_curve_samples.py
"#,
    ),
    (
        r#"    spike/test_stl_import_boundary.py
    spike/test_numparse_owned.py
    spike/test_native_coords.py
    spike/test_native_pickconstraint.py
"#,
        r#"    spike/test_stl_import_boundary.py
    spike/test_numparse.py
    spike/test_native_numparse.py
    spike/test_calc.py
    spike/test_native_calc.py
    spike/test_native_math_error_format.py
    spike/test_bearing.py
    spike/test_native_bearing.py
    spike/test_coords.py
    spike/test_native_coords.py
    spike/test_native_pickconstraint.py
"#,
    ),
    (
        r#"    spike/test_pure_core_polycurve_samples_gate.py
    spike/test_native_coil_preview.py
"#,
        r#"    spike/test_pure_core_polycurve_samples_gate.py
    spike/test_pure_core_offset_fit_gate.py
    spike/test_pure_core_surface_offset_gate.py
    spike/test_native_coil_preview.py
"#,
    ),
    (
        r#"run "packaging: UI-core editor/popup coverage" env TMPDIR="${TMPDIR:-/var/tmp}" \
    "$PYTHON" scripts/test_release_ui_core.py
run "UI-core source gate contracts + mutations" env TMPDIR="${TMPDIR:-/var/tmp}" \"#,
        r#"run "packaging: UI-core editor/popup coverage" env TMPDIR="${TMPDIR:-/var/tmp}" \
    "$PYTHON" scripts/test_release_ui_core.py
run "application-core source/provenance contracts" "$PYTHON" spike/test_application_core_source.py
run "application-core build gate contracts" "$PYTHON" spike/test_application_core_gate.py
run "UI-core source gate contracts + mutations" env TMPDIR="${TMPDIR:-/var/tmp}" \"#,
    ),
    (
        r#"gate_group app-core --after packaging --uses heavy
run "Rust application-core source gate" scripts/source_tools.sh app-gate --stage-dev
# Also after automation-driver-build, which needs the heavy lock idle: a long shared hold
# must not delay it. Each mutation mode builds in its own target, so the slices overlap.
gate_group registry-mutations --after app-core,observer,ui-core,automation-driver-build --uses heavy:shared
run "Rust object-registry compiled mutations" scripts/source_tools.sh registry-mutations
run "Rust observation decoder mutations" scripts/source_tools.sh registry-mutations --observation
gate_group registry-mutations-2 --after app-core,observer,ui-core,automation-driver-build --uses heavy:shared
run "Rust witnessed-registry mutations" scripts/source_tools.sh registry-mutations --witness
run "Rust live-registry mutations" scripts/source_tools.sh registry-mutations --live
run "Rust shared-witness mutations" scripts/source_tools.sh registry-mutations --sharing"#,
        r#"gate_group app-core --after packaging --uses heavy
run "Rust application-core source gate" "$PYTHON" scripts/check_application_core.py --stage-dev
# Also after automation-driver-build, which needs the heavy lock idle: a long shared hold
# must not delay it. Each mutation mode builds in its own target, so the slices overlap.
gate_group registry-mutations --after app-core,observer,ui-core,automation-driver-build --uses heavy:shared
run "Rust object-registry compiled mutations" "$PYTHON" -B spike/test_document_registry_mutations.py
run "Rust observation decoder mutations" "$PYTHON" -B spike/test_document_registry_mutations.py --observation
gate_group registry-mutations-2 --after app-core,observer,ui-core,automation-driver-build --uses heavy:shared
run "Rust witnessed-registry mutations" "$PYTHON" -B spike/test_document_registry_mutations.py --witness
run "Rust live-registry mutations" "$PYTHON" -B spike/test_document_registry_mutations.py --live
run "Rust shared-witness mutations" "$PYTHON" -B spike/test_document_registry_mutations.py --sharing"#,
    ),
    (
        r#"run "packaging: fetch lock" scripts/source_tools.sh fetch-locked --self-check
"#,
        r#"run "packaging: fetch lock" "$PYTHON" scripts/fetch_locked.py --self-check
"#,
    ),
    (
        r#"    for suite in editor popup_failure; do
        run "Rust UI-core $suite" env NARWHAL_UI_CORE_LIBRARY="$UI_CORE_LIBRARY" \
            "$PYTHON" -B "spike/test_ui_core_$suite.py"
    done
"#,
        r#"    for suite in editor popup popup_failure callers layout; do
        run "Rust UI-core $suite" env NARWHAL_UI_CORE_LIBRARY="$UI_CORE_LIBRARY" \
            "$PYTHON" -B "spike/test_ui_core_$suite.py"
    done
"#,
    ),
    (
        r#"    spike/test_deferred_present_patch.py
    spike/test_native_runtime_provenance.py
"#,
        r#"    spike/test_deferred_present_patch.py
    spike/test_statusbar_height_patch.py
    spike/test_window_overlay_patch.py
    spike/test_native_runtime_provenance.py
"#,
    ),
    // PR #817/#834: the platform and pure groups execute the Rust launch
    // planner through scripts/narwhal_mcp.py, so they declare an
    // `--after automation-core` dependency (the group that builds and
    // stages artifacts/automation/linux-x86_64/narwhal-automation).
    (
        "        gate_group platform --after packaging,automation-core\n",
        "        gate_group platform --after packaging\n",
    ),
    (
        "        gate_group \"pure-$((gate_index / 40 + 1))\" --after native-products,ui-core,observer,automation-core $gate_uses\n",
        "        gate_group \"pure-$((gate_index / 40 + 1))\" --after native-products,ui-core,observer $gate_uses\n",
    ),
    // g32-int: the release-package contracts label names only the supported platforms.
    (
        "run \"packaging: release package contracts\" \"$PYTHON\" scripts/test_release_packages.py",
        "run \"packaging: EXE and DMG contracts\" \"$PYTHON\" scripts/test_release_packages.py",
    ),
    // Issue #338: document-observer build, mutation qualification, lifetime qualification,
    // staging, and contract tests moved from Python into Rust (native/document_observer/tests).
    (
        r#"run "document observer tooling contracts (Rust)" cargo +1.95.0 test --locked --offline --jobs 2 \
    --manifest-path native/document_observer/tests/Cargo.toml --target-dir "$RUN_SCRATCH/compact-tools"
run "document observer lifetime admission" "$PYTHON" native/document_observer/test_master_lifetime_admission.py
run "document observer source gate" "$RUN_SCRATCH/compact-tools/debug/observer-gate" --root "$ROOT" --stage-dev --mutations
"#,
        r#"run "document observer packaging contracts" "$PYTHON" -B spike/test_document_observer_package.py
run "document observer build-gate contracts" "$PYTHON" -B spike/test_document_observer_gate.py
run "document observer qualify command shapes" "$PYTHON" -B spike/test_document_observer_qualify.py
run "document observer lifetime admission" "$PYTHON" native/document_observer/test_master_lifetime_admission.py
run "document observer source gate" "$PYTHON" -B scripts/check_document_observer.py --stage-dev --mutations
"#,
    ),
    (
        r#"run "document observer lifetime qualification" "$RUN_SCRATCH/compact-tools/debug/observer-qualify-lifetime" \
    --root "$ROOT" --receipt "$OBSERVER_DIR/build.json" --library "$OBSERVER_DIR/_narwhal_document_observer.so" \
    --python "$PYTHON" --python-include "$OBSERVER_INCLUDE" --core "$NARWHAL_APPLICATION_CORE" \
    --rust-check "$OBSERVER_TARGET/debug/examples/observation_check" \
    --output "$OBSERVER_WORK/lifetime-qualification-$$" --stage-dev
"#,
        r#"run "document observer lifetime qualification" "$PYTHON" -B native/document_observer/qualify_lifetime.py \
    --receipt "$OBSERVER_DIR/build.json" --library "$OBSERVER_DIR/_narwhal_document_observer.so" \
    --python "$PYTHON" --python-include "$OBSERVER_INCLUDE" --core "$NARWHAL_APPLICATION_CORE" \
    --rust-check "$OBSERVER_TARGET/debug/examples/observation_check" \
    --output "$OBSERVER_WORK/lifetime-qualification-$$" --stage-dev
"#,
    ),
    // Issue #339: selection-core artifact build/verify moved into native/source_tools.
    (
        r#"    run "Rust selection-core artifact verification" scripts/source_tools.sh \
        selection-core verify artifacts/selection-core
"#,
        r#"    run "Rust selection-core artifact verification" "$PYTHON" \
        scripts/verify_selection_core.py artifacts/selection-core
"#,
    ),
];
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
    let export = at("    export NARWHAL_REQUIRE_MCP_LAUNCH_PLANNER=1\n");
    let first_run = at("\nrun \"");
    let core_group = at("gate_group automation-core --after ui-core,observer");
    let build = at("run \"Rust automation-core build\"");
    let stage = at(
        "cp \"$AUTOMATION_SERVER\" \"$ROOT/artifacts/automation/linux-x86_64/narwhal-automation\"",
    );
    let next_group = at("gate_group automation-driver-build");
    let platform = at("gate_group platform --after packaging,automation-core");
    let pure = at("--after native-products,ui-core,observer,automation-core $gate_uses");
    assert!(
        export < first_run,
        "planner requirement must precede every suite"
    );
    assert!(
        core_group < build && build < stage && stage < next_group,
        "staging must run inside the automation-core group after its build"
    );
    assert!(
        stage < platform && stage < pure,
        "planner consumers must be declared after the staging group"
    );
    for (old, new) in [
        (
            "gate_group platform --after packaging,automation-core",
            "gate_group platform --after packaging",
        ),
        (
            "gate_group \"pure-$((gate_index / 40 + 1))\" --after native-products,ui-core,observer,automation-core $gate_uses",
            "gate_group \"pure-$((gate_index / 40 + 1))\" --after native-products,ui-core,observer $gate_uses",
        ),
        ("    export NARWHAL_REQUIRE_MCP_LAUNCH_PLANNER=1\n", ""),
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
const HOST_TMPDIR_RUNS: [&str; 3] = [
    r#"run "UI screenshot suite" host_tmpdir ./uishot.sh"#,
    r#"run "v4 real UI interactions" host_tmpdir bash spike/v4_live_gui.sh"#,
    r#"run "startup layout via the welcome's X11 route" host_tmpdir spike/startup_layout_gui.sh"#,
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

#[test]
fn every_suite_runs_isolated_from_the_owners_data_and_session_log() {
    // Report #158: a launched test app rotated the holder's real session log. Every suite must
    // see a private data directory, session-log directory and disabled save shadow, set before
    // the first suite runs.
    let source = runner();
    let first_run = source.find("\nrun \"").expect("run_tests.sh runs suites");
    for export in [
        "export NARWHAL_DOCUMENT_SHADOW=0\n",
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

/// A8: with NW_NO_BLENDER=1 the actual `run` skips (never executes, never times, never
/// passes) every suite naming a path under the runtime and every suite of a Blender-app
/// group, and still runs native suites; with NW_NO_BLENDER=0 nothing is skipped.
fn no_blender_contract(producer: &str) -> Result<(), String> {
    let commands = r#"
NW_GATE_PROFILE=full
RUNTIME_ROOT="$TMPDIR/runtime"; BLENDER="$RUNTIME_ROOT/blender"; PYTHON="$RUNTIME_ROOT/5.2/python/bin/python3.13"
GATE_CURRENT=host-native
run "native: cargo" sh -c 'echo native >> "$TMPDIR/effects"'
run "blender: python" env X=1 "$PYTHON" -B spike/x.py
run "blender: wrapped" sh -c true --blender "$BLENDER"
run "blender: libs" env LD_LIBRARY_PATH="$RUNTIME_ROOT/5.2/python/lib" sh -c 'echo libs >> "$TMPDIR/effects"'
GATE_CURRENT=gui
run "blender: gui group" sh -c 'echo gui >> "$TMPDIR/effects"'
GATE_CURRENT=blender-2
run "blender: suite group" sh -c 'echo suite >> "$TMPDIR/effects"'
"#;
    let scratch = Scratch::new();
    let skip = execute(
        producer,
        &format!("NW_NO_BLENDER=1\n{commands}"),
        &scratch.0,
        None,
    );
    let stdout = String::from_utf8_lossy(&skip.stdout);
    if !skip.status.success() {
        return Err(format!("no-Blender run failed: {stdout}"));
    }
    let (_, actual) = rows(&skip)?;
    if actual.len() != 1 || actual[0].label != "native: cargo" || actual[0].status != 0 {
        return Err(format!(
            "skipped suites timed or native suite lost: {actual:?}"
        ));
    }
    for label in ["python", "wrapped", "libs", "gui group", "suite group"] {
        let line = format!("SKIPPED (no Blender runtime): blender: {label}");
        if !stdout.lines().any(|l| l == line) || stdout.contains(&format!("PASS: blender: {label}"))
        {
            return Err(format!("not skipped as such: {label}\n{stdout}"));
        }
    }
    if fs::read_to_string(scratch.0.join("effects")).unwrap_or_default() != "native\n" {
        return Err("a Blender suite executed".into());
    }
    let scratch = Scratch::new();
    let full = execute(
        producer,
        &format!("NW_NO_BLENDER=0\n{commands}"),
        &scratch.0,
        None,
    );
    let stdout = String::from_utf8_lossy(&full.stdout);
    if stdout.contains("SKIPPED") {
        return Err(format!("skipped with Blender present: {stdout}"));
    }
    Ok(())
}

#[test]
fn no_blender_runs_native_suites_and_skips_every_blender_suite() {
    let source = runner();
    let producer = timing_producer(&source);
    no_blender_contract(producer).unwrap();
    // Mutate the extracted production code: each must go red.
    for (anchor, replacement) in [
        ("[[ \"$arg\" != *\"$RUNTIME_ROOT/\"* ]] || return 0", "true"),
        (
            "&& \"$group\" != blender-* ]] || return 0",
            "]] || return 0",
        ),
        (
            "    if blender_skips \"$@\"; then\n",
            "    if false; then\n",
        ),
        ("    [[ \"${NW_NO_BLENDER:-0}\" == 1 ]] || return 1\n", ""),
    ] {
        assert_eq!(
            producer.matches(anchor).count(),
            1,
            "stale mutation anchor: {anchor}"
        );
        let mutant = producer.replacen(anchor, replacement, 1);
        assert!(
            no_blender_contract(&mutant).is_err(),
            "mutation survived: {anchor}"
        );
    }
    no_blender_contract(producer).unwrap();
}
