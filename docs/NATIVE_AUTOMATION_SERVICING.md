# Native automation servicing (blocker A7)

> **Historical note.** Written while the application ran inside a host with a scripting runtime that has since been removed. Kept as an engineering record; it does not describe the current application. See the [technical reference](technical-reference.md).

Status: design note plus the implemented slice (section 4), now the Linux default
(section 4a, the A7 flip). The rows of section 1 that name `automation_bridge.py`
describe the retired Python timer path and are kept as history.
Measured at public commit `ae1327c4`. Tags: **MEASURED** (counted in source or run),
**DERIVED** (follows from measured facts), **OURS** (a decision made here).

## 1. What blocks Python-free automation servicing today

The application side of the read-only/modeling automation session (#86) is a
private stream channel inherited from the launcher (now `narwhal-automation --mcp-launch`; the Python launcher is deleted):
an `AF_UNIX` socketpair on Unix, authenticated loopback TCP on Windows. The Rust
MCP server (`native/automation_core`, binary `narwhal-automation`) talks to the
application over that channel. The application half is serviced by a Python
`bpy.app.timers` callback every 20 ms.

MEASURED sites in `narwhal3d/`, `launch/` and `scripts/` at `ae1327c4`:

| Site | What it does | Runs on | Native replacement |
|---|---|---|---|
| `automation_bridge.py:226` `register_timer` | `bpy.app.timers.register(bridge._timer_callback, first_interval=0.02)` | Python main-thread timer | `host_core` pilot pump: a native callback registered on the pilot session is dispatched every main-loop iteration (section 3) |
| `automation_bridge.py:234-235` `unregister_timer` | removes that timer | main thread | `nh_callback_unregister` through the host export (section 3) |
| `automation_bridge.py:108-176` `MainThreadBridge.pump` | non-blocking `recv`/`send` budgets (4096 B), `MSG_PEEK` EOF probe, 64 KiB frame bound, newline framing, one request in flight, 5 s pending-input/output expiry | timer body | Rust `host_service` tick (section 4) |
| `automation_bridge.py:178-215` `_dispatch` | strict envelope JSON (duplicate keys, `NaN`/`Infinity` refused), exact four fields, constant-time session compare, strictly increasing `seq`, tool allowlist | timer body | Rust `host_service` (same rules) |
| `automation_bridge.py:42-53` `_encode` | bounded ASCII reply encoding, `result_too_large` closes | timer body | Rust wraps the reply envelope and enforces the bound; Python returns only the result object's JSON |
| `automation_bridge.py:199-214` (inside `_dispatch`) | `validate_arguments` + `reader.read(tool, arguments)` | timer body | **stays Python**: the reader walks the Python document model (`automation_tools.ApplicationReader`, `ai_modeling.ModelingReader`). Needs A1/A2 |
| `automation_bridge.py:57-75` `MainThreadBridge.__init__` | socket family/type/peer validation, non-blocking | attach | Rust re-validates the descriptor it receives (`SO_TYPE`, `SO_ACCEPTCONN`, family, peer) |
| `automation_host.py:76-114` `_Host.pump` | app/document identity revocation, 120 s readiness deadline, waits for `NARWHAL3D_UI_READY=1`, sends the `narwhal-automation-ready-v1 <nonce>` line, then delegates to the bridge pump | timer body | Rust `host_service`: readiness line, deadline, UI-ready gate, EOF while waiting. Identity revocation is checked by the Python execution callback before every read (`state.py:63` already closes the host on document replacement) |
| `automation_host.py:60-74` `close` / `_close_transport` | closes bridge, reader, lifetime socket; unregisters the timer | main thread | Rust closes both descriptors; Python unregisters the native callback |
| `automation_host.py:128-170` `_connect_windows_loopback` | Windows: connect to `127.0.0.1:<port>`, mutual token authentication, 5 s deadline | attach, Windows only | not moved: Windows is not qualified for this slice (section 5) |
| `automation_host.py:173-245` `attach_inherited` | one-shot environment capability parse, descriptor validation, version/session/root checks | attach (`launch/bootstrap.py:263`) | stays Python for now: it is launch glue reading the Python `AppState`; it is a one-shot, not servicing |
| `ai_modeling.py:126` `run_export` timer | modeling-session export capture (AI workflow) | Python timer | A1 + Python workflow policy; not automation socket servicing |
| (deleted) Python launcher `supervise` / `_supervise_windows` | launcher: socketpairs, process launch, readiness relay, stdin relay to the Rust server, lifetime socket | separate launcher process, `selectors` loop | done: replaced by `narwhal-automation --mcp-launch` (Unix) and `--windows-mcp-supervisor`; the Python launcher is deleted |
| `ai_transport.py:396-404` `_maybe_send_turn_native` | routes `http://` turns to Rust; `https://` stays on `urllib` (`ai_transport.py:37`) | worker thread | native HTTPS in `automation_core/src/http_transport.rs` (rejects non-`http://` at `:454`). Dependency/security qualification (section 6) |

Polling timers that only *watch* AI work (`ui.py:5649` `_ai_poll_model_discovery`,
`:6299` `_ai_poll_transport`, `:6754` `_ai_poll_modeling`) poll Python queues filled
by worker threads; they are listed with their blockers in
`docs/NATIVE_INPUT_EVENTS.md` section 5 and are not automation socket servicing.

## 2. What the native pump can and cannot take

DERIVED from section 1:

* **Everything about the channel** — descriptor ownership, non-blocking I/O, EOF,
  framing, bounds, timeouts, the readiness handshake, envelope validation, replay
  protection and reply encoding — needs no Python state. It moves to Rust.
* **Executing the read** needs the Python document model. The readers read
  `AppState.model` objects, `rhino3dm` geometry and layer/group tables that exist
  only as Python objects until the native document service (A1) and the native
  SDK facade (A2) own them. Until then the Rust service calls **one** Python
  callback per admitted request, on the main thread, from inside the native
  pump. That callback is the only Python left on the request path.
* **Idle cost moves to Rust.** The bpy timer ran Python 50 times a second for the
  whole session. The native tick runs Rust every main-loop iteration and calls
  Python only when a complete, authenticated, in-order request has arrived.

## 3. Decision: how the native pump reaches automation_core

OURS. `host_core` is statically linked into the patched runtime and its symbols
are hidden by the runtime's version script (MEASURED: `nm -D` on the release
runtime shows no `nh_*` symbol). The pilot session already dispatches a scalar
kind-1 tick event to **every** registered callback on each
`wm_event_do_handlers` iteration (`wm_narwhal_host_core.cc`, `WM_narwhal_host_core_tick`).
So no new core service is needed; only an entry point to register a native
callback on that session:

