# Host core — bounded offline contract pilot (#215, first batch)

Dependency-free Rust, C-compatible version-1 ABI, static linkage first. This is
an executable portable foundation with an opt-in native Blender callback pilot
under `host/`, not a complete host-service API. The Rust crate has no Python,
Blender headers, DNA/RNA access, or Blender pointer interpretation. The C++ pilot
enforces main-thread entry and explicit replacement/destruction guards. C++ owns Blender pointers;
these handles identify registry entries only, not Blender memory.

**A3/A7 flip:** the host-core session and input publication are now default-on in the
patched runtime (no variable), and the automation pump registers through
`narwhal_host_core_service_register` without the pilot flag. Paragraphs below that say
"opt-in" or "default-off" describe the earlier qualification slices;
`NARWHAL_HOST_CORE_PILOT` now only adds the diagnostic probe (markers, scalar
observer, task-queue exercise, redraw producer). See `docs/NATIVE_INPUT_EVENTS.md` and
`docs/NATIVE_AUTOMATION_SERVICING.md` section 4a.

## Contract

`include/host_core.h` matches the `repr(C)` Rust types. Initialize version to
`NH_ABI_VERSION`, size to `sizeof(struct)`, reserved fields to zero. Version 1
requires exact sizes, rejects unknown versions, and reserves event kind zero.
Other nonzero kinds and the integer payload are application-defined opaque data,
not invented Blender event semantics. Events are passed by value, synchronously,
in callback registration-slot order (slot reuse can change order). Direct dispatch
is synchronous; the additive scheduling API below queues copied events.

Session, object and callback handles are distinct C/Rust types with opaque slot
and generation fields. Zero is invalid. Generations are process-wide monotonically
assigned and never wrap; exhaustion returns CAPACITY. Session ownership is checked
on every child operation. Destroy invalidates all children; object invalidation
rejects future events, even after slot reuse. Handles are not persistent across
processes, security capabilities, pointers or serialization identifiers.

Bounds: 16 concurrent sessions, 64 shared object/document/window slots per session,
32 callbacks/session. Storage
uses bounded-length Vecs, allocated on demand; this is not allocation-free or a
hard real-time API. Failed attempts may consume generation numbers.

### Teardown / drain

Dispatch validates the session/object, copies at most 32 callbacks into a fixed
stack snapshot and marks that session in flight under the registry mutex. It then
releases the mutex before invoking any host callback. No host code runs under a
registry/model lock. Snapshot code and userdata remain protected by the session
fence until every callback returns.

Same-session object/callback mutations, unregister, destruction and another
dispatch return BUSY while in flight. Other sessions can operate and dispatch,
including reentrantly from a callback. Dispatch is serialized per session, not
process-wide; callbacks in different sessions may execute concurrently. The host
is responsible for thread safety of userdata shared across sessions.

API entry uses try_lock: brief contention with internal registry operations can
still return BUSY on any session. Callback execution does not hold that lock.
Dispatch completion reacquires the mutex with a blocking lock solely to clear
the fence reliably; this can wait for short internal operations, never callbacks.
There is no blocking wait-for-dispatch drain API. Queued tasks use the same
session/object registry and in-flight fence.

* Register requires callback code and userdata to remain valid until successful
  unregister or session destroy. NULL callbacks are rejected. Userdata is an opaque
  `uintptr_t`, never dereferenced by Rust.
* BUSY means **nothing was torn down**. Do not free userdata or unload code.
* Retry unregister/destroy from the owning orchestration thread after dispatch
  finishes. OK is the nonblocking drain fence: there are no in-flight callbacks
  for that registration/session, and none can subsequently start.
* Never spin waiting for same-session BUSY to clear inside a callback: that
  session stays fenced until the callback returns. Do not throw C++ exceptions
  or unwind across the ABI. Cross-session reentry is supported, but hosts must
  avoid cyclic callback/thread dependencies.
