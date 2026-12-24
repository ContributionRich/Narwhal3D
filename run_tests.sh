#!/usr/bin/env bash
set -euo pipefail

# Parallel gate (NARWHAL_GATE_LANES>1): `scripts/source_tools.sh gate-run` replays this
# file as a planner (GATE_MODE=plan: record groups and labels, run nothing) and once per
# group (GATE_MODE=exec: run only that group's suites). Shell variables only: suites
# never inherit the mode.
GATE_MODE="${NARWHAL_GATE_MODE-}" GATE_GROUP="${NARWHAL_GATE_GROUP-}"
GATE_SCRATCH="${NARWHAL_GATE_SCRATCH-}" GATE_PLAN="${NARWHAL_GATE_PLAN-}" GATE_CURRENT=""
GATE_TMPDIR="${NARWHAL_GATE_TMPDIR-}"
GATE_LANES="${NARWHAL_GATE_LANES:-1}" GATE_KEEP_GOING="${NARWHAL_GATE_KEEP_GOING:-0}"
unset NARWHAL_GATE_MODE NARWHAL_GATE_GROUP NARWHAL_GATE_SCRATCH NARWHAL_GATE_PLAN NARWHAL_GATE_LANES NARWHAL_GATE_TMPDIR \
    NARWHAL_GATE_KEEP_GOING
case "$GATE_MODE" in
    "" | plan | exec) ;;
    *) echo "error: unknown gate mode: $GATE_MODE" >&2; exit 2 ;;
esac
# The runner's children start from the caller's environment, not this file's prefixes.
GATE_ENTRY_PYTHONPATH="${PYTHONPATH-}" GATE_ENTRY_LD_LIBRARY_PATH="${LD_LIBRARY_PATH-}"
GATE_ENTRY_WINEDLLOVERRIDES="${WINEDLLOVERRIDES-}"

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# Prefer the patched runtime; a source checkout uses the bootstrapped official runtime.
RUNTIME_ROOT="${NARWHAL_RUNTIME_ROOT:-$ROOT/tools/blender-patched}"
if [[ ! -x "$RUNTIME_ROOT/blender" || ! -x "$RUNTIME_ROOT/5.2/python/bin/python3.13" ]]; then
    RUNTIME_ROOT="$ROOT/tools/blender-5.2.2-linux-x64"
fi
BLENDER="$RUNTIME_ROOT/blender"
PYTHON="$RUNTIME_ROOT/5.2/python/bin/python3.13"

[[ -x "$BLENDER" && -x "$PYTHON" ]] || {
    echo "error: no runtime found at $ROOT/tools/blender-patched or $ROOT/tools/blender-5.2.2-linux-x64;" \
         "run scripts/bootstrap_dev_linux.sh and scripts/setup_dev_native.sh" >&2
    exit 2
}
[[ -n "$GATE_MODE" ]] || echo "runtime: $RUNTIME_ROOT"
# Exact-Brep suites need the openNURBS helper; use the one scripts/setup_dev_native.sh built.
DEV_BREP_WRITER="$ROOT/artifacts/brep-writer/linux-x86_64/brep_writer-linux-x86_64"
if [[ -z "${NARWHAL3D_BREP_WRITER:-}" && -x "$DEV_BREP_WRITER" ]]; then
    export NARWHAL3D_BREP_WRITER="$DEV_BREP_WRITER"
fi
# MANDATORY (measured: without it every exact solid is a triangulated proxy, ~800x larger to
# save, observe and keep in memory). NARWHAL3D_ALLOW_NO_BREP_WRITER=1 is the explicit opt-out.
if [[ -z "${NARWHAL3D_ALLOW_NO_BREP_WRITER:-}" && ! -x "${NARWHAL3D_BREP_WRITER:-}" ]]; then
    echo "error: BrepWriterMissing: the exact-save helper (brep_writer ONBREP 1) is not available" \
         "(NARWHAL3D_BREP_WRITER=${NARWHAL3D_BREP_WRITER:-unset}); run scripts/setup_dev_native.sh," \
         "or set NARWHAL3D_ALLOW_NO_BREP_WRITER=1 to run degraded on purpose" >&2
    exit 2
fi
# Icon fixtures need an isolated Pillow interpreter; scripts/setup_dev_native.sh creates one.
ICON_TEST_PYTHON="${XDG_CACHE_HOME:-$HOME/.cache}/narwhal3d/icon-test-venv/bin/python"
if [[ -z "${NARWHAL3D_TEST_PYTHON:-}" && -x "$ICON_TEST_PYTHON" ]]; then
    export NARWHAL3D_TEST_PYTHON="$ICON_TEST_PYTHON"
fi
export NARWHAL_RUNTIME_ROOT="$RUNTIME_ROOT"

cd "$ROOT"
export PYTHONDONTWRITEBYTECODE=1
# The native save shadow (on by default for the owner) writes a local evidence ledger; test
# saves are not evidence, so it is off here except in the suites that test it.
export NARWHAL_DOCUMENT_SHADOW=0
# Backend suites and their child processes need the same exact-geometry runtime as GUI tests.
export PYTHONPATH="$ROOT/vendor/occt${PYTHONPATH:+:$PYTHONPATH}"
export LD_LIBRARY_PATH="$RUNTIME_ROOT/5.2/python/lib/python3.13/site-packages/cadquery_ocp_novtk.libs${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
export NARWHAL_PURE_CORE="${NARWHAL_PURE_CORE:-$ROOT/native/pure_core/target/x86_64-unknown-linux-gnu/release/libnarwhal_pure_core.so}"
export NARWHAL_GEOMETRY_CORE="${NARWHAL_GEOMETRY_CORE:-$ROOT/native/geometry_core/target/release/libnarwhal_geometry_core.so}"

# Once per run: never while parallel groups are executing.
[[ -n "$GATE_MODE" ]] || find narwhal3d spike scripts -type d -name __pycache__ -prune -exec rm -rf {} +

# Per-run incremental evidence survives failures; never a cache of test outcomes.
TEST_TIMINGS_FILE="${NARWHAL_TEST_TIMINGS_FILE:-${TMPDIR:-/var/tmp}/narwhal-test-timings-$$.tsv}"
printf 'suite\tstatus\telapsed_seconds\n' > "$TEST_TIMINGS_FILE"
[[ -n "${GATE_MODE:-}" ]] || printf 'Suite timings: %s\n' "$TEST_TIMINGS_FILE"
# Parallel groups are contiguous slices of this file, in order. --after names groups
# whose products or effects this group consumes; --uses names exclusive resources
# (heavy: holders of the host heavy-build lock in exclusive mode, which includes every
# GUI driver that takes it; heavy:shared: bounded single-job builders that take that
# lock in shared mode and may overlap one another, never an exclusive holder; gui: the
# display and GUI-lock holders; repo-tmp: writers of the repository tmp/ versus
# whole-checkout copies; solo: suites with wall-clock budgets, run with no other group
# alongside). Serial runs ignore both.
gate_group() {
    local name=$1
    shift
    [[ "$name" =~ ^[a-z0-9][a-z0-9-]*$ ]] || { echo "error: bad gate group: $name" >&2; exit 2; }
    if [[ "${GATE_MODE:-}" == plan ]]; then
        local after="" uses=""
        while (($#)); do
            case "$1" in
                --after) after=$2; shift 2 ;;
                --uses) uses=$2; shift 2 ;;
                *) echo "error: bad gate_group option: $1" >&2; exit 2 ;;
            esac
        done
        printf 'G\t%s\t%s\t%s\n' "$name" "$after" "$uses" >> "$GATE_PLAN"
    elif [[ "${GATE_MODE:-}" == exec && -n "${GATE_CURRENT:-}" && "$GATE_CURRENT" == "$GATE_GROUP" ]]; then
        exit 0  # this process's group is complete
    fi
    GATE_CURRENT=$name
}
# True where this process owns the current position: always when serial.
gate_live() {
    [[ -z "${GATE_MODE:-}" || ("$GATE_MODE" == exec && "${GATE_CURRENT:-}" == "$GATE_GROUP") ]]
}
gate_note() {
    if gate_live; then
        printf "$@"
    fi
}
# Gate profiles (NW_GATE_PROFILE): `full` runs every suite; `lean` (the default for parallel
# gates, NARWHAL_GATE_LANES>1) skips packaging, platform and release qualification -- the
# rhino3dm document mirror groups, the Windows/Linux release builds and the
# release-qualification source-tools contracts -- and keeps only the GUI smoke labels in
# the GUI groups. Nothing is deleted: a skipped suite is planned as `K` (never `S`),
# printed as "SKIPPED (lean profile)" and never counted as passed.
if [[ -z "${NW_GATE_PROFILE:-}" ]]; then
    if [[ -n "${GATE_MODE:-}" || "${GATE_LANES:-1}" != 1 ]]; then NW_GATE_PROFILE=lean; else NW_GATE_PROFILE=full; fi
