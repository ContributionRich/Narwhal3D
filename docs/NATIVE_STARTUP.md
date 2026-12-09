# Native startup entry (blocker A6, issue #218)

Status: design note plus the first implemented slice (section 3). Measured on public
main `35e59132`.

The goal of #218 is a startup path with no Python. That is not reachable yet: the
application add-on is Python and is registered by Python. This note lists every step the
current Python bootstrap performs, says which steps can already run natively, and names
what must land first for the rest.

## 1. Measured startup chain (before this change)

```
narwhal3d.sh ── (Linux source) python3 -I -B launch/check_native.py   preflight
   │            (AppImage)    NARWHAL3D_WELCOME_PREFLIGHT=<python> → welcome runs it
   ├─ narwhal-welcome --runtime R --bootstrap B -- "$@"   (all packages: Linux, Windows, macOS)
   │     └─ R --factory-startup --python B -- "$@"
   └─ (no welcome binary) R --factory-startup --python-exit-code 1 --python B -- "$@"
```

The Windows portable launcher, the Windows C launcher and the macOS launcher all start
`narwhal-welcome` with the same `--runtime/--bootstrap/--` contract. Their `headless`
test modes start the runtime directly with `-b`.

## 2. Every step `launch/bootstrap.py` performs

| # | step (function, line on `35e59132`) | needs | can move now? |
|---|---|---|---|
| 1 | `NARWHAL3D_STATUSBAR_HEIGHT` default `37` (`main`, :263) | environment only | **yes**: the native entry sets it. The Python default stays only for harnesses that start the runtime with `--python bootstrap.py` directly |
| 2 | report the presentation backend (`_report_presentation_backend`, :17) | `gpu` module | no: needs a runtime hook that logs the backend natively |
| 3 | 9 s presentation watchdog (`_presentation_watchdog`, :31) | `bpy.app.timers`, `area.tag_redraw` | no: needs the A3 native timer/event pump. The patched runtime already has its own 10 s fallback |
| 4 | welcome request bridge (`_welcome_request`, :48) | timer + `app_state.feed_line` | no: needs the A3 pump and the A4/A5 command and document services |
| 5 | update-restart bridge (`_update_exit_request`, :219) | timer + `file_commands.request_exit` | no: same as 4. Update policy is already Rust (welcome) |
| 6 | session-only preferences (`_session_only_preferences`, :126) | `bpy.context.preferences` | runtime hook only (`U.pref_flag`); needs a patched-runtime rebuild |
| 7 | no splash (`_suppress_splash`, :139) | `bpy.context.preferences.view` | runtime hook only (`U.uiflag`); needs a rebuild |
| 8 | remove the factory scene objects (`_clear_default_scene`, :151) | `bpy.data` | runtime hook only; needs a rebuild |
| 9 | millimetre scene units (`_configure_units`, :157) | `scene.unit_settings` | runtime hook only. Nothing in the application reads the scene unit settings; the document's own units come from the model |
| 10 | **`narwhal3d.register()`** (:280) | the Python add-on | **no**. This is the irreducible step: the add-on's operators, panels, timers and handlers are Python. It goes away only as A3 (events), A4 (commands/UI) and A5 (scene publication) replace what `register()` installs |
| 11 | attach inherited automation (`automation_host.attach_inherited`, :284) | Python automation host | no: A7 (servicing without the Python timer) |
| 12 | hide view chrome after layout (`_hide_blender_chrome`, :167, timer) | `bpy` screen/space data | no: belongs with the layout work (A3/A5) |
| 13 | **launch-file argument resolution** (`open_arg.file_to_open`, :298) | argv + file system | **yes** |
| 14 | open the launch file once layout is ready (`_open_launch_file`, :186) | timer + `app_state.feed_line("Open …")` | no: the `Open` command and the readiness poll are Python (A3/A4) |
| 15 | required native component preflight (`launch/check_native.py`, run *before* the runtime) | ctypes loaders + Python adapters | **partly**: library location, ABI version and required-export admission move to Rust. The semantic probes drive the real Python adapters (and the OCCT SDK for Join/Cap) and stay until those adapters retire |

Crash recovery: the only startup-time recovery is the welcome's update recovery
(`linux_recovery.rs`), which is already native. Document autosave recovery runs inside the
add-on after `register()`.

## 3. First slice: what moved

A new std-only Rust crate, `native/startup` (`narwhal-startup`), is linked into the welcome
supervisor. The welcome is the production entry for every package, so the slice reaches
every platform without a new executable.

