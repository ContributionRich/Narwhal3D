#!/usr/bin/env bash
# Current shell interaction and rendering checks, serialized with other GUI runs.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
if [[ -z "${DISPLAY:-}${WAYLAND_DISPLAY:-}" ]]; then
  echo 'SKIP: v4 live UI requires a display'
  exit 0
fi
cd "$ROOT"
export NARWHAL3D_DEFER_FIRST_PRESENT=1 NARWHAL3D_STATUSBAR_HEIGHT=37
export NARWHAL3D_NO_DIALOGS=1 PYTHONDONTWRITEBYTECODE=1
unset NARWHAL3D_UI_READY NARWHAL3D_PRESENT_WATCHDOG NARWHAL3D_THEME NARWHAL3D_WELCOME_REQUEST || true
export PYTHONPATH="$ROOT/vendor/occt${PYTHONPATH:+:$PYTHONPATH}"
RUNTIME_ROOT="${NARWHAL_RUNTIME_ROOT:-$ROOT/tools/blender-patched}"
[ -x "$RUNTIME_ROOT/blender" ] || RUNTIME_ROOT="${NARWHAL_RUNTIME_ROOT:-$ROOT/tools/blender-5.2.2-linux-x64}"
export LD_LIBRARY_PATH="$RUNTIME_ROOT/5.2/python/lib/python3.13/site-packages/cadquery_ocp_novtk.libs${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
export NARWHAL_PURE_CORE="${NARWHAL_PURE_CORE:-$ROOT/native/pure_core/target/x86_64-unknown-linux-gnu/release/libnarwhal_pure_core.so}"
export NARWHAL_GEOMETRY_CORE="${NARWHAL_GEOMETRY_CORE:-$ROOT/native/geometry_core/target/release/libnarwhal_geometry_core.so}"
export NARWHAL_SELECTION_CORE="${NARWHAL_SELECTION_CORE:-$ROOT/artifacts/selection-core/linux-x86_64/libnarwhal_selection_core.so}"
export NARWHAL_PLATFORM_CORE="${NARWHAL_PLATFORM_CORE:-$ROOT/native/platform_core/target/release/libnarwhal_platform_core.so}"
export NARWHAL_DOCUMENT_CORE="${NARWHAL_DOCUMENT_CORE:-$ROOT/native/document_core/target/release/narwhal-document-core}"
export NARWHAL_CDR_CORE="${NARWHAL_CDR_CORE:-$ROOT/native/cdr_core/target/release/libnarwhal_cdr_core.so}"
export NARWHAL_CDR_MULTIVERSION="${NARWHAL_CDR_MULTIVERSION:-$ROOT/native/cdr_multiversion/target/release/narwhal-cdr-multiversion}"
export NARWHAL_CONVERTER_SUPERVISOR="${NARWHAL_CONVERTER_SUPERVISOR:-$ROOT/native/converter_supervisor/target/release/narwhal-converter-supervisor}"
LOG="${TMPDIR:-/tmp}/narwhal3d_v4_live.$$.log"
PREFS_DIR="$(mktemp -d "${TMPDIR:-/tmp}/narwhal3d-gui-prefs.XXXXXX")"
export NARWHAL3D_SETTINGS_FILE="$PREFS_DIR/preferences.json"
trap 'rm -f "$LOG"; rm -rf "$PREFS_DIR"' EXIT
exec 9>"${NARWHAL_LOCK_DIR:-${TMPDIR:-/tmp}}/narwhal3d_gui.lock"
flock 9

# The painter suite injects recording failures on purpose; each prints a traceback ending
# in one of these two errors. Any other traceback in any suite is a failure.
INJECTED_PAINTER_ERRORS='^RuntimeError: (injected recording failure|native painter: recording .* failed; nothing painted)$'
unexpected_tracebacks() {
  local tracebacks injected=0
  tracebacks=$(grep -c '^Traceback' "$2")
  [[ "$1" == spike/test_native_painter_gui.py ]] && injected=$(grep -cE "$INJECTED_PAINTER_ERRORS" "$2")
  [[ $tracebacks -ne $injected ]]
}