* The shim exports two C functions (added to the Unix version script):
  `narwhal_host_core_service_register(NhCallback, uintptr_t, NhCallbackHandle*)` and
  `narwhal_host_core_service_unregister(NhCallbackHandle)`. Both refuse off the
  main thread, after shutdown began, during a guarded file/window replacement, and
  unless `NARWHAL_HOST_CORE_PILOT=1`. Register lazily creates the pilot session,
  so it works from add-on registration, before the first tick.
* The registered callback is a Rust function in `automation_core`
  (`narwhal_automation_host_tick`). It ignores every event kind except the tick.
  It runs under the session's in-flight fence, outside every registry lock;
  it must not (and does not) call back into the same session.
* `automation_core` resolves the two exports with `dlsym(RTLD_DEFAULT, ...)`. A
  runtime without them refuses by name (`host_pump_unavailable`); there is no
  silent fallback to the timer when the native path was requested.
* Teardown: Python's `close()` unregisters before freeing the Rust state. If the
  core answers `NH_BUSY` the state is kept (never freed under a running callback).
  After host shutdown the session no longer exists and the state is freed.

## 4. Implemented slice

Originally opt-in through `NARWHAL_AUTOMATION_NATIVE_PUMP=1`; since the A7 flip
(section 4a) it is the only path and the variable no longer exists.

* Rust: `native/automation_core/src/host_service.rs` owns both inherited
  descriptors and everything in the "Rust `host_service`" rows of section 1, with
  the same constants (4096-byte budgets, 64 KiB frame, 5 s pending expiry, 120 s
  readiness deadline) and the same static error codes. Its C ABI is
  `narwhal_automation_host_{attach,detach,closed,tick}`.
* Python keeps `attach_inherited`'s environment checks and one execution callback
  (`automation_host._NativeHost._execute`): identity check, `validate`/
  `validate_arguments`, `reader.read`, JSON encoding of the result object. Reason:
  the readers walk the Python document model (A1/A2). Python hands Rust duplicated
  descriptors and closes its own sockets.