* Static linkage is the supported deployment model. Dynamic unloading is not
  assumed or qualified. The host must stop producers and finish teardown before
  releasing host resources. FAILED denotes poisoned internal state; no cleanup
  guarantee is made in that state. Rust allocation failure follows std behavior.

## Native scheduling pilot (#233, first slice)

The additive ABI-1 task functions in `include/host_core.h` queue copied scalar
events, not Python callables or borrowed host pointers. Up to 64 tasks per session
include queued, running and retained terminal receipts. Handles use the existing
process-wide generation allocator; invalid/closed/full submissions do not spend
new generations. Released slots never revive old handles.

- `nh_task_submit`: validate event/session/object, then enqueue FIFO.
- `nh_tasks_pump`: execute 1–64 events at most, selected from the entry watermark.
  Work submitted inside a callback waits for a later pump. Callbacks execute outside
  registry locks, under the existing per-session in-flight fence.
- `nh_task_poll`: return queued/running/completed/cancelled state. Completion means
  callbacks returned; it does **not** certify a document edit or kernel result.
- `nh_task_cancel`: queued cancellation is idempotent; running work returns BUSY;
  completed work returns CLOSED. Callbacks are cooperative, never preempted.
- `nh_task_release`: free a terminal receipt explicitly; no silent receipt eviction.
- `nh_tasks_close`: successful nonblocking queue drain cancels queued work and
  permanently rejects submissions. A running callback returns BUSY without change.
  Direct `nh_dispatch` remains available until unregister/session destruction.

Object invalidation cancels that object's queued work before host resource release.
Session destruction drops all tasks/receipts. Code and userdata still require the
existing unregister/destroy fence. Host owns main-thread pumping; Rust's portable
entry point cannot establish Blender thread identity. There is no wall-clock preemption, interruptible background wakeup,
task-specific callback result, native document-edit service or Python-free
application startup yet. Typed lifetime/redraw services are described below.
Concurrent pumps can interleave between events and return partial progress with
BUSY/STALE; this is not an atomic command batch or another Undo history.

The opt-in C++ pilot pumps native tasks and leaves one pending across ticks. File
replacement cancels it; normal quit closes the queue before session destruction.
Receipt cleanup retries after transient contention without replaying completed
work or retaining already-invalidated object handles. The native witness injects
poll/release contention through linker wrappers, not production fault hooks.

## Typed lifetime and redraw service (#233, second slice)

`src/services.rs` adds distinct document/window handles to the **same** generation
registry. The stored variant is checked, not merely the C/Rust type: a cast cannot
route a window through generic object invalidation, event dispatch or task submission.
Each window belongs to a document lifetime scope. Invalidating that document removes
all its windows atomically; window invalidation affects only that window. These are
process-local lifetime tokens, not saved document IDs, geometry authority or Undo.

`nh_redraw_request` is worker-callable and coalesces accepted requests into one bit
per live window. `NH_BUSY` means the producer must retain/retry its intent. Owning-thread
`nh_redraw_dispatch` clears that bit before a synchronous fenced hook, then releases
the registry lock. Requests returning `NH_OK` during delivery survive for later delivery.
Failure returns `NH_FAILED` and restores the request. Success acknowledges native
notifier acceptance, **not** a rendered frame. Queue close rejects new redraws and
clears pending bits. Callback code/userdata remain borrowed only through the call.

The C++ pilot maps only its current native window/document scope, conservatively
invalidating it at existing file/window boundaries. Main-loop context may lack an
active window: it resolves a live manager window-list entry on the main thread.
No saved pointer is interpreted by Rust. The redraw hook invokes the native
`WM_event_add_notifier_ex(..., NC_WINDOW, nullptr)`; the screen listener tags redraw.
`NARWHAL_HOST_CORE_REDRAW_PILOT=1` enables a one-shot owned native worker burst of
32 requests, joined before delivery. It is qualification scaffolding, not a general
background worker manager or a completed plugin/window-discovery SDK.