run_gui() {
  local suite=$1 marker=$2 order=$3 limit=${4:-200} status=0
  local failure_lines='draw failed|panel failed|viewport setup .*failed'
  local verdict="^${marker} {.*\"status\": \"passed\""
  if [[ "$marker" == TRIM_LIVE_RESULT ]]; then
    verdict="^TRIM_LIVE_RESULT passed checks [0-9]+ failures 0$"
  fi
  local bootstrap="$ROOT/launch/bootstrap.py"
  local scripts=(--python "$bootstrap" --python "$ROOT/$suite")
  if [[ "$order" == before-bootstrap ]]; then
    scripts=(--python "$ROOT/$suite" --python "$bootstrap")
  fi
  # The painter suite compares exact pixels recorded at 1600x1000 on X11. Native Wayland
  # sizes windows in logical units and a compositor may maximize them (gate25: 2560x1348),
  # so that one suite gets its fixed geometry on X11, as its own --launch path does.
  local prefix=() geometry=()
  if [[ "$suite" == spike/test_native_painter_gui.py && -n "${DISPLAY:-}" ]]; then
    prefix=(env -u WAYLAND_DISPLAY)
    geometry=(--window-geometry 0 0 1600 1000)
  fi
  timeout --kill-after=5s "$limit" "${prefix[@]}" "$RUNTIME_ROOT/blender" --enable-event-simulate --factory-startup \
    "${geometry[@]}" --python-exit-code 1 "${scripts[@]}" >"$LOG" 2>&1 || status=$?
  # Preferences includes phase before status in its JSON; do not require status to be first.
  if [[ $status -ne 0 ]] || ! grep -qE "$verdict" "$LOG" \
      || grep -qE "$failure_lines" "$LOG" || unexpected_tracebacks "$suite" "$LOG"; then
    cat "$LOG"
    echo "FAIL: $suite${NARWHAL_PREF_TEST_PHASE:+ ($NARWHAL_PREF_TEST_PHASE)} (exit $status)" >&2
    return 1
  fi
  grep -E '^(V4|SHELL_FIXES|RENDER_QUALITY|COMPONENT_FILLET) PASS' "$LOG" || true
  echo "PASS: $suite${NARWHAL_PREF_TEST_PHASE:+ ($NARWHAL_PREF_TEST_PHASE)}"
}

