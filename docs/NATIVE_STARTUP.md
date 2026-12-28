# Native startup entry (blocker A6, issue #218)

> **Historical note.** Written while the application ran inside a host with a scripting runtime that has since been removed. Kept as an engineering record; it does not describe the current application. See the [technical reference](technical-reference.md).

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
   ├─ narwhal-welcome --runtime R --bootstrap B -- "$@"   (all packages: Linux, Windows)
   │     └─ R --factory-startup --python B -- "$@"
   └─ (no welcome binary) R --factory-startup --python-exit-code 1 --python B -- "$@"
```

The Windows portable launcher, and the Windows C launcher both start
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
| 6 | session-only preferences (`_session_only_preferences`, :126) | `bpy.context.preferences` | **moved** to the runtime hook (section 6) |
| 7 | no splash (`_suppress_splash`, :139) | `bpy.context.preferences.view` | **moved** to the runtime hook (section 6) |
| 8 | remove the factory scene objects (`_clear_default_scene`, :151) | `bpy.data` | **moved** to the runtime hook (section 6) |
| 9 | millimetre scene units (`_configure_units`, :157) | `scene.unit_settings` | **moved** to the runtime hook (section 6). Nothing in the application reads the scene unit settings; the document's own units come from the model |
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
| automation attach | A7 |
| Python semantic preflight | retirement of the Python adapters it drives; the geometry core's OCCT probe needs A1 native recipe replay |

The runtime-hook rows moved in a second slice (section 6).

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
bootstrap opened it after layout. Windows were not run. Admission there uses
`LoadLibraryExW` and `dlopen` with the loaders' own lookup slots.

## 6. Second slice: the runtime startup hook

Rows 6–9 are applied natively inside the patched runtime, before Python starts:

* `native/host_core/src/startup.rs` owns the profile (session-only preferences, no
  splash, an empty scene, metric units with millimetre length) and admits the C++ report.
  A report that misses a step, leaves an object, or leaves a scene in other units is
  refused, and no marker is written.
* `native/host_core/host/wm_narwhal_startup.cc` applies the profile to Blender data
  (`U.pref_flag`, `U.uiflag`, every object deleted, every scene's unit settings). It runs
  in `WM_init` right after the startup file is read, so the first undo state, the
  load-post handlers and every Python script already see the result.
* `blender_patches/apply_native_startup.rs` installs it. It requires the host_core patch
  (the hook links the host_core archive) and refuses a missing, duplicate or changed anchor
  before writing anything. `scripts/build_blender_linux.sh` applies it after host_core,
  checks it in `--record-installed-provenance`, hashes its inputs and requires the
  `NARWHAL_NATIVE_STARTUP_V1` marker in the built executable.
* On success the hook sets `NARWHAL3D_NATIVE_STARTUP=1:<pid>`, replacing any value the
  process inherited. `launch/bootstrap.py` keeps no Python version of these steps: it
  refuses to register the application, by name, unless the marker names its own process.
  A runtime without the hook therefore stops with
  `this runtime lacks the native startup hook (NARWHAL_NATIVE_STARTUP_V1)`.

Consequence: only a runtime built by `scripts/build_blender_linux.sh` from this tree can
start the application. The stock runtime and older patched runtimes are refused. The
Windows runtime builders do not link host_core yet, so their runtimes are
refused too until they do.

Tests: Rust profile/admission tests (`native/host_core/tests/startup.rs`), the C ABI
witness, the patcher's fixture tests (idempotence, either order with host_core, missing
host_core, anchors, stray calls, mutated copies), the build-provenance fixture, the
bootstrap admission checks in `spike/test_welcome.py`, and `actual_gui_startup` in
`native/host_core/host/actual_host.rs`, which starts the real runtime in background and
windowed mode with an inherited stale marker and reads back the state before any
application code runs.

## 7. Third slice: the welcome request vocabulary

Measured on `be150d8c` before this slice: rows 6–9 (preferences, splash, empty scene,
units) and row 13 (launch-file resolution) were already native. The pure decisions left
in `launch/bootstrap.py` were the welcome's unit vocabulary with a silent `Millimeters`
default, the launch-file protocol check, the per-process native marker check, and the
status-strip height default.

* `native/startup/src/request.rs` owns the welcome request: the actions (`open`,
  `open-dialog`, `new`), the units `new` may carry (`NEW_UNITS`), and the exact payload.
  `Request::parse` refuses by name an unknown action or unit, a `new` without a unit, an
  `open` without a path or with a line break. The welcome builds every request through it
  and writes nothing for a refused one.
* `configure_runtime` hands the vocabulary to the runtime as `NARWHAL3D_WELCOME_UNITS`.
* `launch/bootstrap.py` keeps no unit list and no default. It admits a unit only if that
  variable lists it, and otherwise logs `welcome refused unit … not in
  NARWHAL3D_WELCOME_UNITS` and does nothing, so a missing hand-over refuses every unit.

Retired from `launch/bootstrap.py`: `_WELCOME_UNITS` and the `Millimeters` default. The
Python retirement ledger accepts only `narwhal3d/*.py` paths, so like `launch/open_arg.py`
this retirement is recorded here. Mutants seen RED: `Request::parse` admitting any unit;
`configure_runtime` dropping the variable; the welcome ignoring a refusal; the bridge
skipping membership; the bridge dropping its empty-unit guard.

Still in Python, with the reason:

| decision | why it stays |
|---|---|
| `NARWHAL3D_STATUSBAR_HEIGHT` default | about 20 GUI harnesses start the runtime with `NARWHAL3D_DEFER_FIRST_PRESENT=1` and no height. Removing it needs the default in the runtime's startup hook (`wm_narwhal_startup.cc`), which needs a runtime build |
| native marker pid check | it must run in the process being admitted; it is one comparison |
| launch-file protocol check | the bridge must know whether a hand-over exists before it opens a file through the Python `Open` command |

## 8. What A8 needs: native extensions without CPython

The document adapter, the document observer (`observer.cpp`, entry `PyObject*
observe_compact`) and the document mirror are CPython extension modules. Their logic is
native, but CPython loads them and calls them with Python objects. They leave the Python
path only when all of the following hold:

1. **A host that is not Python.** Something native must own the process after startup and
   call the libraries. Today, after `nh_startup_commit` admits the runtime, the next owner is
   `bootstrap.py`, then `narwhal3d.register()`. A8 cannot finish before A6 removes
   `register()`, and that needs A3 (events and timers), A4 (commands and UI) and A5 (scene
   publication).
2. **A plain C ABI for each library.** Each `PyObject*` entry point needs a C twin that
   takes versioned structs or buffers, in the style of `nh_startup_profile` and
   `nh_startup_commit`. The CPython module then becomes a thin shim over that ABI, and is
   removed with its last Python caller.
3. **Document access without rhino3dm objects.** The observer and the mirror read
   `rhino3dm` objects through CPython. Without Python they need the native document (A1
   native recipe replay, and the native save and read path) as their input.
4. **Loading and admission.** The libraries must be located and ABI-checked like the pure,
   selection and CorelDRAW cores in `narwhal_startup::admission`, with the same
   no-fallback rule.
5. **Linking.** On Linux, `host_core` is linked into the patched runtime, and the startup
   hook links it there. The extensions could join it or be loaded by `host_core`. The Windows
   runtime builder does not link `host_core` yet, so this needs Windows build parity.

Until (1) holds, CPython stays on the path even after (2) to (5). This is a design note
only; none of it is implemented here.

## 9. `register()` inventory (after the keymap, draw-handler and class manifests)

Rust manifests in `native/ui_core` (exported through `tables_v1`): keymap registrations
(`keymap_policy.rs`), draw handlers (`draw_handlers.rs`), and the registered class list and
host sidebar categories (`registration.rs`). The host resolves names and calls Blender.

| step | class | note |
|---|---|---|
| `require_native_scene_service`, `require_native_host_service` | b | admission of native services; refuse by name |
| `register_class` over `CLASSES` | a, done | order from `REGISTERED_CLASSES`; the call itself is Blender API |
| three unregistered `NARWHAL_PT_*` panels | c, deleted | superseded by the right dock and the drawn Osnap panel |
| `_register_menu_classes`, `_install_menubar`, `_install_toolbar` | b | dynamic `Menu` classes and header draw overrides; the menu tree is already generated data |
| `suppress_blender_sidebar_panels` | a (categories), b (walk) | categories moved; walking `bpy.types` must stay host glue |
| `warm_geometry_kernel` | b | OCCT import; goes with the Python kernel bridge |
| `_register_keymaps` | a, done | |
| `apply_navigation_preferences` | a, later | one preference value; candidate for the native startup profile (needs a runtime rebuild) |
| `_start_suppression_timer` | b | Blender timer and keymaps; cap 10 and 0.2/0.4 s intervals could move to the manifest |
| `_setup` timer (scale, layout, theme, chips, handlers, status bar, command line) | b | every step calls Blender; the step order could become a manifest, but needs a live GUI check |

## 10. Choosing the native host (`NARWHAL3D_HOST`)

The native host (`native/narwhal_host`) is the default: `./narwhal3d.sh [file.3dm]` with
`NARWHAL3D_HOST` unset, empty or `native`. `NARWHAL3D_HOST=blender` is the explicit opt-in
to the Blender host until it is removed. The launch goes through the same exact-save
refusal, launch environment and desktop steps, runs the host's own native-component check
(`narwhal-host --preflight`: exact OCCT kernel and file dialogs compiled in, an exact
cylinder replay, a supervised exact Cap), then runs `narwhal-host <arguments>`.
`scripts/setup_dev_native.sh` builds and stages it (`--features exact,dialogs`, no
Blender); `--gate` builds what `./run_tests.sh` qualifies against. It looks for the build in this order:

1. `artifacts/narwhal_host/<platform>-<arch>/narwhal-host` (development build)
2. `runtime/<platform>-<arch>/bin/narwhal-host` (packaged build)

Failures:

* If the native host is not built, the launch fails with exit status 1. It never falls
  back to Blender.
* If its preflight fails, the launch fails with exit status 2 and appends the startup
  error to `startup-error.log`, as the Blender route's `launch/check_native.py` does. A
  missing shared library is named by the system loader on stderr.
* Any value other than `blender`, `native` or empty is refused by name.

This is implemented in `native/welcome/src/launch.rs` (`native_start`).

Lifetimes in a real native session:

* **Preferences.** Through application_core's user settings, at start the native host reads `grid_snap`, `ortho`, `gumball`,
  `osnap_modes`, `osnap_disabled` and `osnap_project` from the shared preferences file
  (`narwhal_app_paths::settings_path`). It writes changes back without touching other
  keys. On a clean exit it writes them once more.
* **AutoSave.** AutoSave ticks while the window is idle.
* **Clean exit.** The exit is vetoed while changes are unsaved. Once it goes ahead, the
  running AutoSave finishes and its recovery file is deleted.
* **Crash.** After a crash, the recovery file stays. It is offered at the next start
  that opens no file.