SOURCE-MEASURED: Blender's `WM_main` calls handlers unconditionally; its event
processing uses `processEvents(false)` and requests a 5000us idle sleep. Normal idle
polling therefore services accepted worker requests without an input event or unsafe
cross-thread GHOST calls. This is **not a 5ms latency guarantee**; long handlers,
blocking APIs and nested loops can delay service. Interruptible wakeup remains open.

Initialization retries incomplete callback registration. Shutdown returns a boolean
drain fence; both native exit entrypoints refuse host cleanup/process exit on failure.
The checked patch also removes the incompatible `ATTR_NORETURN` declaration from
`WM_exit`; refusing drain must not introduce a non-returning-function return.
Stopped ticks retry retained drain state without spinning. This does not automatically
reissue a refused application Exit action; the caller may retry after draining.
No dynamic unloading is qualified. The native witness injects registration, close,
and destroy contention, in addition to receipt cleanup contention.

The rebuilt Linux/software-OpenGL candidate passed default-off isolation, 32 native
worker requests coalesced into one main-thread notifier, secondary-window close,
file replacement and normal shutdown. Rust/C/C++ tests passed. Producer mutations
breaking document cascade, failed redraw retry, notifier invocation and stopped
drain retry went RED; restored tests passed. Exit-hook/declaration consistency
mutations also went RED. Installed applications/releases remain unchanged.

## Native input-event service (#216, first slice)

`src/input.rs` adds an additive ABI-1 input service on the same session/window registry.
The host normalizes its own events into `NhInputEvent` (C++ owns host enums and
pointers); the core validates them and owns focus, capture and routing policy. Design and
the full site map: `docs/NATIVE_INPUT_EVENTS.md`.

- Kinds: KEY, BUTTON, MOTION, WHEEL, FOCUS, with a fixed value matrix per kind. Key codes
  are normalized (`'A'..'Z'`, digits, ASCII punctuation, named keys, F1–F24, modifier
  keys, numpad); code 0 means "no normalized code" and is still delivered with the raw
  `host_code` as an uninterpreted diagnostic, never guessed.
- Modifiers: SHIFT/CTRL/ALT/META (the `host_sdk` bits) plus HYPER; unknown bits are
  MALFORMED. Cursor is window pixels (`i32`).
- Text: the event's UTF-8 bytes. Empty or exactly one non-control Unicode scalar, KEY
  press/repeat only, zero padding. Malformed UTF-8, encoded surrogates, embedded NUL and
  multiple scalars are MALFORMED, never truncated.
- Routing: captures for the event's window first (newest first, flagged CAPTURED), then
  other input callbacks in slot order, until one returns HANDLED. An invalid callback
  answer stops delivery and reports FAILED with `handled == 0`: never consumption.
- Capture is a bounded per-window stack (8), the native analogue of host modal handlers.
  Window/document invalidation, callback unregistration and session destruction end it;
  generations never revive, so a capture cannot leak onto a reused slot.
- Focus: one focused window per session from FOCUS events; delivered copies carry
  FOCUSED. Focus loss does not end capture; the capturer receives the loss event.
- Same in-flight fence as `nh_dispatch`: same-session dispatch/capture/release/
  unregister/destroy/invalidate return BUSY inside delivery; other sessions route.
  Queue close rejects input dispatch and capture with CLOSED.

Not provided: IME composition, tablet/NDOF/trackpad gestures, multi-window publication
by the pilot, and Windows hosts. No Python timer, modal operator or class
registration has been moved onto this service yet; see the design note.

## Native hooks: clipboard, region-aware input, timers, runtime attach (R1-R3)