fi
case "$NW_GATE_PROFILE" in
    full | lean) export NW_GATE_PROFILE ;;
    *) echo "error: unknown NW_GATE_PROFILE: $NW_GATE_PROFILE" >&2; exit 2 ;;
esac
LEAN_SKIP_GROUPS=" mirror-build mirror-mutations mirror-app mirror-hosts adapter-snapshot "
LEAN_SMOKE_GROUPS=" gui gui-heavy "
LEAN_SKIP_LABELS=$'packaging: assemble Windows release\npreflight: Windows build contracts\nRust platform-core Windows release\nRust platform-core Linux release\nsource-tools Rust release-qualification contracts'
LEAN_SMOKE_LABELS=$'Rust UI-core pre-GUI source binding'
lean_skips() {
    local label=$1 group=${GATE_CURRENT:-}
    [[ "$NW_GATE_PROFILE" == lean ]] || return 1
    [[ "$LEAN_SKIP_GROUPS" != *" $group "* ]] || return 0
    if [[ "$LEAN_SMOKE_GROUPS" == *" $group "* ]]; then
        grep -qxF -- "$label" <<<"$LEAN_SMOKE_LABELS" && return 1
        return 0
    fi
    grep -qxF -- "$label" <<<"$LEAN_SKIP_LABELS" && return 0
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
    if [[ "${GATE_MODE:-}" == plan ]]; then
        [[ -n "${GATE_CURRENT:-}" && "$label" != *$'\t'* && "$label" != *$'\n'* ]] \
            || { echo "error: suite outside a gate group or unplannable label: $label" >&2; exit 2; }
        printf 'S\t%s\n' "$label" >> "$GATE_PLAN"
        return 0
    fi
    gate_live || return 0
    local started=$SECONDS status elapsed
    printf '\n==> %s\n' "$label"
    if "$@"; then
        status=0
    else
        status=$?
    fi
    elapsed=$((SECONDS - started))
    printf '%s\t%d\t%d\n' "$label" "$status" "$elapsed" >> "$TEST_TIMINGS_FILE"
    printf 'TIME: %s (%ds)\n' "$label" "$elapsed"
    if ((status == 0)); then
        printf 'PASS: %s\n' "$label"
    else
        printf 'FAIL: %s (exit %d)\n' "$label" "$status" >&2
        return "$status"
    fi
}