1. **Launch-file resolution** (step 13) is `narwhal_startup::launch_file`. It keeps the old
   rules: the first forwarded argument that names an existing regular file wins, relative
   paths become absolute against the launch directory, a leading `~` expands, and options,
   missing paths and directories are ignored. The result is handed over as
   `NARWHAL3D_STARTUP_OPEN`. `launch/open_arg.py` and `spike/test_open_arg.py` are removed.
2. **Runtime environment** (step 1 and the launcher's presentation variables) is
   `narwhal_startup::configure_runtime`. It sets `NARWHAL3D_DEFER_FIRST_PRESENT`,
   `NARWHAL3D_STATUSBAR_HEIGHT` and `NARWHAL3D_STARTUP_PROTOCOL=1`, and clears stale
   readiness, watchdog and launch-file values inherited from the parent.
3. **Native admission** (part of step 15) is `narwhal_startup::admit_required`. It runs
   before any Python process. It finds the pure, selection and CorelDRAW cores exactly as
   their Python loaders do: the explicit `NARWHAL_*_CORE` path only, otherwise the packaged
   slot, plus the CDR core's two extra slots. It loads each core, checks the ABI version
   and checks every required export. Rust lists the exports once; a test fails if they
   drift from the Python loaders' lists. The geometry core is not admitted here because its
   OCCT dependencies are located through the Python SDK path on Windows.
4. **Ordering.** The welcome now runs native admission, then the optional Python semantic
   preflight, then starts the runtime with the native environment. A failure at any step
   stops the later steps.

`launch/bootstrap.py` no longer reads `sys.argv`. It opens the file named by
`NARWHAL3D_STARTUP_OPEN` only when `NARWHAL3D_STARTUP_PROTOCOL` is `1`. A direct
`--python bootstrap.py -- file.3dm` start, which bypasses the native entry, logs that the
launch arguments were ignored and opens nothing. It does not quietly rebuild the old
behaviour.

`narwhal3d.sh` no longer starts the runtime directly. A source checkout without a built
welcome binary refuses to start and names `scripts/setup_dev_native.sh`. It never starts a
runtime that skipped the native entry.

## 4. What remains in Python, and why

`bootstrap.py` is now the register shim plus the bridges in rows 2–12 and 14. Each of
them writes Blender or application state that only the embedded interpreter can reach
today.

| remaining step | prerequisite |
|---|---|
| `narwhal3d.register()` | A3 native events/timers, A4 command and UI services, A5 scene publication: the add-on must have nothing left to register |
| welcome request / update-restart / launch-file open timers | A3 pump plus A4 command entry (`Open`, `New`, `-Units`, exit approval) |
| presentation watchdog and backend report | A3 timers, or a small runtime hook |
| preferences, splash, factory scene, scene units | a runtime startup hook (C++ patch applied by a Rust patch tool, like `apply_preclose.rs`) and a rebuilt, GUI-qualified patched runtime |
| automation attach | A7 |
| Python semantic preflight | retirement of the Python adapters it drives; the geometry core's OCCT probe needs A1 native recipe replay |

The runtime-hook rows are deliberately not part of this slice. A hook that is not in the
qualified runtime would need a Python fallback for the stock and current patched runtimes,
which is the duplicate path this repository refuses. Rebuilding and qualifying the runtime
is a separate, owner-scheduled step.

## 5. Tests

* `native/startup` unit tests: launch-file rules, environment contract, and admission
  against stub libraries built by `rustc` during the test. The stubs cover a missing
  library, an explicit path that must not fall back, a wrong ABI, and a missing export for
  each owner. A drift guard compares the lists with the Python loaders.
* `native/welcome` tests: native admission runs before the Python preflight, and a
  failing admission never runs it. The runtime command carries the native environment.
* `spike/test_welcome.py`: the bootstrap opens only a file handed over by the native
  entry, ignores direct-launch arguments, refuses an unknown protocol by name, and the
  launcher has no direct runtime start.
* `spike/test_desktop_native_startup.py`: with every component healthy but no welcome
  binary, the launcher exits 2 after the preflight and starts nothing. This replaces
  the old direct-runtime start case.

Measured end to end on Linux with the real welcome and the patched runtime: a relative
argument `"startup sample.3dm"` started from its directory reached the runtime as
`NARWHAL3D_STARTUP_OPEN=<absolute path>`, `NARWHAL3D_STARTUP_PROTOCOL=1`, and the
bootstrap opened it after layout. Windows and macOS were not run. Admission there uses
`LoadLibraryExW` and `dlopen` with the loaders' own lookup slots.
