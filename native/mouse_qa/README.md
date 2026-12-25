# mouse-qa: real-input GUI harness for the native host

`mouse-qa` (Rust, x11rb XTEST) replays scripts of real pointer/keyboard events and screenshots
the result, on its own invisible screen (headless KWin + rootful Xwayland), private D-Bus and
isolated HOME.

    cargo build --release --offline --target-dir ~/.cache/nw-uiqa/target   # under nw-cap.slice

Scenarios use anchors (`anchors/native.txt`): `@top` is a rect's centre, `@persp:0.3:0.7` a
fraction of it. Command reference: top of `src/main.rs`. Environment: `bin/env.sh` (NATIVE_BIN
is the native release build).

MEASURED limit (2026-12-21): rootless Xwayland drops XTEST through KWin's EIS; the harness
therefore uses rootful Xwayland.

The side-by-side parity mode against the Blender-hosted app was deleted with that app (gate 51).

Native GUI gate (no Blender, `run_tests.sh` group `native-gui`): `bin/native-gate.sh OUTDIR` runs
`scenarios/gate/*.qa` against the native host alone on its own hidden screen -- Box from typed
points, click-select, SaveAs `.3dm`, reopen in a fresh host, `What` -- and fails on any
`expectlog` / `expectpixel` / `expectcolor` / `golden` assertion. Goldens live in `goldens/`;
`QA_UPDATE_GOLDENS=1` rewrites them (review the PNGs before committing).