# One per-run scratch root owns every disposable target and tempfile, and dies with
# the run: unowned per-run temporary dirs once filled the disk. Deliberately reused
# caches (OBSERVER_WORK, UI_CORE_TARGET) keep their fixed paths.
# Never inside the checkout: the automation driver refuses in-repository targets.
HOST_TMPDIR="${TMPDIR-}"
RUN_SCRATCH_BASE="${TMPDIR:-/var/tmp}"
case "$(realpath -m -- "$RUN_SCRATCH_BASE")/" in
    "$(realpath -- "$ROOT")"/*) RUN_SCRATCH_BASE=/var/tmp ;;
esac
if [[ -z "${GATE_MODE:-}" ]]; then
RUN_SCRATCH="$(mktemp -d "$RUN_SCRATCH_BASE/narwhal-run-XXXXXX")"
# The default timings receipt goes with a passing run (its TIME lines are in the log); a
# failing run keeps it as evidence at the printed path. An explicit receipt is never removed.
DEFAULT_TIMINGS_FILE="$TEST_TIMINGS_FILE"
[[ -z "${NARWHAL_TEST_TIMINGS_FILE:-}" ]] || DEFAULT_TIMINGS_FILE=""
finish_run() {
    local status=$?
    rm -rf -- "$RUN_SCRATCH"
    ((status != 0)) || [[ -z "$DEFAULT_TIMINGS_FILE" ]] || rm -f -- "$DEFAULT_TIMINGS_FILE"
}
trap finish_run EXIT
else
    # Planner and group processes share the root their top-level run owns and removes.
    RUN_SCRATCH="$GATE_SCRATCH"
    [[ -d "$RUN_SCRATCH" ]] || { echo "error: gate scratch root missing: $RUN_SCRATCH" >&2; exit 2; }
fi
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
if [[ -z "${GATE_MODE:-}" ]]; then
mkdir "$RUN_SCRATCH/tmp"
export TMPDIR="$RUN_SCRATCH/tmp"
elif [[ "$GATE_MODE" == exec ]]; then
    # The runner's per-group directory: concurrent groups never share fixed tempfile
    # names, and the path is no longer than the serial one (Unix socket paths).
    [[ -d "$GATE_TMPDIR" ]] || { echo "error: gate group TMPDIR missing: $GATE_TMPDIR" >&2; exit 2; }
    export TMPDIR="$GATE_TMPDIR"
else
    mkdir -p "$RUN_SCRATCH/gp"
    export TMPDIR="$RUN_SCRATCH/gp"
fi
# Host suites place same-filesystem scratch under the ignored repository tmp/.
# Create it here: the geometry-core block that used to make it can be skipped.
mkdir -p "$ROOT/tmp"
# Owner data isolation: no suite may resolve the holder's real data directory, session log or
# save-shadow ledger. A launched test app otherwise rotates ~/.local/share/narwhal3d/logs/
# session.log under the holder's running session (a regression captured a test's output).
export NARWHAL3D_DATA_DIR="$RUN_SCRATCH/owner-isolation/data"
export NARWHAL3D_LOG_DIR="$RUN_SCRATCH/owner-isolation/logs"
export NARWHAL_RUN_TESTS_ISOLATED=1
mkdir -p "$NARWHAL3D_DATA_DIR" "$NARWHAL3D_LOG_DIR"
[[ -n "${GATE_MODE:-}" ]] || printf 'Run scratch: %s\n' "$RUN_SCRATCH"
# GUI drivers derive the shared GUI lock from ${NARWHAL_LOCK_DIR:-${TMPDIR:-/tmp}}. Pin
# that lock to the caller's directory, but keep their TMPDIR (and every Blender and test
# they launch) inside the run root: a shared caller TMPDIR once collected thousands
# of blender_*, session-log and settings directories that nothing removed.
host_tmpdir() {
    NARWHAL_LOCK_DIR="${NARWHAL_LOCK_DIR:-${HOST_TMPDIR:-/tmp}}" "$@"
}
# The parallel runner's children start from the caller's TMPDIR and environment.
caller_tmpdir() {
    if [[ -n "$HOST_TMPDIR" ]]; then
        TMPDIR="$HOST_TMPDIR" "$@"
    else
        env -u TMPDIR "$@"
    fi
}
# Wine prefixes created by suites must not register desktop file associations.
export WINEDLLOVERRIDES="${WINEDLLOVERRIDES:+$WINEDLLOVERRIDES;}winemenubuilder.exe=d"

# Opt-in (NARWHAL_GATE_LANES=N, N>1): independent groups run in N bounded parallel lanes
# (native runner; logs, PASS/FAIL/TIME lines and timing rows are emitted in this file's
# order; the first failure starts nothing new). Its children start from the caller's
# TMPDIR and environment. Unset or 1: the original single-process run below.
# NARWHAL_GATE_KEEP_GOING=1 (diagnosis only, never a qualifying run) keeps starting
# groups that do not wait on a failed one, to find every independent failure at once.
if [[ -z "$GATE_MODE" && "$GATE_LANES" != 1 ]]; then
    gate_status=0 gate_flags=()
    [[ "$GATE_KEEP_GOING" != 1 ]] || gate_flags+=(--keep-going)
    caller_tmpdir env PYTHONPATH="$GATE_ENTRY_PYTHONPATH" LD_LIBRARY_PATH="$GATE_ENTRY_LD_LIBRARY_PATH" \
        WINEDLLOVERRIDES="$GATE_ENTRY_WINEDLLOVERRIDES" scripts/source_tools.sh gate-run \
        --script "$ROOT/run_tests.sh" --scratch "$RUN_SCRATCH" --timings "$TEST_TIMINGS_FILE" \
        --lanes "$GATE_LANES" "${gate_flags[@]}" --history "${XDG_CACHE_HOME:-$HOME/.cache}/narwhal3d/gate-history.tsv" \
        || gate_status=$?
    if ((gate_status == 0)); then
        printf '\nAll public tests passed.\n'
    fi
    exit "$gate_status"
fi

gate_group packaging --uses heavy
run "packaging: fetch lock" scripts/source_tools.sh fetch-locked --self-check
run "packaging: assemble release" scripts/source_tools.sh linux-release self-check
run "packaging: assemble Windows release" scripts/source_tools.sh windows-release self-check
run "packaging: release package contracts" "$PYTHON" scripts/test_release_packages.py
run "packaging: native automation coverage" "$PYTHON" scripts/test_release_automation.py
run "packaging: application-core coverage" "$PYTHON" scripts/test_release_application_core.py
run "packaging: UI-core editor/popup coverage" env TMPDIR="${TMPDIR:-/var/tmp}" \
    "$PYTHON" scripts/test_release_ui_core.py
run "packaging: public-tree audit" scripts/source_tools.sh audit --self-check
run "Python retirement ledger" scripts/source_tools.sh python-retirement
run "public project organization" scripts/source_tools.sh project
# Cheap cross-platform/source contracts first: catch integration drift before
# expensive native mutation campaigns. Their later full-suite runs stay intact.
gate_group source-tools --after packaging
if [[ "$NW_GATE_PROFILE" == lean ]]; then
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
gate_group host-native --after packaging
run "packaging: bootstrap" scripts/bootstrap_dev_linux.sh --self-check
PRECLOSE_TEST_DIR="$RUN_SCRATCH/preclose"
mkdir -p "$PRECLOSE_TEST_DIR"
run "Rust preclose patcher compilation" rustc +1.95.0 --edition=2021 --test \
    blender_patches/apply_preclose.rs -o "$PRECLOSE_TEST_DIR/patcher"
run "Rust preclose patcher tests" "$PRECLOSE_TEST_DIR/patcher"
HOST_CORE_TEST_DIR="$PRECLOSE_TEST_DIR/host-core"
mkdir -p "$HOST_CORE_TEST_DIR"
run "Rust host-core format" cargo +1.95.0 fmt --manifest-path native/host_core/Cargo.toml --check
run "Rust host-core Clippy" cargo +1.95.0 clippy --manifest-path native/host_core/Cargo.toml --target-dir "$HOST_CORE_TEST_DIR/target" --all-targets --offline --locked -- -D warnings
run "Rust host-core contracts" cargo +1.95.0 test --manifest-path native/host_core/Cargo.toml --target-dir "$HOST_CORE_TEST_DIR/target" --offline --locked
run "Rust host-core static archive" cargo +1.95.0 build --manifest-path native/host_core/Cargo.toml --target-dir "$HOST_CORE_TEST_DIR/target" --target x86_64-unknown-linux-gnu --release --offline --locked
run "C host-core ABI witness compilation" cc -std=c11 -Wall -Wextra -Werror \
    -Inative/host_core/include native/host_core/tests/abi.c \
    "$HOST_CORE_TEST_DIR/target/x86_64-unknown-linux-gnu/release/libnarwhal_host_core.a" \
    -lpthread -ldl -lm -o "$HOST_CORE_TEST_DIR/c-abi"
run "C host-core ABI witness" "$HOST_CORE_TEST_DIR/c-abi"
run "Rust host-core patcher compilation" rustc +1.95.0 --edition=2024 --test \
    blender_patches/apply_host_core.rs -o "$HOST_CORE_TEST_DIR/patcher"
run "Rust host-core patcher tests" "$HOST_CORE_TEST_DIR/patcher"
run "Rust native-startup patcher compilation" rustc +1.95.0 --edition=2024 --test \
    blender_patches/apply_native_startup.rs -o "$HOST_CORE_TEST_DIR/startup-patcher"
run "Rust native-startup patcher tests" "$HOST_CORE_TEST_DIR/startup-patcher"
run "Rust native-painter patcher compilation" rustc +1.95.0 --edition=2024 --test \
    blender_patches/apply_native_painter.rs -o "$HOST_CORE_TEST_DIR/painter-patcher"
run "Rust native-painter patcher tests" "$HOST_CORE_TEST_DIR/painter-patcher"
run "Rust statusbar-height patcher compilation" rustc +1.95.0 --edition=2024 --test \
    blender_patches/apply_statusbar_height.rs -o "$HOST_CORE_TEST_DIR/statusbar-height-patcher"
run "Rust statusbar-height patcher tests" "$HOST_CORE_TEST_DIR/statusbar-height-patcher"
run "Rust window-overlay patcher compilation" rustc +1.95.0 --edition=2024 --test \
    blender_patches/apply_window_overlay.rs -o "$HOST_CORE_TEST_DIR/window-overlay-patcher"
run "Rust window-overlay patcher tests" "$HOST_CORE_TEST_DIR/window-overlay-patcher"
run "Rust host-core C++ witness compilation" rustc +1.95.0 --edition=2024 --test \
    native/host_core/host/tests.rs -o "$HOST_CORE_TEST_DIR/cpp-abi"
run "C++ host-core shim and real Rust ABI witness" "$HOST_CORE_TEST_DIR/cpp-abi"
run "Rust host-core actual-host harness compilation" rustc +1.95.0 --edition=2024 --test \
    native/host_core/host/actual_host.rs -o "$HOST_CORE_TEST_DIR/actual-host"
run "Rust host-core actual-host trace admission" "$HOST_CORE_TEST_DIR/actual-host" --skip actual_gui
if [[ -n "${NARWHAL_HOST_CORE_BLENDER:-}" ]]; then
    # The Rust supervisor takes the shared GUI lock and signals only its owned child.
    run "Native host-core owned GUI lifecycle" "$HOST_CORE_TEST_DIR/actual-host" --exact actual_gui --nocapture
    run "Native host-core owned GUI input" "$HOST_CORE_TEST_DIR/actual-host" --exact actual_gui_input --nocapture
    run "Native startup hook in the owned runtime" "$HOST_CORE_TEST_DIR/actual-host" --exact actual_gui_startup --nocapture
fi
run "Rust host-core native hooks harness compilation" rustc +1.95.0 --edition=2024 --test \
    native/host_core/host/actual_hooks.rs -o "$HOST_CORE_TEST_DIR/actual-hooks"
run "Rust host-core native hooks trace admission" "$HOST_CORE_TEST_DIR/actual-hooks"
if [[ -n "${NARWHAL_HOOKS_BLENDER:-}" ]]; then
    # Needs NARWHAL_HOOKS_RESOURCES, NARWHAL_UI_CORE_LIBRARY and a private display + bus.
    run "Native hooks (clipboard, region input, timers) in the owned runtime" \
        "$HOST_CORE_TEST_DIR/actual-hooks" --ignored --exact actual_runtime_hooks --nocapture
fi
HOST_SDK_TEST_DIR="$PRECLOSE_TEST_DIR/host-sdk"
mkdir -p "$HOST_SDK_TEST_DIR"
run "Rust host-sdk format" cargo +1.95.0 fmt --manifest-path native/host_sdk/Cargo.toml --check
run "Rust host-sdk Clippy" cargo +1.95.0 clippy --manifest-path native/host_sdk/Cargo.toml --target-dir "$HOST_SDK_TEST_DIR/target" --all-targets --offline --locked -- -D warnings
run "Rust host-sdk conformance" cargo +1.95.0 test --manifest-path native/host_sdk/Cargo.toml --target-dir "$HOST_SDK_TEST_DIR/target" --offline --locked
run "Rust host-sdk minimal example" cargo +1.95.0 run --manifest-path native/host_sdk/Cargo.toml --target-dir "$HOST_SDK_TEST_DIR/target" --example minimal_extension --offline --locked
DETMATH_TEST_DIR="$PRECLOSE_TEST_DIR/detmath"
mkdir -p "$DETMATH_TEST_DIR"
run "Rust detmath format" cargo +1.95.0 fmt --manifest-path native/detmath/Cargo.toml --check
run "Rust detmath Clippy" cargo +1.95.0 clippy --manifest-path native/detmath/Cargo.toml --target-dir "$DETMATH_TEST_DIR/target" --all-targets --offline --locked -- -D warnings
run "Rust detmath correct rounding and lint scanner" cargo +1.95.0 test --release --manifest-path native/detmath/Cargo.toml --target-dir "$DETMATH_TEST_DIR/target" --offline --locked
COMMAND_CORE_TEST_DIR="$PRECLOSE_TEST_DIR/command-core"
mkdir -p "$COMMAND_CORE_TEST_DIR"
run "Rust command-core format" cargo +1.95.0 fmt --manifest-path native/command_core/Cargo.toml --check
run "Rust command-core Clippy" cargo +1.95.0 clippy --manifest-path native/command_core/Cargo.toml --target-dir "$COMMAND_CORE_TEST_DIR/target" --all-targets --offline --locked -- -D warnings
run "Rust command-core session contracts" cargo +1.95.0 test --manifest-path native/command_core/Cargo.toml --target-dir "$COMMAND_CORE_TEST_DIR/target" --offline --locked
run "Rust command-core static archive" cargo +1.95.0 build --manifest-path native/command_core/Cargo.toml --target-dir "$COMMAND_CORE_TEST_DIR/target" --target x86_64-unknown-linux-gnu --release --offline --locked
run "C command-core ABI witness compilation" cc -std=c11 -Wall -Wextra -Werror \
    -Inative/command_core/include native/command_core/tests/abi.c \
    "$COMMAND_CORE_TEST_DIR/target/x86_64-unknown-linux-gnu/release/libnarwhal_command_core.a" \
    -lpthread -ldl -lm -o "$COMMAND_CORE_TEST_DIR/c-abi"
run "C command-core ABI witness" "$COMMAND_CORE_TEST_DIR/c-abi"

if [[ -n "${NARWHAL_BLENDER_SOURCE:-}" ]]; then
    run "Rust actual native preclose contract compilation" rustc +1.95.0 --edition=2021 --test \
        spike/test_preclose.rs -o "$PRECLOSE_TEST_DIR/native-contract"
    run "Native preclose default/approval and mutation contracts" env \
        NARWHAL_SHUTDOWN_ARTIFACTS="$PRECLOSE_TEST_DIR/native-results" "$PRECLOSE_TEST_DIR/native-contract"
fi

# Required parsers and document sessions must be ready before UI caller imports.
command -v cargo >/dev/null 2>&1 || { printf 'ERROR: required native source compiler unavailable\n' >&2; exit 2; }
gate_group library-pure --after packaging,geometry-build
run "Rust library-core format" cargo +1.95.0 fmt --manifest-path native/library_core/Cargo.toml --check
run "Rust library-core Clippy" cargo +1.95.0 clippy --manifest-path native/library_core/Cargo.toml --all-targets --offline --locked -- -D warnings
run "Rust library-core tests" cargo +1.95.0 test --manifest-path native/library_core/Cargo.toml --offline --locked
run "Rust library-core build" cargo +1.95.0 build --release --manifest-path native/library_core/Cargo.toml --offline --locked
export NARWHAL_LIBRARY_CORE="$ROOT/native/library_core/target/release/narwhal-library-core"
run "Rust pure-core source gate" scripts/source_tools.sh pure-gate
PURE_CORE="$ROOT/native/pure_core/target/x86_64-unknown-linux-gnu/release/libnarwhal_pure_core.so"
export NARWHAL_PURE_CORE="$PURE_CORE"
gate_group app-core --after packaging --uses heavy
run "Rust application-core source gate" scripts/source_tools.sh app-gate --stage-dev
# Also after automation-driver-build, which needs the heavy lock idle: a long shared hold
# must not delay it. Each mutation mode builds in its own target, so the slices overlap.
gate_group registry-mutations --after app-core,observer,ui-core,automation-driver-build --uses heavy:shared
run "Rust object-registry compiled mutations" scripts/source_tools.sh registry-mutations
run "Rust observation decoder mutations" scripts/source_tools.sh registry-mutations --observation
gate_group registry-mutations-2 --after app-core,observer,ui-core,automation-driver-build --uses heavy:shared
run "Rust witnessed-registry mutations" scripts/source_tools.sh registry-mutations --witness
run "Rust live-registry mutations" scripts/source_tools.sh registry-mutations --live
run "Rust shared-witness mutations" scripts/source_tools.sh registry-mutations --sharing
export NARWHAL_APPLICATION_CORE="$ROOT/artifacts/application-core/linux-x86_64/libnarwhal_application_core.so"
export NARWHAL_HISTORY_CORE="$NARWHAL_APPLICATION_CORE"
gate_group observer-gate --after app-core --uses heavy
run "document observer tooling contracts (Rust)" cargo +1.95.0 test --locked --offline --jobs 2 \
    --manifest-path native/document_observer/tests/Cargo.toml --target-dir "$RUN_SCRATCH/compact-tools"
run "compact observer qualification tools" cargo +1.95.0 build --locked --offline --jobs 2 \
    --manifest-path native/document_observer/tests/Cargo.toml --target-dir "$RUN_SCRATCH/compact-tools"
run "document observer lifetime admission" "$PYTHON" native/document_observer/test_master_lifetime_admission.py
run "document observer source gate" "$RUN_SCRATCH/compact-tools/debug/observer-gate" --root "$ROOT" --stage-dev --mutations
# The ordinary gate above replaces the staged receipt WITHOUT lifetime proof. Re-qualify the
# freshly staged pair (observed RED/GREEN runs, then production admission) before any lifetime suite.
gate_group observer --after observer-gate,library-pure,geometry-build --uses heavy
OBSERVER_DIR="$ROOT/artifacts/document-observer/linux-x86_64"
OBSERVER_INCLUDE="${NARWHAL_PYTHON_INCLUDE:-$ROOT/tools/cpython-3.13-include/python3.13}"
[[ -f "$OBSERVER_INCLUDE/Python.h" ]] || OBSERVER_INCLUDE="$ROOT/tools/blender-src/lib/linux_x64/python/include/python3.13"
OBSERVER_WORK="${NARWHAL_OBSERVER_WORK:-/var/tmp/nw-document-observer}"
OBSERVER_TARGET="${NARWHAL_OBSERVER_PROBE_TARGET:-$OBSERVER_WORK/target}"
run "compact observer actual-host large fixture, provider and rollback mutations" \
    "$RUN_SCRATCH/compact-tools/debug/qualify" "$ROOT" "$PYTHON" "$OBSERVER_WORK" "$OBSERVER_INCLUDE" \
    "$NARWHAL_APPLICATION_CORE" "$RUN_SCRATCH/compact-observer" "$OBSERVER_TARGET/debug/examples/observation_check"
run "document observer lifetime qualification" "$RUN_SCRATCH/compact-tools/debug/observer-qualify-lifetime" \
    --root "$ROOT" --receipt "$OBSERVER_DIR/build.json" --library "$OBSERVER_DIR/_narwhal_document_observer.so" \
    --python "$PYTHON" --python-include "$OBSERVER_INCLUDE" --core "$NARWHAL_APPLICATION_CORE" \
    --rust-check "$OBSERVER_TARGET/debug/examples/observation_check" \
    --output "$OBSERVER_WORK/lifetime-qualification-$$" --stage-dev
# Lifetime suites run only against the proof-bearing pair; a receipt without proof is refused, never skipped.
run "document observer lifetime proof present" "$PYTHON" -c \
    'import json,sys; sys.exit(0 if "master_lifetime" in json.load(open(sys.argv[1])) else 1)' "$OBSERVER_DIR/build.json"
run "document observer native master lifetime" "$PYTHON" native/document_observer/test_master_lifetime.py
run "document observer product master lifetime" "$PYTHON" native/document_observer/test_master_lifetime_product.py
# #234 native document adapter: Linux development only, OFF by default, never staged into
# releases. Built per run against the pinned observer sources; fault builds are qualification-only.
ADAPTER_BUILD="$RUN_SCRATCH/document-adapter"
gate_group adapter-build --after observer
run "document adapter build" native/document_adapter/build.sh --out "$ADAPTER_BUILD/build"
for fault in after_insert at_publish compensation; do
    run "document adapter fault build: $fault" native/document_adapter/build.sh --fault "$fault" \
        --out "$ADAPTER_BUILD/build-$fault"
done
gate_group adapter-tests --after adapter-build
run "document adapter contracts (claim, create, delete, modes, move, copy, rotate, scale, mirror, compensation)" "$PYTHON" -B \
    native/document_adapter/test_adapter.py --library "$ADAPTER_BUILD/build/_narwhal_document_adapter.so" \
    --core "$NARWHAL_APPLICATION_CORE" --observer "$OBSERVER_DIR/_narwhal_document_observer.so" \
    --fault-library "$ADAPTER_BUILD/build-after_insert/_narwhal_document_adapter.so" \
    --fault-library "$ADAPTER_BUILD/build-at_publish/_narwhal_document_adapter.so" \
    --fault-library "$ADAPTER_BUILD/build-compensation/_narwhal_document_adapter.so"
run "document adapter compiled mutations" native/document_adapter/mutate.sh \
    --core "$NARWHAL_APPLICATION_CORE" --python "$PYTHON" --work "$ADAPTER_BUILD/mutants"

gate_group ui-core --after app-core,library-pure,geometry-build --uses heavy
# UI core source qualification (no deployment).
UI_CORE_READY=0
UI_CORE_TARGET="${NARWHAL_UI_CORE_GATE_TARGET:-/var/tmp/nwug/target}"
UI_CORE_LIBRARY="$UI_CORE_TARGET/release/libnarwhal_ui_core.so"
if [[ -d "$ROOT/native/ui_core" ]] && command -v cargo >/dev/null 2>&1; then
    run "Rust UI-core source gate" scripts/source_tools.sh ui-gate --target-dir "$UI_CORE_TARGET"
    # All later host/Blender callers require this same source-qualified core.
    export NARWHAL_UI_CORE_LIBRARY="$UI_CORE_LIBRARY"
    # Dependents need only the source-qualified library above; its behaviour suites run
    # in their own group so one failing suite cannot block every later group (KEEP_GOING).
    gate_group ui-core-tests --after ui-core --uses heavy
    for suite in editor popup_failure; do
        run "Rust UI-core $suite" env NARWHAL_UI_CORE_LIBRARY="$UI_CORE_LIBRARY" \
            "$PYTHON" -B "spike/test_ui_core_$suite.py"
    done
    run "Rust UI-core view-cube cell mutation (red/green)" cargo +1.95.0 test \
        --manifest-path native/ui_core/Cargo.toml --test view_cube_cell_mutations \
        --locked --offline -- --ignored --nocapture
    run "Rust UI-core post-test source binding" scripts/source_tools.sh ui-gate --library "$UI_CORE_LIBRARY"
    UI_CORE_READY=1
else
    printf '\nERROR: required UI-core source/compiler unavailable; source NOT qualified\n' >&2
    exit 2
fi
# End UI core source qualification.

# Separate transcript qualification preserves the three editor/popup GUI registrations.
for suite in model consumers; do
    run "Rust transcript $suite" "$PYTHON" -B "spike/test_ui_transcript_$suite.py"
done
run "Rust UI authored content and registry equivalence" cargo +1.95.0 test \
    --manifest-path native/ui_core/Cargo.toml --target-dir "$UI_CORE_TARGET" --locked --offline \
    --test content13_host -- --ignored --nocapture
run "Rust UI content producer mutations" cargo +1.95.0 test \
    --manifest-path native/ui_core/Cargo.toml --target-dir "$UI_CORE_TARGET" --locked --offline \
    --test content13_mutations -- --ignored --nocapture
UI_PAINT_WGPU_TARGET="$RUN_SCRATCH/ui-paint-wgpu"
run "Rust UI wgpu painter format" cargo +1.95.0 fmt --manifest-path native/ui_paint_wgpu/Cargo.toml --check
run "Rust UI wgpu painter Clippy" cargo +1.95.0 clippy --manifest-path native/ui_paint_wgpu/Cargo.toml \
    --target-dir "$UI_PAINT_WGPU_TARGET" --all-targets --offline --locked -- -D warnings
run "Rust UI wgpu painter ops and golden (offscreen)" cargo +1.95.0 test \
    --manifest-path native/ui_paint_wgpu/Cargo.toml --target-dir "$UI_PAINT_WGPU_TARGET" --offline --locked
gate_group selection --after ui-core,observer
run "Rust selection-core tests (static, random, registration)" cargo +1.95.0 test \
    --manifest-path native/selection_core/Cargo.toml --locked --offline --jobs 2 \
    --test selection26_static --test selection26_random --test selection26_registration
run "Rust selection-core unit and osnap retirement tests" cargo +1.95.0 test \
    --manifest-path native/selection_core/Cargo.toml --locked --offline --jobs 2 \
    --lib --test osnap_retirement

# These Blender callers can construct editors and document history during import.
SELECTION_CORE="$ROOT/artifacts/selection-core/linux-x86_64/libnarwhal_selection_core.so"
if [[ -f "$SELECTION_CORE" ]]; then
    run "Rust selection-core artifact verification" scripts/source_tools.sh \
        selection-core verify artifacts/selection-core
else
    gate_note '\nSKIP: Rust selection-core runtime checks (no local artifact)\n'
fi

if command -v cargo >/dev/null 2>&1; then
    # Fixed source target: neither a stale staged product binary nor a private build cache.
    AUTOMATION_TARGET="$ROOT/native/automation_core/target"
    AUTOMATION_SERVER="$AUTOMATION_TARGET/debug/narwhal-automation"
    AUTOMATION_LIBRARY="$AUTOMATION_TARGET/debug/libnarwhal_automation.so"
    gate_group automation-core --after ui-core,observer
    run "Rust automation-core tests" timeout --kill-after=5s 180s cargo +1.95.0 test \
        --manifest-path native/automation_core/Cargo.toml --target-dir "$AUTOMATION_TARGET" \
        --locked --offline --jobs "${CARGO_BUILD_JOBS:-2}"
    run "Rust automation-core build" timeout --kill-after=5s 180s cargo +1.95.0 build \
        --manifest-path native/automation_core/Cargo.toml --target-dir "$AUTOMATION_TARGET" \
        --locked --offline --jobs "${CARGO_BUILD_JOBS:-2}"
    # Stage the fresh planner/server binary at the fixed artifact location the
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
    if [[ -n "${NARWHAL_AUTOMATION_PUMP_BLENDER:-}" ]]; then
        # A7 owned GUI (takes the shared GUI lock): needs a runtime built with the host-core
        # service export and the automation library from this source staged where the app loads it.
        run "Native automation servicing on the host-core pump (owned GUI)" cargo +1.95.0 test \
            --manifest-path native/automation_core/Cargo.toml --target-dir "$AUTOMATION_TARGET" \
            --locked --offline --test native_pump_actual -- --ignored --nocapture
    fi
    run "AI native conversation workflow" "$PYTHON" spike/test_ai_workflow.py --library "$AUTOMATION_LIBRARY"
    run "AI native HTTP physical cancellation + mutations" "$PYTHON" spike/test_ai_http_cancel_native.py --library "$AUTOMATION_LIBRARY" --mutations
    run "AI Responses normalization and replay" "$PYTHON" spike/test_ai_responses.py --library "$AUTOMATION_LIBRARY"
    run "AI bounded organic control-net variation (in-app and MCP)" "$PYTHON" spike/test_ai_organic_control_net.py --library "$AUTOMATION_LIBRARY"
    # The driver owns the shared heavy lock; never wrap these calls in another flock.
    AUTOMATION_DRIVER_TARGET="$RUN_SCRATCH/automation-driver"
    mkdir -p "$AUTOMATION_DRIVER_TARGET"
    gate_group automation-driver-build --after automation-core --uses heavy
    run "Rust automation test-driver format" cargo +1.95.0 fmt \
        --manifest-path native/automation_test_driver/Cargo.toml --check
    run "Rust automation test-driver Clippy" cargo +1.95.0 clippy \
        --manifest-path native/automation_test_driver/Cargo.toml --target-dir "$AUTOMATION_DRIVER_TARGET" \
        --all-targets --locked --offline -j 1 -- -D warnings
    run "Rust automation test-driver tests and source registration" cargo +1.95.0 test \
        --manifest-path native/automation_test_driver/Cargo.toml --target-dir "$AUTOMATION_DRIVER_TARGET" \
        --locked --offline -j 1
    run "Rust automation test-driver build" cargo +1.95.0 build \
        --manifest-path native/automation_test_driver/Cargo.toml --target-dir "$AUTOMATION_DRIVER_TARGET" \
        --locked --offline -j 1
    # Each driver run builds and mutates in its own run directory; only v6-v8 share the
    # fixture target, in that order.
    for suite in box plan v4 v6 v7 v8; do
        if [[ "$suite" == box ]]; then
            gate_group automation-drivers --after automation-driver-build --uses heavy:shared
        elif [[ "$suite" == v4 ]]; then
            gate_group automation-driver-v4 --after automation-driver-build --uses heavy:shared
        elif [[ "$suite" == v6 ]]; then
            gate_group automation-driver-fixture --after automation-driver-build --uses heavy:shared
        fi
        run "Rust automation mutation driver: $suite" \
            "$AUTOMATION_DRIVER_TARGET/debug/automation-test-driver" --suite "$suite" --mutations \
            --target-dir "$AUTOMATION_DRIVER_TARGET/runs" --python "$PYTHON"
    done
else
    gate_note '\nSKIP: Rust automation source/protocol/live checks (cargo is unavailable)\n'
fi

if command -v cargo >/dev/null 2>&1; then
    gate_group welcome --after packaging
    run "Rust native startup entry" cargo +1.95.0 test \
        --manifest-path native/startup/Cargo.toml --locked --offline
    run "Rust app settings/data paths" cargo +1.95.0 test \
        --manifest-path native/app_paths/Cargo.toml --locked --offline
    run "Rust welcome window" cargo +1.95.0 test \
        --manifest-path native/welcome/Cargo.toml --locked --offline
    run "Rust welcome entry build" cargo +1.95.0 build --release \
        --manifest-path native/welcome/Cargo.toml --locked --offline
    run "Rust portable installer" cargo +1.95.0 test \
        --manifest-path packaging/windows/portable/Cargo.toml --locked --offline
else
    gate_note '\nSKIP: Rust welcome-window checks (cargo is unavailable)\n'
fi

if command -v cargo >/dev/null 2>&1; then

    # The one kernel: pinned OCCT plus the occt_patches series (scripts/build_patched_occt.sh).
    OCCT_SOURCE="$ROOT/tools/occt-patched/src"
    OCCT_LIBS="$ROOT/tools/occt-patched/lib"
    if [[ -d "$OCCT_SOURCE/src" && -d "$OCCT_LIBS" ]]; then
        gate_group geometry-build --after packaging --uses repo-tmp
        run "Rust geometry-core required source closure" "$PYTHON" -B -c \
            "import sys; from pathlib import Path; sys.path.insert(0, \"scripts\"); from build_linux_native import geometry_source_inventory; print(geometry_source_inventory(Path.cwd()))"
        run "Rust geometry-core format" cargo +1.95.0 fmt --manifest-path native/geometry_core/Cargo.toml --check
        mkdir -p "$ROOT/tmp"
        GEOMETRY_BUILD_TEST="$ROOT/tmp/geometry-core-build-tests-$$"
        run "Rust geometry-core build-script tests" rustc +1.95.0 --edition=2021 --test \
            native/geometry_core/build.rs -o "$GEOMETRY_BUILD_TEST"
        run "Rust geometry-core build-script test binary" "$GEOMETRY_BUILD_TEST"
        rm -f "$GEOMETRY_BUILD_TEST"
        run "Rust geometry-core Clippy" env NARWHAL_OCCT_SOURCE_DIR="$OCCT_SOURCE" \
            NARWHAL_OCCT_LIB_DIR="$OCCT_LIBS" LD_LIBRARY_PATH="$OCCT_LIBS" \
            cargo +1.95.0 clippy --manifest-path native/geometry_core/Cargo.toml --all-targets -- -D warnings
        run "Rust geometry-core tests" env NARWHAL_OCCT_SOURCE_DIR="$OCCT_SOURCE" \
            NARWHAL_OCCT_LIB_DIR="$OCCT_LIBS" LD_LIBRARY_PATH="$OCCT_LIBS" \
            cargo +1.95.0 test --manifest-path native/geometry_core/Cargo.toml
        run "Rust geometry-core release" env NARWHAL_OCCT_SOURCE_DIR="$OCCT_SOURCE" \
            NARWHAL_OCCT_LIB_DIR="$OCCT_LIBS" LD_LIBRARY_PATH="$OCCT_LIBS" \
            cargo +1.95.0 build --release --features test-fixtures --manifest-path native/geometry_core/Cargo.toml
        # geometry_core's RUNPATH is $ORIGIN/occt: every loader of the test library finds the patched kernel.
        ln -sfn "$OCCT_LIBS" "$ROOT/native/geometry_core/target/release/occt"
        run "OCCT patch series applies" scripts/source_tools.sh occt-patches check --source "$ROOT/vendor/occt-src"
        gate_group geometry-suites --after geometry-build,ui-core,observer --uses repo-tmp
        run "Rust native host document model (one Undo history, .3dm/.narwhal round trip, OCCT masters, display decode)" \
            env NARWHAL_HOSTDOC_REQUIRE_OPENNURBS=1 NARWHAL_HOSTDOC_REQUIRE_GEOMETRY_CORE=1 \
            NARWHAL_OPENNURBS_TREE="$OBSERVER_WORK/rhino3dm-8.35.0" NARWHAL_OPENNURBS_BUILD="$OBSERVER_WORK/on-observe-pic" \
            NARWHAL_GEOMETRY_CORE_DIR="$ROOT/native/geometry_core/target/release" LD_LIBRARY_PATH="$OCCT_LIBS" \
            cargo +1.95.0 test --manifest-path native/host_document/Cargo.toml --locked --offline --jobs 2
        # The host links host_document, which links geometry_core: it runs after that build.
        run "Rust native host prototype (openNURBS read, chrome, viewports, authoritative document, offscreen pixels)" \
            env NARWHAL_HOST_REQUIRE_OPENNURBS=1 NARWHAL_HOSTDOC_REQUIRE_GEOMETRY_CORE=1 \
            NARWHAL_OPENNURBS_TREE="$OBSERVER_WORK/rhino3dm-8.35.0" NARWHAL_OPENNURBS_BUILD="$OBSERVER_WORK/on-observe-pic" \
            NARWHAL_GEOMETRY_CORE_DIR="$ROOT/native/geometry_core/target/release" LD_LIBRARY_PATH="$OCCT_LIBS:$ROOT/native/geometry_core/target/release" \
            cargo +1.95.0 test --manifest-path native/narwhal_host/Cargo.toml --locked --offline --jobs 2
        # The exact host (OCCT solids, Cap/tapered extrusion through the converter
        # supervisor) is cfg(feature = "exact"); without this step those tests never run.
        run "native converter supervisor build (for the exact host)" cargo +1.95.0 build --release --locked \
            --manifest-path native/converter_supervisor/Cargo.toml
        run "Rust native host exact (OCCT solids, recipes, supervised Cap/taper)" \
            env NARWHAL_HOST_REQUIRE_OPENNURBS=1 NARWHAL_HOSTDOC_REQUIRE_GEOMETRY_CORE=1 \
            NARWHAL_OPENNURBS_TREE="$OBSERVER_WORK/rhino3dm-8.35.0" NARWHAL_OPENNURBS_BUILD="$OBSERVER_WORK/on-observe-pic" \
            NARWHAL_GEOMETRY_CORE_DIR="$ROOT/native/geometry_core/target/release" \
            NARWHAL_GEOMETRY_CORE_LIBRARY="$ROOT/native/geometry_core/target/release/libnarwhal_geometry_core.so" \
            NARWHAL_OCCT_INCLUDE_DIR="$(ls -td "$ROOT"/native/geometry_core/target/release/build/narwhal-geometry-core-*/out/occt-include 2>/dev/null | head -1)" \
            NARWHAL_OCCT_LIB_DIR="$OCCT_LIBS" \
            NARWHAL_CONVERTER_SUPERVISOR="$ROOT/native/converter_supervisor/target/release/narwhal-converter-supervisor" \
            LD_LIBRARY_PATH="$OCCT_LIBS:$ROOT/native/geometry_core/target/release" \
            cargo +1.95.0 test --manifest-path native/narwhal_host/Cargo.toml --features exact --locked --offline --jobs 2
        run "Rust native host AI/MCP service (MCP tool calls end to end on a headless document, refusals)" \
            env NARWHAL_HOSTDOC_REQUIRE_OPENNURBS=1 NARWHAL_HOSTDOC_REQUIRE_GEOMETRY_CORE=1 \
            NARWHAL_OPENNURBS_TREE="$OBSERVER_WORK/rhino3dm-8.35.0" NARWHAL_OPENNURBS_BUILD="$OBSERVER_WORK/on-observe-pic" \
            NARWHAL_GEOMETRY_CORE_DIR="$ROOT/native/geometry_core/target/release" LD_LIBRARY_PATH="$OCCT_LIBS:$ROOT/native/geometry_core/target/release" \
            cargo +1.95.0 test --manifest-path native/host_automation/Cargo.toml --locked --offline --jobs 2
        run "Rust application-core real-kernel STEP export job" env \
            NARWHAL_GEOMETRY_CORE="$ROOT/native/geometry_core/target/release/libnarwhal_geometry_core.so" \
            LD_LIBRARY_PATH="$OCCT_LIBS" cargo +1.95.0 test --manifest-path native/application_core/Cargo.toml \
            --target-dir "$PRECLOSE_TEST_DIR/application-step" --offline --locked \
            --test step_export_job -- --ignored
        run "Rust geometry-core exact Join SDK admission" env \
            NARWHAL_GEOMETRY_CORE="$ROOT/native/geometry_core/target/release/libnarwhal_geometry_core.so" \
            LD_LIBRARY_PATH="$OCCT_LIBS" "$PYTHON" -B -c \
            "import sys,json; sys.path.insert(0, \"spike\"); from test_join_surfaces import run_admission_probe; print(json.dumps(run_admission_probe()))"
        run "Rust geometry-core exact Cap SDK admission" env \
            NARWHAL_GEOMETRY_CORE="$ROOT/native/geometry_core/target/release/libnarwhal_geometry_core.so" \
            LD_LIBRARY_PATH="$OCCT_LIBS" "$PYTHON" -B -c \
            "import sys; sys.path.insert(0, \"spike\"); from test_cap_surfaces import run_admission_probe; assert run_admission_probe()"
        run "Rust geometry-core smooth six-edge cap (reference parity)" env \
            NARWHAL_OCCT_SOURCE_DIR="$OCCT_SOURCE" NARWHAL_OCCT_LIB_DIR="$OCCT_LIBS" \
            LD_LIBRARY_PATH="$OCCT_LIBS" cargo +1.95.0 test --release --locked --offline \
            --manifest-path native/geometry_core/Cargo.toml --lib -- --ignored --exact \
            cap_edit_tests::bug108_lifting_a_six_edge_cap_corner_gives_the_reference_smooth_cap
        run "Rust geometry-core sequential six-edge cap edits" env \
            NARWHAL_OCCT_SOURCE_DIR="$OCCT_SOURCE" NARWHAL_OCCT_LIB_DIR="$OCCT_LIBS" \
            LD_LIBRARY_PATH="$OCCT_LIBS" cargo +1.95.0 test --release --locked --offline \
            --manifest-path native/geometry_core/Cargo.toml --lib -- --ignored --exact \
            cap_edit_tests::bug109_sequential_six_edge_cap_edits_stay_smooth_exact_and_fast
        gate_group movability --after geometry-build,ui-core,observer --uses solo
        run "Rust geometry-core multi-arc extrusion movability matrix" env \
            NARWHAL_OCCT_SOURCE_DIR="$OCCT_SOURCE" NARWHAL_OCCT_LIB_DIR="$OCCT_LIBS" \
            LD_LIBRARY_PATH="$OCCT_LIBS" cargo +1.95.0 test --release --locked --offline \
            --manifest-path native/geometry_core/Cargo.toml --lib -- --ignored --exact \
            movability_matrix_tests::bug110_multi_arc_extrusion_moves_every_part
        run "Rust geometry-core movability catalog (every solid, every part)" env \
            NARWHAL_OCCT_SOURCE_DIR="$OCCT_SOURCE" NARWHAL_OCCT_LIB_DIR="$OCCT_LIBS" \
            LD_LIBRARY_PATH="$OCCT_LIBS" cargo +1.95.0 test --release --locked --offline \
            --manifest-path native/geometry_core/Cargo.toml --lib -- --ignored --exact \
            movability_catalog_tests::catalog_every_solid_moves_every_part
        run "Rust geometry-core surface movability (every open surface, every part)" env \
            NARWHAL_OCCT_SOURCE_DIR="$OCCT_SOURCE" NARWHAL_OCCT_LIB_DIR="$OCCT_LIBS" \
            LD_LIBRARY_PATH="$OCCT_LIBS" cargo +1.95.0 test --release --locked --offline \
            --manifest-path native/geometry_core/Cargo.toml --lib -- --ignored \
            movability_catalog_tests::surface_
        # Platform suites execute the Rust launch planner through
        # scripts/narwhal_mcp.py, so automation-core must build and stage
        # artifacts/automation/linux-x86_64/narwhal-automation first.
        gate_group platform --after packaging,automation-core
        run "Rust platform-core format" cargo +1.95.0 fmt --manifest-path native/platform_core/Cargo.toml --check
        run "Rust platform-core Clippy" cargo +1.95.0 clippy \
            --manifest-path native/platform_core/Cargo.toml --all-targets -- -D warnings
        run "Rust platform-core tests" cargo +1.95.0 test --manifest-path native/platform_core/Cargo.toml
        run "Rust platform-host format" cargo +1.95.0 fmt --manifest-path native/platform_host/Cargo.toml --check
        run "Rust platform-host Clippy" cargo +1.95.0 clippy \
            --manifest-path native/platform_host/Cargo.toml --all-targets --locked --offline -- -D warnings
        run "Rust platform-host tests" cargo +1.95.0 test \
            --manifest-path native/platform_host/Cargo.toml --locked --offline
        run "Rust platform-core dialog qualification contracts" cargo +1.95.0 test \
            --manifest-path native/platform_core/Cargo.toml --example qualify_windows_dialogs --locked --offline
        run "Rust platform-core Linux release" cargo +1.95.0 build --release \
            --manifest-path native/platform_core/Cargo.toml
        run "Rust platform-core Windows release" cargo +1.95.0 build --release \
            --target x86_64-pc-windows-gnu --manifest-path native/platform_core/Cargo.toml
    else
        gate_note '\nSKIP: Rust geometry-core gate (pinned OCCT source/runtime unavailable)\n'
    fi
