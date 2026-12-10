# Native Blender #215 opt-in pilot

This is a native event-loop/lifetime pilot, **not a completed host API**.
Bounded scalar-event scheduling, typed lifetime scopes and coalesced native redraw
are implemented as opt-in pilots. General window discovery, interruptible wakeup,
document-edit services and Python-free application startup remain unimplemented.
No geometry/document edits, Python registration, or borrowed Blender pointers cross
the Rust ABI. Integer pointer identity tokens stay in C++ and are never dereferenced.

## Integration

Compile `blender_patches/apply_host_core.rs` with `rustc --edition 2024`, then run:

```
apply_host_core BLENDER/source/blender
apply_host_core BLENDER/source/blender --check
```

The patcher embeds the shim, public shim header and current crate ABI header at
compile time. Recompile the patcher after any of these changes. It preflights all
anchors before writing, rejects ambiguous/mutated hook and CMake anchors, and copies
owned shim/header contents exactly. It does not build Rust or Blender. File writes
are not a transaction against filesystem failures; use `--check` afterward.

Build the crate static archive and pass its absolute path to Blender CMake:
`-DNARWHAL_HOST_CORE_ARCHIVE=/absolute/libnarwhal_host_core.a`.
CMake requires the archive, links it transitively through `bf_windowmanager`, and
turns on exceptions for this shim only. The Linux build driver builds the archive before CMake and hashes the patcher, shim, both headers, Rust source, Cargo manifest and
lockfile in runtime provenance. `NARWHAL_HOST_CORE_PILOT_V1` is a retained integration
revision marker, **not a cryptographic build/source attestation**.

## Operation / limits

Launch an owned GUI with `NARWHAL_HOST_CORE_PILOT=1`, `--factory-startup --noaudio`.
No Python execution or registration is needed for initialization or callbacks.
An external owned termination mechanism, or `--python-expr` solely to schedule
termination, is used by the actual-host qualification harness.

`wm_event_do_handlers` calls the shim before processing events. It enforces
`BLI_thread_is_main`, lazily registers a session/object/native callback, and sends
kind 1 (OURS: pilot tick) with a scalar tick counter. It also submits kind 2
(OURS: queued pilot task), pumps one previously submitted task per tick, and leaves
one pending task between ticks. Submission, execution and receipt cleanup are
native C++/Rust; no Python registration or scheduling callback is used. Main/window manager/window/
scene and manager/window runtime identities are sampled each tick. Observed changes
invalidate/recreate the core object before further dispatch. Polling is only a
supplement: native lifetime guards at `WM_file_read`, `wm_homefile_read_ex`,
`wm_window_free`, `wm_window_close`, and `wm_close_and_free` explicitly invalidate
the pilot object before destructive work. The caller entry points are guarded too
because they unlink windows/remove handlers before the low-level free.

The pointer-free notification invalidates the core handle immediately, even when
all host addresses are reused or changed and reverted. It returns false without
changing state on BUSY/failure or off-main-thread entry; guarded callers return
before any destructive host operation. Nested RAII guards suppress pilot ticks
throughout replacement/free, including callbacks that reenter the event loop.
After the final guard exits, the next tick creates a fresh generation. The session
and the one process-lifetime pilot callback remain registered. There are no
arbitrary production host callbacks. Test-only handle accessors/extra callbacks
are compiled solely with `NARWHAL_HOST_CORE_TESTING`.

This is still **not a general pointer-lifetime API** or complete document/Undo
observer. No host pointer is saved in Rust or decoded from an event. The shim
forward-declares `blender::bContext`, matching the actual BKE context namespace;
the fake headers model that namespace as well. Real source headers are
`DNA_windowmanager_types.h` and `BLI_threads.h`.

`WM_exit` and `WM_exit_ex` require the pilot's boolean drain fence before process
exit, exit handlers or host resource release. The patcher migrates the exact older
unguarded `WM_exit_ex` entry and rejects altered or duplicate hooks. It also
removes `WM_exit`'s incompatible `ATTR_NORETURN` declaration through an exact
preflighted edit, so drain refusal does not violate the compiler contract. Stopped ticks
retry incomplete nonblocking drain, and initialization separately retries incomplete
callback registration. A refused Exit action is not automatically reissued. Failed teardown does not free callback code/userdata (both have
process lifetime); statuses are emitted, never interpreted as a successful drain.
C++ exception boundaries catch all exceptions; callbacks never unwind into Rust.
Rust panic/OOM remains fail-stop according to the core contract.

Stderr lines start `NARWHAL_HOST_CORE ` followed by JSON with schema, phase,
status, value and source revision. Init, first three events, identity invalidation,
queued execution/cancellation/close, and teardown are observable. At most 16 markers are emitted, reserving the last
slot for teardown. Nothing is enabled by default; no full host API is advertised.

Activation is observable separately. When the shim creates the session it prints one
line, `NARWHAL_HOST_CORE_SESSION {"schema":1,"mode":"default"|"pilot","source":...}`,
whatever the probe flag says; the mode is decided by the C++ code that starts the
session, not by a test. It is outside the 16-marker budget. The actual-host harness
(`actual_host.rs`, `session_mode`/`require_mode`) requires `mode == "default"` from
its flag-free runs and `mode == "pilot"` from its probe runs, so a runtime that makes
the session opt-in again fails the flag-free case instead of passing it as silent.

## Focused validation (no Blender build)

```
rustc --edition 2024 --test blender_patches/apply_host_core.rs -o /tmp/host-patch-tests
/tmp/host-patch-tests
rustc --edition 2024 --test native/host_core/host/tests.rs -o /tmp/host-shim-tests
/tmp/host-shim-tests
```

