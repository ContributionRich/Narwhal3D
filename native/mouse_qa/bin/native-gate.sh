#!/bin/bash
# Native GUI gate: the native host (no Blender) on a private invisible screen, driven by real
# X input. Session 1 creates a Box from typed points, click-selects it and saves a .3dm;
# session 2 is a fresh host that reopens the file. Every step asserts UI-ready, key pixels,
# golden regions and console results (scenarios/gate/*.qa); any failure exits non-zero.
#
#   native-gate.sh OUTDIR
# Environment: NATIVE_BIN (narwhal-host, built --features exact), MOUSE_QA, NW_LD (the host's
# LD_LIBRARY_PATH), optional QA_STATE (default OUTDIR/state), QA_UPDATE_GOLDENS=1 (rewrite).
set -euo pipefail
[[ $# == 1 ]] || { echo "usage: native-gate.sh OUTDIR" >&2; exit 2; }
QA_BIN=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
QA_ROOT=$(dirname "$QA_BIN")
OUT=$(realpath -m -- "$1")
: "${NATIVE_BIN:?NATIVE_BIN must name the narwhal-host binary}" "${MOUSE_QA:?MOUSE_QA must name mouse-qa}"
[[ -x "$NATIVE_BIN" && -x "$MOUSE_QA" ]] || { echo "error: missing $NATIVE_BIN or $MOUSE_QA" >&2; exit 2; }
for tool in kwin_wayland Xwayland systemd-run dbus-run-session; do
    command -v "$tool" >/dev/null || { echo "error: native GUI gate needs $tool" >&2; exit 2; }
done
export QA_STATE="${QA_STATE:-$OUT/state}" QA_W=1280 QA_H=800
mkdir -p "$OUT" "$QA_STATE"
FILE=$OUT/gate-box.3dm
rm -f "$FILE"
K=$(printf %s "$QA_STATE/qa-kwin" | md5sum | cut -c1-8)
APP_UNIT=nw-gate-host-$K
cleanup() {
    local unit
    for unit in "$APP_UNIT" "nw-qa-$K-x-gate" "nw-qa-$K-compositor"; do
        systemctl --user stop "$unit.scope" 2>/dev/null || true
    done
}
trap cleanup EXIT
# A freshly started compositor can miss qa-display.sh's first wait: retry.
DISPLAY_NAME=""
for _ in 1 2 3; do
    DISPLAY_NAME=$("$QA_BIN/qa-display.sh" gate) && break
    sleep 2
done
[[ -n "$DISPLAY_NAME" ]] || { echo "error: no hidden display" >&2; exit 2; }

session() {
    local name=$1 scenario=$2 home=$QA_STATE/home-$1 log=$OUT/$1.log
    rm -rf "$home"; mkdir -p "$home" "$OUT/$name"
    : > "$log"
    systemctl --user stop "$APP_UNIT.scope" 2>/dev/null || true
    # Isolated HOME and private D-Bus: no owner settings, sessions or portals are reached.
    setsid -f systemd-run --user --scope --slice=nw-cap.slice -q --unit="$APP_UNIT" \
        env -u WAYLAND_DISPLAY DISPLAY="$DISPLAY_NAME" HOME="$home" XDG_CONFIG_HOME="$home/.config" \
        XDG_DATA_HOME="$home/.local/share" XDG_CACHE_HOME="$home/.cache" \
        NARWHAL3D_DATA_DIR="$home/data" NARWHAL3D_LOG_DIR="$home/logs" \
        LD_LIBRARY_PATH="${NW_LD:-}" NARWHAL_QA_CONSOLE_LOG=1 \
        dbus-run-session -- nice -n 10 "$NATIVE_BIN" >> "$log" 2>&1 < /dev/null
    { printf 'window Narwhal\nout %s\napplog %s\ngoldens %s\n' "$OUT/$name" "$log" "$QA_ROOT/goldens"
      sed "s|@@FILE@@|$FILE|g" "$scenario"; } > "$OUT/$name/script.qa"
    local status=0
    # The welcome window shares the title: pick the window only once the main one presented.
    for _ in $(seq 120); do
        grep -q "first presentation released (ui-ready)" "$log" && break
        sleep 0.5
    done
    DISPLAY=$DISPLAY_NAME timeout 300 "$MOUSE_QA" "$OUT/$name/script.qa" > "$OUT/$name/run.txt" 2>&1 || status=$?
    cat "$OUT/$name/run.txt"
    systemctl --user stop "$APP_UNIT.scope" 2>/dev/null || true
    if ((status != 0)); then
        echo "FAIL: native GUI gate session $name (exit $status); log $log" >&2
        tail -20 "$log" >&2
        return "$status"
    fi
}

session create "$QA_ROOT/scenarios/gate/01_create_select_save.qa"
[[ -s "$FILE" ]] || { echo "FAIL: SaveAs reported success but $FILE is missing or empty" >&2; exit 1; }
session reopen "$QA_ROOT/scenarios/gate/02_reopen.qa"
echo "PASS: native GUI gate (screens in $OUT)"