else
    gate_note '\nSKIP: Rust source gates (cargo is unavailable)\n'
fi

# The Blender host Python suites (PURE_SUITES, BLENDER_SUITES) were deleted with the
# Blender host; the AI Python that remains is reference only and is not run.

gate_group native-products --after packaging
run "native CDR core build" cargo +1.95.0 build --release --locked \
    --manifest-path native/cdr_core/Cargo.toml
run "native CDR multiversion build" cargo +1.95.0 build --release --locked \
    --manifest-path native/cdr_multiversion/Cargo.toml
run "native PDF Picture format" cargo +1.95.0 fmt --manifest-path native/picture_pdf/Cargo.toml --check
run "native PDF Picture Clippy" cargo +1.95.0 clippy --locked --offline \
    --all-targets --manifest-path native/picture_pdf/Cargo.toml -- -D warnings
run "native PDF Picture build" cargo +1.95.0 build --release --locked \
    --manifest-path native/picture_pdf/Cargo.toml
run "native PDF Picture tests" cargo +1.95.0 test --locked \
    --manifest-path native/picture_pdf/Cargo.toml
run "native converter supervisor build" cargo +1.95.0 build --release --locked \
    --manifest-path native/converter_supervisor/Cargo.toml
run "native converter supervisor tests" cargo +1.95.0 test --release --locked \
    --manifest-path native/converter_supervisor/Cargo.toml