unset NARWHAL_PREF_TEST_PHASE || true
run_gui spike/test_v4_live.py V4_LIVE_RESULT after-bootstrap
rm -f "$NARWHAL3D_SETTINGS_FILE"
run_gui spike/test_shell_fixes_gui.py SHELL_FIXES_RESULT after-bootstrap
rm -f "$NARWHAL3D_SETTINGS_FILE"
run_gui spike/test_render_quality_gui.py RENDER_QUALITY_RESULT after-bootstrap
rm -f "$NARWHAL3D_SETTINGS_FILE"
run_gui spike/test_component_fillet_gui.py COMPONENT_FILLET_RESULT before-bootstrap
rm -f "$NARWHAL3D_SETTINGS_FILE"
run_gui spike/test_fillet_mouse_gui.py FILLET_MOUSE_RESULT before-bootstrap
rm -f "$NARWHAL3D_SETTINGS_FILE"
# These two launches intentionally share the write phase's disposable preferences.
export NARWHAL_PREF_TEST_PHASE=write
run_gui spike/test_preferences_gui.py PREFERENCES_GUI_RESULT before-bootstrap
export NARWHAL_PREF_TEST_PHASE=read
run_gui spike/test_preferences_gui.py PREFERENCES_GUI_RESULT before-bootstrap
unset NARWHAL_PREF_TEST_PHASE
rm -f "$NARWHAL3D_SETTINGS_FILE"
run_gui spike/test_window_overlay_gui.py WINDOW_OVERLAY_RESULT before-bootstrap
rm -f "$NARWHAL3D_SETTINGS_FILE"
run_gui spike/test_native_painter_gui.py NATIVE_PAINTER_RESULT before-bootstrap 250
rm -f "$NARWHAL3D_SETTINGS_FILE"
run_gui spike/test_gumball_extrude_scale_gui.py GUMBALL_GUI_RESULT before-bootstrap
rm -f "$NARWHAL3D_SETTINGS_FILE"
run_gui spike/test_face_pick_gui.py FACE_PICK_RESULT before-bootstrap
rm -f "$NARWHAL3D_SETTINGS_FILE"
run_gui spike/test_edge_pick_gui.py EDGE_PICK_RESULT before-bootstrap
rm -f "$NARWHAL3D_SETTINGS_FILE"
run_gui spike/test_split_isocurve_pick_gui.py SPLIT_PICK_RESULT before-bootstrap
rm -f "$NARWHAL3D_SETTINGS_FILE"
run_gui spike/test_workspace_dialogs_gui.py WORKSPACE_DIALOGS_RESULT before-bootstrap
rm -f "$NARWHAL3D_SETTINGS_FILE"
# Each independent bug regression gets fresh preferences and a separate result directory.
unset WORKSPACE_DIALOGS_MUTATION TRIM_LIVE_SNAPSHOT || true
export HARNESS_OUT="$PREFS_DIR/right_dock_rmb_gui"
mkdir -p "$HARNESS_OUT"
export NARWHAL3D_SETTINGS_FILE="$PREFS_DIR/right_dock_rmb_gui.json"
run_gui spike/test_right_dock_rmb_gui.py RIGHT_DOCK_RMB_RESULT before-bootstrap 200
export HARNESS_OUT="$PREFS_DIR/project_to_cplane_gui"
mkdir -p "$HARNESS_OUT"
export NARWHAL3D_SETTINGS_FILE="$PREFS_DIR/project_to_cplane_gui.json"
run_gui spike/test_project_to_cplane_gui.py PROJECT_TO_CPLANE_GUI_RESULT before-bootstrap 200
export HARNESS_OUT="$PREFS_DIR/report121_124_gui"
mkdir -p "$HARNESS_OUT"
export NARWHAL3D_SETTINGS_FILE="$PREFS_DIR/report121_124_gui.json"
run_gui spike/test_report121_124_gui.py WORKSPACE_DIALOGS_RESULT before-bootstrap 200
export HARNESS_OUT="$PREFS_DIR/trim_live_performance_gui"
mkdir -p "$HARNESS_OUT"
export NARWHAL3D_SETTINGS_FILE="$PREFS_DIR/trim_live_performance_gui.json"
run_gui spike/test_trim_live_performance_gui.py TRIM_LIVE_RESULT before-bootstrap 330
unset HARNESS_OUT
rm -f "$NARWHAL3D_SETTINGS_FILE"
# This offscreen shader oracle needs a real GPU context, but no app bootstrap or events.
status=0
timeout --kill-after=5s 120s "$RUNTIME_ROOT/blender" --factory-startup \
  --threads 2 --python-exit-code 1 --python "$ROOT/spike/test_extrude_preview_gpu.py" \
  >"$LOG" 2>&1 || status=$?
if [[ $status -ne 0 ]] || ! grep -qx 'EXTRUDE PREVIEW GPU PASSED' "$LOG" \
    || grep -qE 'Traceback|draw failed|panel failed|viewport setup .*failed' "$LOG"; then
  cat "$LOG"
  echo "FAIL: spike/test_extrude_preview_gpu.py (exit $status)" >&2
  exit 1
fi
echo 'PASS: spike/test_extrude_preview_gpu.py'