* **Region input (H1).** `NhInputEvent` now carries the area under the pointer
  (`area` = `NH_AREA_*`, `area_index` = 1-based position in the window's area list) and
  the region (`region` = `NH_REGION_*`) with the region-local point and size. The shim
  (`host/wm_narwhal_hooks.cc`) computes them with the host's own visual-region lookup;
  validation refuses out-of-range kinds, a region without an area, nonzero fields
  without a region, or a local point outside the region. Size grew 64 -> 92 bytes.
* **Clipboard (H3).** `narwhal_host_core_clipboard_get/_set(selection, ...)` over the
  host clipboard (system or primary selection), UTF-8, bounded by `NH_CLIPBOARD_LIMIT`;
  `length` always reports the full size so `NH_CAPACITY` says what to allocate. Embedded
  NUL is refused (the host API takes C strings). Main thread only; BUSY during guarded
  replacement, CLOSED after shutdown.
* **Timers (H4).** `nh_timer_schedule/_cancel/_timers_pump/_timers_live`
  (`src/timers.rs`): repeating, cancellable, at most 32 per session, interval
  1 ms..1 h. The tick pumps them with a monotonic clock; a late timer fires once (no
  burst), callbacks run outside the registry lock under the session fence and may
  schedule or cancel reentrantly. Exported as `narwhal_host_core_timer_schedule/_cancel`.
* **Runtime attach (R2).** On the first tick with a window the runtime loads the library
  named by `NARWHAL_UI_CORE_LIBRARY` (absolute path) and calls its
  `narwhal_ui_core_host_attach(const NhHostApi *)` with the services table (input
  register/capture/release, clipboard, timers, coalesced redraw). ui_core registers its
  input receiver there, so input reaches Rust with no Python on the path. One
  `NARWHAL_HOST_CORE_ATTACH` line reports the outcome. `narwhal3d.sh` sets the variable
  to the same library the application loads, so both share one instance.

Tests: `tests/timers.rs`, region cases in `tests/input.rs`, the C ABI witness, the C++
witness `hooks` case (fake host halves) and the actual-runtime qualification
`host/actual_hooks.rs` (clipboard both ways, region-local press, five timer firings then
stop; each hook disabled in the shim goes RED).

## Validation (run from this directory)

```sh
cargo test
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo build
cc -std=c11 -Wall -Wextra -Werror -Iinclude tests/abi.c \
  target/debug/libnarwhal_host_core.a -lpthread -ldl -lm -o target/abi-pilot
./target/abi-pilot
```

The last command is the Linux static-link smoke test; platform linker flags may
differ. It actually creates a session/object, receives a C callback, unregisters,
checks no further callback, invalidates the object and destroys the session.
Its C callback also performs other-session operations and checks same-session
dispatch/mutation/teardown refusal.
Rust's single sequential contract test covers version/size/reserved rejection,
null callback, capacity at every bound, cross-session rejection, stale handles,
slot reuse, callback teardown, actual reentrant cross-session operations and
concurrent dispatch/drain BUSY behavior. During a blocked callback, another thread
can use a different session but cannot mutate or dispatch the active session.
One test intentionally shares the process registry to avoid parallel test races.

### Observed mutation evidence

Production `src/lib.rs` was mutated, tested, then restored (no test weakening):

1. Invert generation equality: RED, valid dispatch returned STALE (4 vs 0).
2. Remove callback slot removal in unregister: RED, repeated unregister returned
   OK instead of STALE (0 vs 4).
3. Bypass generation equality for nonzero generations: RED, stale-handle rejection
   fails. This directly exercises slot-reuse protection.

Review-fix mutations (executed against the snapshot/in-flight implementation):

4. Remove the shared in-flight guard: RED, concurrent unregister returns OK
   instead of BUSY (0 vs 5). Worker is released and joined before assertions.
5. Bypass generation equality for nonzero generations: RED, stale-handle rejection
   returns OK instead of STALE (0 vs 4).

Original producer code was restored after each mutation. Cargo tests, formatting,
strict Clippy and the C static-link smoke test passed. The later full repository
gate and actual-host qualification are recorded below.

## Integration qualification

The Linux built-host pilot has passed default-off isolation, native registration
and scalar callbacks, explicit invalidation during factory-file replacement, and
normal-quit teardown. The runtime was built from the pinned Blender source; no
installed owner runtime or release asset was replaced. A real default-off trace
was rejected when enabled-pilot evidence was required. This does not qualify
Windows host integration, arbitrary callback plugins, general document
services, window-close GUI coverage, or Python-free application startup. Those
remain separate tasks. See `host/actual_host.rs` and `host/README.md`.

The scheduling extension additionally passed a rebuilt Linux candidate GUI under
explicit software OpenGL: native queued callback execution, pending-task cancellation
inside factory-file replacement, default-off isolation and queue drain on normal
quit. The installed application and release assets were not replaced. Focused Rust,
C ABI, C++ contention/lifetime and patcher checks passed. Producer mutations disabling
invalidation cancellation, reversing FIFO, delaying invalidation bookkeeping until
receipt cleanup and requiring reexecution of completed receipts each went RED;
restored producers passed. This does not qualify Windows, physical GPUs,
primary-window close, or the complete #233 host-services assignment.
A follow-up actual Linux GUI qualification creates and closes an owned secondary
window before file replacement, requiring pending-task cancellation strictly inside
the native close call. A mutation accepting a cancellation elsewhere in the trace
went RED; restored trace admission and actual GUI runs passed. This does not qualify
Windows window handling or closing a dirty primary application window.

## Native startup profile (#218, blocker A6)

`nh_startup_profile` names the first-session steps (session-only preferences, no splash,
an empty scene, metric millimetre units); `nh_startup_commit` admits the host's report
only when every step completed, no object remains and every scene is in the profile's
units, and then writes the process marker `1:<pid>`. The C++ hook
(`host/wm_narwhal_startup.cc`, installed by `blender_patches/apply_native_startup.rs`)
runs once in `WM_init` after the startup file is read and before Python starts. It is
not opt-in: it is the application's startup state. See `docs/NATIVE_STARTUP.md`.

## Native scene publication (blocker A5, first service)

`nh_scene_mesh_check` (Rust) refuses a malformed mesh request — names for the mode,
versions, buffers, finite single-precision positions, polygon offsets, index ranges, the
program of mesh steps, the block-definition part tree, 32-bit mesh limits — before the
host touches Blender data. `nh_scene_publish_mesh` (C++, `host/wm_narwhal_scene.cc`,
installed by `blender_patches/apply_host_core.rs` and exported from the executable by
name) builds the display mesh with the runtime's own BMesh operators, exactly as the
Python display producers did, and either publishes a new mesh and object (into the scene
collection, or a face-less one into the app-drawn collection) or rewrites an existing
object's mesh in place, all or nothing. `nh_scene_frame_uv` is the picture UV solve.
Behind the same flag, `nh_scene_set_properties`, `nh_scene_object_new`, `nh_scene_remove`
and `nh_scene_app_collection` (checked by `nh_scene_property_check`,
`nh_scene_object_new_check`, `nh_scene_remove_check`, `nh_scene_collection_check`) make
the display's object lifecycle, placement and display-state writes through the runtime's
property and ID-property layers; a property batch is checked whole before its first write.
`nh_scene_append_material` (checked by `nh_scene_material_check`) makes the layer and
Picture display materials through the runtime's own RNA functions and appends them;
`NH_SCENE_MODE_MESH` publishes a display mesh without an object, and `nh_scene_remove`
can restrict orphan deletion to meshes or roll back a publication's unused meshes.
`nh_scene_select` (checked by `nh_scene_select_check`) writes selection and the active
object by name. The library thumbnail scene uses `nh_scene_data_new`, `nh_scene_rna_set`,
`nh_scene_polylines`, `nh_scene_render` and `nh_scene_data_remove` (each with a Rust
`*_check`; RNA paths and data collections are allowlisted). `register()` refuses a
runtime missing any of them once, at startup, when the flag is set.
Display data only: never document geometry. The only display path (no opt-in flag); see
`docs/NATIVE_SCENE_PUBLICATION.md`.