export NARWHAL_CDR_CORE="$ROOT/native/cdr_core/target/release/libnarwhal_cdr_core.so"
export NARWHAL_CDR_MULTIVERSION="$ROOT/native/cdr_multiversion/target/release/narwhal-cdr-multiversion"
export NARWHAL_CONVERTER_SUPERVISOR="$ROOT/native/converter_supervisor/target/release/narwhal-converter-supervisor"

# Fail on a stale/missing surfacing capability, rather than passing with native cases skipped.
gate_group document-core --after native-products,ui-core,observer,welcome
run "native document core build" cargo +1.95.0 build --release --locked \
    --manifest-path native/document_core/Cargo.toml
run "native document core and file previews (Rust)" env \
    NARWHAL_WELCOME_BIN="$ROOT/native/welcome/target/release/narwhal-welcome" \
    cargo +1.95.0 test --locked --offline --manifest-path native/document_core/Cargo.toml
DOCUMENT_CORE="$ROOT/native/document_core/target/release/narwhal-document-core"
# Stage-1/3 native document mirror (#234 plan): Linux development only, OFF by default,
# never staged into releases. rhino3dm stays the document authority.
MIRROR_WORK="$RUN_SCRATCH/document-mirror"
# The mirror reads document state only through the Narwhal-patched rhino3dm's read-only
# snapshot entry point (rhino3dm_patches/): build it reproducibly, then qualify against it.
RHINO3DM_BUILD="$RUN_SCRATCH/rhino3dm"
gate_group mirror-build --after document-core
run "Narwhal rhino3dm build (document snapshot patch)" env NARWHAL_RHINO3DM_SDIST="$OBSERVER_WORK/rhino3dm-8.35.0.tar.gz" \
    rhino3dm_patches/build_rhino3dm.sh \
    --keep-build --out "$RHINO3DM_BUILD"
