# mouse-qa: real-input parity harness (native host vs today's Blender-hosted app)

`mouse-qa` (Rust, x11rb XTEST) replays scripts of real pointer/keyboard events and screenshots
the result. `bin/parity.sh` runs the same scenario against both apps, each on its own invisible
screen (headless KWin + rootful Xwayland), private D-Bus, isolated HOME, and pairs every snap as
`today | native | diff`, with settle timings and per-step app-log deltas, indexed in `INDEX.md`.

    cargo build --release --offline --target-dir ~/.cache/nw-uiqa/target   # under nw-cap.slice
    bin/parity.sh ~/.cache/nw-parity2 scenarios/startup/startup.qa scenarios/menus/*.qa

Scenarios use per-app anchors (`anchors/today.txt`, `anchors/native.txt`): `@top` is a rect's
centre, `@persp:0.3:0.7` a fraction of it. Command reference: top of `src/main.rs`.

Environment (`bin/env.sh`): TODAY_SRC must be a READ-ONLY COPY of the personal tree (never the
personal copy itself); NATIVE_BIN the native release build.

MEASURED limits (2026-12-21):
- rootless Xwayland drops XTEST through KWin's EIS; the harness therefore uses rootful Xwayland.
- today's app releases its first frame by watchdog before the layout exists; start-both waits
  for "layout presentation ready" and a settled screen.
- today's top command/toolbar strip paints blank on these screens (cause not found; also on a
  KWin-managed 2560x1440 screen), so the command line is not compared visually.
- today's menus close on an XTEST release with no motion; menus.qa snaps while pressed.

Native GUI gate (no Blender, `run_tests.sh` group `native-gui`): `bin/native-gate.sh OUTDIR` runs
`scenarios/gate/*.qa` against the native host alone on its own hidden screen -- Box from typed
points, click-select, SaveAs `.3dm`, reopen in a fresh host, `What` -- and fails on any
`expectlog` / `expectpixel` / `expectcolor` / `golden` assertion. Goldens live in `goldens/`;
`QA_UPDATE_GOLDENS=1` rewrites them (review the PNGs before committing).
`NW_NO_BLENDER=1 ./run_tests.sh` runs every suite that does not need the Blender runtime and
reports the rest as `SKIPPED (no Blender runtime)`, never as passed.