The standalone Rust harness compiles the real C++ shim against **fake Blender
headers** and the real Rust static archive, with warnings as errors. It checks
opt-in isolation, off-thread rejection, callbacks, changed runtime identity,
teardown and no restart after shutdown. Additional native lifetime cases check
changed/reverted and identical identities, immediate stale-handle rejection, fresh
generations, nested tick suppression, off-main refusal, and BUSY refusal without
freeing anything. Compile-time C++ assertions cover ABI
layouts. This does not establish compilation against Blender or actual GUI
qualification; main must build and run those separately.

Mutation evidence: removing the main-thread guards made the shim witness RED
(event count 0 instead of 3); disabling patcher `--check` mismatch rejection made
two patcher tests RED. Originals restored, then focused tests rerun green.

Explicit-lifetime mutation evidence: bypassing the producer's core invalidation
made the native witness RED at `nh_dispatch(session, stale) == NH_STALE` despite
identical/reverted host identities. Replacing the file entry-point refusal with
`if (false)` made the patcher lifetime-hook contract RED. Both producer files
were restored and the focused tests rerun green. No new closure filenames or
fake headers were introduced by this revision.

## Native redraw qualification

`NARWHAL_HOST_CORE_REDRAW_PILOT=1` adds one owned native worker burst: 32 accepted
requests coalesce into one main-thread `NC_WINDOW` notifier. No Python registration
or worker-side Blender call is involved. The host stores native pointers only for
synchronous delivery; Rust sees checked document/window generations and scalar results.
When WM context has no active window, C++ resolves a live window-manager list entry.
The native witness covers this actual main-loop context shape, stale typed handles,
off-thread refusal, coalescing, and no further notifier after destruction.

Normal WM iteration already polls without OS-event waiting and requests a 5ms idle
sleep; this services worker requests without a new GHOST event. Long main-thread
operations can still delay dispatch. No interruptible wakeup/latency guarantee is claimed.

## Native input pilot

`wm_event_do_handlers` calls `WM_narwhal_host_core_input(C, &win, event)` after the
window context is set. When it returns true the event is removed and freed through the
existing pie-filter path (`BLI_remlink` + `wm_event_free_last_handled`), exactly like a
filtered event. The hook publishes only when `NARWHAL_HOST_CORE_PILOT=1` **and**
`NARWHAL_HOST_CORE_INPUT_PILOT=1`, on the main thread, outside lifetime guards, and only
for the pilot's tracked window scope; with the flag unset it returns before touching any
service state.

C++ translates `wmEvent` into `NhInputEvent` using the runtime's own enum names, so a
renumbered enum fails to compile instead of silently remapping. Focus is derived from the
native `wmWindow::active` state (activation queues only a motion event; deactivation can
be filtered), published as FOCUS press/release on each transition and reset when the
window scope changes. The pilot registers a pass-through observer and a capture receiver.
F23 press toggles capture after dispatch returns (same-session mutation inside delivery is
BUSY); while captured, the receiver consumes F24 press only, so consumption is observable
in a real runtime. Input markers use the prefix `NARWHAL_HOST_CORE_INPUT`, a separate
32-marker budget, and hex-encoded text.

The standalone witness (`test_support/witness.cc`, fake `WM_types.hh` with the real enum
names and values) asserts the exact marker sequence: focus gain, motion, Unicode key with
modifiers, uncaptured pass-through, capture, captured consumption, release, control-text
suppression, repeat, unmapped key with raw host code, double click with all modifiers,
wheel, malformed UTF-8 refused by the core (host keeps the event), off-thread and
unscoped refusal, capture ending with the window scope, and focus loss.

## Actual-host qualification

`host/actual_host.rs` is a Rust supervisor for two owned GUI processes. Set
`NARWHAL_HOST_CORE_BLENDER` to the candidate executable and
`NARWHAL_HOST_CORE_RESOURCES` to a complete compatible 5.2 resource directory.
Scripts default to that root’s `scripts` directory; optionally override them with
`NARWHAL_HOST_CORE_SCRIPTS`. The supervisor sets `BLENDER_SYSTEM_RESOURCES` and
`BLENDER_SYSTEM_SCRIPTS` only on its owned candidate children. Do not export global
`BLENDER_SYSTEM_*` overrides for the full gate: other Blender runtimes need their
own resources. A missing resource root can
crash Blender before the test starts, so resource availability is not inferred
from a successful `--version`. The minimal Python expression only drives file
replacement and normal quit through Blender APIs; native registration and
dispatch use no Python. Run with `--exact actual_gui --nocapture`. The repository
gate runs this qualification when `NARWHAL_HOST_CORE_BLENDER` is supplied.

Linux actual GUI qualification passed default-off isolation, events 1–3, native
invalidation inside file replacement, and teardown after normal quit. Requiring
enabled evidence from the actual default-off run failed as expected. Follow-up
qualification creates an owned secondary window, lets native work queue between
ticks, then closes that window through the actual host operator. Admission requires
pending cancellation strictly inside that close call, before subsequent file
replacement. Missing close phases or a cancellation elsewhere cannot satisfy it;
a range-check producer mutation went RED and restoration passed. Windows/macOS,
primary-window close, general host services and Python-free application startup
are not qualified by this pilot. The scheduling extension also passed a rebuilt
Linux/software-OpenGL candidate: a queued callback before replacement, cancellation
of pending work inside the actual replacement call, and queue closure after normal
quit. `actual_host.rs` requires all three, rejects missing evidence and retains the
default-off negative control. Native witness linker wrappers additionally inject
transient poll/release BUSY responses after invalidation and task completion;
recovery must resume future tasks without replay and permit resource teardown.
Never install the candidate over an owner runtime
as a side effect of this test.