# The mirror admits only that snapshot SDK. The real installer verifies the build's pinned
# receipt, wheel, module hash, export and import location, then writes the selection marker,
# into a fresh disposable prefix (before mutate.sh rebuilds the tree); tools/ is never touched.
SNAPSHOT_SDK="$RUN_SCRATCH/snapshot-sdk"
run "Narwhal rhino3dm snapshot SDK install (disposable prefix)" cargo +1.95.0 run --offline --locked --quiet --jobs 2 \
    --manifest-path native/source_tools/Cargo.toml --target-dir "$ROOT/artifacts/snapshot-provenance-target" \
    --bin snapshot-package -- install "$RHINO3DM_BUILD" "$SNAPSHOT_SDK" "$PYTHON"
run "document mirror policy (Rust)" cargo +1.95.0 test --manifest-path native/document_mirror/Cargo.toml \
    --target-dir "$MIRROR_WORK/target" --locked --offline --jobs 2
gate_group mirror-mutations --after mirror-build
run "document mirror compiled mutations, parity and receipt" env NARWHAL_MIRROR_WORK="$MIRROR_WORK" \
    native/document_mirror/mutate.sh --python "$PYTHON" --document-core "$DOCUMENT_CORE" \
    --observer "$OBSERVER_DIR/_narwhal_document_observer.so" --rhino3dm "$RHINO3DM_BUILD/site"
