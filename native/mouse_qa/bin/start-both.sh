#!/bin/bash
# (Re)start both apps with fresh homes; window size matched (native is resized to today's).
source "$(dirname "$0")/env.sh"
L=$QA_STATE/logs; mkdir -p "$L"
"$QA_BIN/stop-both.sh"
rm -rf "$QA_STATE/home-today" "$QA_STATE/home-native"
# a fresh X server per run: no input/pointer state leaks between scenarios
for a in today native; do rm -f "$QA_STATE/qa-kwin/display-$a"; "$QA_BIN/qa-display.sh" $a >/dev/null; done
# Append mode (O_APPEND): the native host and the runtime it re-launches share the log; a
# plain truncating redirect let each write at its own offset over the other's lines, so
# applog's per-step deltas came out empty (MEASURED: 26/34 native console captures).
: > "$L/today.log"; : > "$L/native.log"
(setsid -f systemd-run --user --scope --slice=nw-cap.slice -q "$QA_BIN/launch-today.sh" >> "$L/today.log" 2>&1 &)
(setsid -f systemd-run --user --scope --slice=nw-cap.slice -q "$QA_BIN/launch-native.sh" "$@" >> "$L/native.log" 2>&1 &)
for i in $(seq 120); do grep -q "layout presentation ready" "$L/today.log" && grep -q "first presentation released" "$L/native.log" && break; sleep 1; done
grep -q "layout presentation ready" "$L/today.log" || { echo "today app did not start"; tail "$L/today.log"; exit 1; }
grep -q "first presentation released" "$L/native.log" || { echo "native app did not start"; tail "$L/native.log"; exit 1; }
# today's watchdog releases the first frame before its layout exists: wait for the layout,
# then for both screens to stop changing
for a in today native; do printf 'window Narwhal\nsettle 8000\n' | DISPLAY=$("$QA_BIN/qa-display.sh" $a) "$MOUSE_QA" - >/dev/null; done
# no window manager on a rootful QA screen: put both windows at 0,0 with the screen's full size
for a in native; do  # today: Blender already opens at the full rootful screen size
  printf 'window Narwhal\nresize %s %s\n' $QA_W $QA_H | DISPLAY=$("$QA_BIN/qa-display.sh" $a) "$MOUSE_QA" - >/dev/null || exit 1
done
sleep 2