* Revocation: the timer path re-checked the application/document identity on every
  20 ms tick; the native path checks it before every read (status 2 revokes) and
  relies on the existing `state.py` close on document replacement in between.
* Shim/patcher: `wm_narwhal_host_core.cc` exports the two functions;
  `blender_patches/apply_host_core.rs` adds their exact names (never a wildcard) to
  `source/creator/symbols_unix.map`.

### Evidence (MEASURED, Linux)

* Rust: `host_service` unit tests (readiness gate and deadline, exact reply bytes,
  static error codes, every invalid envelope closes without executing, replay,
  one request in flight, pending expiry, frame bound, EOF, descriptor ownership and
  named refusals, a socketpair driven through the registered callback).
* C++ witness (`host/tests.rs`, `service` mode): export refuses without the pilot
  flag, off the main thread, with null arguments and during guarded replacement;
  registers lazily before the first tick; receives exactly one kind-1 event per
  tick; unregister stops delivery; after shutdown it answers `NH_CLOSED`.
* Real runtime (`native/automation_core/tests/native_pump_actual.rs`): a portable
  candidate rebuilt from the release runtime's build tree with this patch. The
  normal application is launched as the launcher launches it, with a probe that
  refuses every automation `bpy.app.timers.register`. It announces readiness,
  serves three reads and a static error, closes on a replayed sequence number,
  and the lifetime socket observes EOF while the application keeps running. A
  control run on the timer path is refused by the same probe. The existing
  host-core owned-GUI suites (`actual_gui`, `actual_gui_input`,
  `actual_gui_startup`) pass on the same candidate.
* Mutations, each RED then restored GREEN: replay check, one-in-flight check, tick
  kind filter, UI-ready gate, lifetime close (unit); export without the pilot
  opt-in (C++ witness); an inert native callback, an execution callback that
  always fails, and an export that never registers (real runtime).

## 4a. Default-on (A7 flip)

* The host-core session is the normal application session: `wm_narwhal_host_core.cc`
  starts it on the first main-loop tick without any variable, and
  `narwhal_host_core_service_register` no longer requires `NARWHAL_HOST_CORE_PILOT`.
  That flag now only adds the qualification probe (markers, scalar observer,
  task-queue exercise, redraw producer).
* `automation_host.attach_inherited` always builds `_NativeHost` on Linux. The
  Python timer pump (`automation_bridge.py` in full, `automation_host._Host`) and the
  Windows loopback host were deleted (ledger: `automation-python-timer-bridge`,
  `automation-python-timer-host`; originals only in ignored local backup). Other
  platforms refuse automation by name (`automation_platform_not_qualified`).
* Startup refusal: `register()` calls `automation_host.require_native_host_service()`,
  which raises `NativeHostServiceUnavailable` naming each missing
  `narwhal_host_core_service_*` export, so a stale runtime cannot start without a pump.
* `_NativeHost._execute` refuses (status 3, close) a result larger than Rust's buffer
  instead of copying past it.
* `narwhal_automation_host_tick` is exported so a process without a window main loop
  (`spike/test_automation_live.py`) can deliver the tick itself.
* `native_pump_actual.rs` now launches with no pump or pilot variable (default) and
  again with the pilot flag; the timer-path control run is gone with the timer path,
  replaced by a probe self-test that must be refused in every run.

## 5. Not done / still blocked

* **A1/A2:** the read itself (`ApplicationReader`, `ModelingReader`) and the
  identity/revocation check need the native document service and SDK facade.
* **Windows:** not built or run; automation refuses by name there. The Windows
  loopback host was deleted with the timer path and must return as a native
  transport when Windows is qualified.
* **Shipped runtime:** the default needs the host-core runtime to be the shipped
  runtime; a runtime without the service exports now refuses to start.

## 6. AI HTTPS/TLS (B-list)

`http_transport.rs:454` refuses any scheme but `http://`, so `ai_transport.py`
keeps `https://` turns on `urllib` (`:37`, `:396-404`). `rustls`, `ring` and
`webpki-roots` are already pinned in a repository lockfile (`native/welcome/Cargo.lock`),
so native TLS does not need a new kind of dependency, but it is a security
qualification (certificate roots, revocation policy, proxy behaviour) and is not
part of this slice.