MIRROR_LIB="$MIRROR_WORK/mutants/clean/_narwhal_document_mirror.so"
run "rhino3dm snapshot patch compiled mutations" rhino3dm_patches/mutate.sh --tree-out "$RHINO3DM_BUILD" \
    --mirror "$MIRROR_LIB" --python "$PYTHON" --document-core "$DOCUMENT_CORE"
# Host suites run under that SDK in a disposable application copy (mutate_hooks.sh's source
# rule plus the staged automation product the app's group records need). Its observer pair is qualified against the SDK by the real qualifier
# and staged into the copy only; the checkout's stock-qualified pair stays for later suites.
MIRROR_APP="$RUN_SCRATCH/mirror-app"
gate_group mirror-app --after mirror-build,adapter-build --uses heavy:shared,repo-tmp
run "document mirror disposable application copy" rsync -a --exclude .git --exclude 'target/' --exclude /tools \
    --exclude /vendor --exclude /More_Data --include /artifacts/ --include '/artifacts/automation/***' \
    --exclude '/artifacts/*' --exclude __pycache__ "$ROOT/" "$MIRROR_APP/"
run "document observer qualification against the snapshot SDK (disposable copy)" env PYTHONPATH="$SNAPSHOT_SDK:$PYTHONPATH" \
    "$RUN_SCRATCH/compact-tools/debug/observer-qualify" --root "$MIRROR_APP" --sdist "$OBSERVER_WORK/rhino3dm-8.35.0.tar.gz" \
    --source-tree "$OBSERVER_WORK/rhino3dm-8.35.0" --pic-build "$OBSERVER_WORK/on-observe-pic" --python "$PYTHON" \
    --python-include "$OBSERVER_INCLUDE" --rust-check "$OBSERVER_TARGET/debug/examples/observation_check" \
    --core "$NARWHAL_APPLICATION_CORE" --output-root "$MIRROR_WORK/observer-qualification" --mutations --stage-dev
SNAPSHOT_OBSERVER="$MIRROR_APP/artifacts/document-observer/linux-x86_64"
# Qualifier mutants that bind the proof to stock at each SDK-selection site are identities on
# the stock path; against the ordinary snapshot pair each must be refused at its own site.
run "document observer lifetime qualifier snapshot-SDK mutations (disposable copy)" \
    env PYTHONPATH="$SNAPSHOT_SDK:$PYTHONPATH" "$RUN_SCRATCH/compact-tools/debug/lifetime_sdk_mutations" \
    "$MIRROR_APP" "$PYTHON" "$MIRROR_WORK/lifetime-sdk-mutations" -- \
    --sdk-source snapshot --receipt "$SNAPSHOT_OBSERVER/build.json" \
    --library "$SNAPSHOT_OBSERVER/_narwhal_document_observer.so" --python "$PYTHON" \
    --python-include "$OBSERVER_INCLUDE" --core "$NARWHAL_APPLICATION_CORE" \
    --rust-check "$OBSERVER_TARGET/debug/examples/observation_check"
# The snapshot-SDK pair gets its own native master lifetime proof (observed GREEN/RED runs
# bound to the snapshot host hash), then the unmodified lifetime suites under that SDK.
# The snapshot pair is qualified as the ordinary NWOBS01 observer only (observer-qualify-lifetime
# runs it with NARWHAL_COMPACT_OBSERVER=0); the compact Linux default is proven on the stock
# pair by the observer gate, so these two suites select the format this pair is qualified for.
run "document observer lifetime qualification against the snapshot SDK (disposable copy)" \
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
run "document adapter contracts and SDK selection against the snapshot SDK" env PYTHONPATH="$SNAPSHOT_SDK:$PYTHONPATH" \
    "$PYTHON" -B native/document_adapter/test_adapter.py --library "$ADAPTER_BUILD/build/_narwhal_document_adapter.so" \
    --core "$NARWHAL_APPLICATION_CORE" --observer "$SNAPSHOT_OBSERVER/_narwhal_document_observer.so" \
    --snapshot-sdk "$SNAPSHOT_SDK" \
    --fault-library "$ADAPTER_BUILD/build-after_insert/_narwhal_document_adapter.so" \
    --fault-library "$ADAPTER_BUILD/build-at_publish/_narwhal_document_adapter.so" \
    --fault-library "$ADAPTER_BUILD/build-compensation/_narwhal_document_adapter.so"
# The same compiled mutants as the stock-SDK campaign (byte-identical sources and build
# inputs, verified), with every assertion re-run under the snapshot SDK.
gate_group adapter-snapshot --after mirror-build,adapter-tests
run "document adapter compiled mutations against the snapshot SDK" env PYTHONPATH="$SNAPSHOT_SDK:$PYTHONPATH" \
    native/document_adapter/mutate.sh --core "$NARWHAL_APPLICATION_CORE" --python "$PYTHON" \
    --work "$ADAPTER_BUILD/mutants-snapshot" --reuse-builds "$ADAPTER_BUILD/mutants"
gate_group mirror-hosts --after mirror-mutations,mirror-app,adapter-build --uses repo-tmp
# The app side runs on the stock rhino3dm like the holder's app; only the out-of-process
# shadow/native-writer job gets the snapshot SDK.
run "native document save shadow and native writer mutations" env NARWHAL_DOCUMENT_MIRROR="$MIRROR_LIB" \
    NARWHAL_DOCUMENT_MIRROR_SDK="$SNAPSHOT_SDK" NARWHAL_DOCUMENT_CORE="$DOCUMENT_CORE" \
    NARWHAL_MIRROR_WORK="$MIRROR_WORK" native/document_mirror/mutate_shadow.sh --python "$PYTHON"
if [[ -n "${DISPLAY:-}" || -n "${WAYLAND_DISPLAY:-}" ]]; then
    # GUI slices run in file order; only the slices whose drivers take the heavy-build
    # lock exclusively hold heavy.
    gate_group gui --after native-products,ui-core,observer --uses gui
    if [[ -n "${NARWHAL_GUI_CANDIDATE:-}" ]]; then
        run "Rust isolated native-close GUI qualifier build" cargo +1.95.0 build \
            --manifest-path native/application_core/Cargo.toml --release --locked --offline \
            --example qualify_preclose_gui --target-dir "$PRECLOSE_TEST_DIR/application"
        run "Actual native-close Save/Cancel/updater and restored mutations" env \
            NARWHAL_APPLICATION_CORE="${NARWHAL_GUI_APPLICATION_CORE:-$NARWHAL_APPLICATION_CORE}" \
            NARWHAL_HISTORY_CORE="${NARWHAL_GUI_APPLICATION_CORE:-$NARWHAL_APPLICATION_CORE}" \
            "$PRECLOSE_TEST_DIR/application/release/examples/qualify_preclose_gui"
    fi
    gate_group gui-heavy --after gui --uses heavy,gui
    # These drivers acquire their own GUI (and sometimes heavy-build) locks.
    # Never invoke them inside v4's lock or as Blender --python payloads.
    # UI core drivers own both locks; no outer flock.
    if [[ "$UI_CORE_READY" == 1 ]]; then
        run "Rust UI-core pre-GUI source binding" scripts/source_tools.sh ui-gate --library "$UI_CORE_LIBRARY"
    else
        printf '\nERROR: required UI-core not source-qualified\n' >&2
        exit 2
    fi
    # The Blender-host GUI drivers (gui-display, gui-sweep) were deleted with the host.
    # End UI core GUI drivers.
else
    gate_note '\nSKIP: UI screenshot suite (no display)\n'
fi

if [[ -z "$GATE_MODE" ]]; then
    printf '\nAll public tests passed.\n'
fi
