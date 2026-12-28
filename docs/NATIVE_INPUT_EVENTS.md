# Native input events, timer pump and modal routing (#216 / blocker A3)

> **Historical note.** Written while the application ran inside a host with a scripting runtime that has since been removed. Kept as an engineering record; it does not describe the current application. See the [technical reference](technical-reference.md).

Status: design note plus the implemented opt-in input-event service (section 4).
Measured at public commit `35e59132`. Tags: **MEASURED** (counted in source or run),
**DERIVED** (follows from measured facts), **OURS** (a decision made here).

## 1. What blocks Python-free event handling today

MEASURED in `narwhal3d/` and `launch/` at `35e59132`:

| Python host registration | Sites | Count |
|---|---|---|
| `WindowManager.modal_handler_add` | `ui.py:9307` (`NARWHAL_OT_command_input`), `ui.py:10901` (`NARWHAL_OT_navigate`), `ui.py:12885` (`NARWHAL_OT_track_mouse`) | 3 |
| `bpy.utils.register_class` / `unregister_class` in `ui.py` | `:11428` (`_register_one_menu`), `:11580` (`_register_one_caption_menu`), `:11993` (`_uninstall_menubar`), `:14391` / `:14407` (sidebar panel suppression/restore), `:25284` (`register` loop), `:25440` (`unregister` loop) | 7 calls, 3 loops |
| `register_class`/`modal_handler_add`/keymap calls elsewhere | `ai_settings_popup.py` 2, `rebuild_popup.py` 2, `shell_popup.py` 3, `library_panel.py` 1 | 8 |
| `bpy.app.timers.register` | 32 in `narwhal3d/`, 5 in `launch/bootstrap.py` (table in section 5) | 37 |

`host_core` (ABI 1) already provides sessions, typed document/window lifetime scopes,
scalar `NhEvent{kind,payload}` dispatch, a bounded FIFO task pump and coalesced redraw.
It had **no input-event service**: no key/button/motion/wheel semantics, no modifiers,
no cursor position, no focus, no capture and no Unicode text. `host_sdk/src/input.rs`
packs pointer/button/key into the scalar `payload` (16-bit fixed-point cursor, no text,
no focus/capture); that is a codec over the scalar contract, not a host service.

The modal operators consume, per class (MEASURED field reads): `command_input` reads
`type`, `value`, `shift`, `ctrl`, `alt`, `ascii`, `mouse_x`, `mouse_y`; `navigate` reads the
same minus `ascii`; `track_mouse` reads `type`, `mouse_x`, `mouse_y`. The command line needs
typed text, so Unicode text is a hard requirement, not an extra.

## 2. Where events enter in the patched runtime

MEASURED in the pinned runtime source (`d13f752e`, `source/blender/windowmanager`):

* `wm_event_do_handlers` drains each window's `event_queue` in a `while` loop. Just
  before `CTX_wm_window_set(C, &win)` it already has an early-consume path (the pie
  filter): `BLI_remlink` + `wm_event_free_last_handled` + `continue`. A native consumer
  can reuse exactly that path, so a consumed event is freed the same way a filtered one is.
* `wmEvent` carries `type`, `val`, `xy[2]` (window pixels), `utf8_buf[6]`, `modifier`
  (`KM_SHIFT 1`, `KM_CTRL 2`, `KM_ALT 4`, `KM_OSKEY 8`, `KM_HYPER 16`) and
  `flag` (`WM_EVENT_IS_REPEAT`).
* Focus: `GHOST_kEventWindowDeactivate` queues a `WINDEACTIVATE` event;
  `GHOST_kEventWindowActivate` sets `wm->runtime->winactive` and queues only a
  `MOUSEMOVE`. Focus gain is therefore observed from `winactive`, loss from the event.
* `Window.event_simulate` (enabled by `--enable-event-simulate`) appends a fully formed
  `wmEvent` to the same queue and makes the runtime ignore real device input. It is the
  deterministic way to drive the real event path in an owned test process.

## 3. Decision: the native input-event service (ABI 1, additive)

OURS, following the existing `host_core` style (versioned `repr(C)` value structs, exact
`size`, zeroed reserved fields, generation handles, synchronous fenced callbacks that run
outside the registry lock, `NH_BUSY` meaning nothing changed):

* **C++ normalizes, Rust decides.** The C++ shim translates `wmEvent` into a fixed
  `NhInputEvent` using Blender's own enum names (so a renumbered enum fails to compile,
  not silently remaps). Rust validates the event and owns routing policy: focus state,
  capture, handled/pass-through, ordering. No Blender pointer or enum value enters Rust.
* `NhInputEvent { version, size, window, kind, value, code, host_code, modifiers,
  flags, x, y, text_len, text[8], reserved }`:
  * `kind`: `KEY 1`, `BUTTON 2`, `MOTION 3`, `WHEEL 4`, `FOCUS 5`.
  * `value`: `NONE 0`, `PRESS 1`, `RELEASE 2`, `REPEAT 3`, `DOUBLE 4`. FOCUS uses
    PRESS (gained) / RELEASE (lost). MOTION uses NONE.
  * `code`: normalized and host-independent (OURS). Letters `'A'..'Z'`, digits
    `'0'..'9'`, space `0x20`; named keys from `0x100` (Esc, Enter, Tab, Backspace,
    Delete, Insert, Home, End, PageUp, PageDown, arrows), `F1..F24` at `0x110..0x127`,
    modifier keys at `0x130..0x137`, numpad at `0x140..0x14F`. Buttons `1..7`; wheel
    `1 up, 2 down, 3 left, 4 right`. **`0` means "no normalized code"**: the event is
    still delivered, with the raw `host_code` for diagnostics, never silently remapped.
  * `modifiers`: the existing `host_sdk` bits `SHIFT 1, CTRL 2, ALT 4, META 8` plus
    `HYPER 16`. Unknown bits are `NH_MALFORMED`.
  * `text`: the event's UTF-8 bytes. Rust accepts empty text or **exactly one** valid
    Unicode scalar, only on KEY press/repeat; padding bytes must be zero. Malformed
    UTF-8, surrogates and multiple scalars are `NH_MALFORMED`.
  * `flags` are output-only: the producer sends `0`; Rust sets `FOCUSED 1` and
    `CAPTURED 2` on the delivered copy.
* `nh_input_register` / `nh_input_unregister`: up to 32 input callbacks per session,
  separate from scalar callbacks. `NhInputCallback(userdata, NhInputEvent)` returns
  `NH_INPUT_PASS 0` or `NH_INPUT_HANDLED 1`; any other value is treated as PASS and
  reported (`NhInputResult.status = NH_FAILED`), never as consumption.
* `nh_input_dispatch(session, event) -> NhInputResult{status, handled, delivered}`:
  delivered in registration-slot order until one callback returns HANDLED (the host's
  handler-chain semantics). The window must be a live typed window handle; a generic
  object or document cast is `NH_STALE`. Closed sessions return `NH_CLOSED`.
* **Capture (modal routing).** `nh_input_capture(session, window, callback)` makes one
  registered input callback the exclusive receiver for that window, the native
  equivalent of `modal_handler_add`. `nh_input_release` ends it. Window invalidation,
  document invalidation, callback unregistration and session destruction end capture
  implicitly; a capture can never outlive its window or callback. Capture is
  per window; other windows keep normal delivery.
* **Focus.** Rust keeps one focused window per session from FOCUS events; every
  delivered event carries `FOCUSED` when its window holds focus. Losing focus does not
  drop capture (a host modal survives focus loss too); the FOCUS event itself is
  delivered to the capturing callback.

### Host patch (C++, `blender_patches/apply_host_core.rs`)

One additional exact anchor in `wm_event_do_handlers`: before
`CTX_wm_window_set(C, &win);` call `WM_narwhal_host_core_input(C, &win, event)`; when
it returns true the event is removed and freed through the existing pie-filter path.
Since the A3 flip the shim publishes by default (no variable), only on the main thread,
never during file or window replacement guards, and only for the session's tracked
window scope. Nothing in production registers an observer or receiver yet, so dispatch
reaches no consumer and every event continues to the host handlers unchanged.

`NARWHAL_HOST_CORE_INPUT_PILOT=1` (with `NARWHAL_HOST_CORE_PILOT=1`) adds the
qualification probe: it registers one pass-through observer and one capture receiver. Capture is
requested only after dispatch returns (same-session mutation inside a callback is
`NH_BUSY` by contract). The receiver consumes exactly one OURS test key (`F24` press)
and passes everything else on, which makes consumption observable in a real runtime:
a host modal operator must see the surrounding events and never the consumed one.

### Timer pump (decision)

The native pump already exists (`nh_task_submit`/`nh_tasks_pump`, driven from
`wm_event_do_handlers` each main-loop iteration; MEASURED 5 ms idle poll). A Python timer
can move onto it only when its body needs no Python: the C++ shim then submits the task
and a native callback does the work. Section 5 lists every timer with the reason it
cannot move yet. A timer whose body is Python cannot move by having the native pump call
back into CPython: that would keep the interpreter on the path and only relocate the
registration.

### Modal routing (decision)

The three modal operators move to `nh_input_capture` once their bodies are native.
`command_input` additionally needs the `ui_core` command-bar model to own the text
buffer (it exists as `cmdbar_ffi` with no production caller), `navigate` needs the
view-navigation math (`views.py`/`navigate.py` ports into `ui_core`), and all three need
the native painter (A4) for their redraws. Operator/menu/panel `register_class` loops
remain until the UI is painted natively (A4) and started without Python (A6); there is
no native replacement for a Python-defined `Operator`/`Menu`/`Panel` class to register.

## 4. Implemented slice and evidence

* Rust: `native/host_core/src/input.rs` (validation, focus, capture stack, routing) with
  `native/host_core/tests/input.rs` (layout, every malformed shape, routing order, nested
  capture, focus transitions, window/document/callback lifetime, fence, close) and the C
  ABI witness `tests/abi.c`.
* C++: `WM_narwhal_host_core_input` in the shim, one exact patcher anchor, and the
  standalone witness with a fake `WM_types.hh` asserting the exact marker sequence.
* Real runtime (MEASURED, Linux, a candidate built from the pinned source with every
  runtime patch, reduced features: no Cycles/USD/Alembic/MaterialX/OpenVDB/FFmpeg/
  libsndfile): `actual_host.rs` `actual_gui_input` drives the real window queue with
  `--enable-event-simulate`. Default-off publishes nothing and the host handler sees
  every F24 press; enabled publishes motion at the simulated cursor, `é` as `c3a9` on
  key A, Shift+Ctrl on F22, button press/release, wheel, and focus gain/loss from the
  compositor; the captured F24 press is consumed natively and never reaches the host's
  modal handler while the surrounding presses and releases do. A producer mutation that
  ignores the CAPTURED flag went RED in the real runtime; restored, GREEN. The existing
  lifecycle qualification (`actual_gui`) also passed on the same candidate.

Still not done:

* The installed development runtime does not contain `host_core` at all (MEASURED: no
  `NARWHAL_HOST_CORE` string in its binary); a release runtime must be rebuilt.
* IME composition (`WM_IME_COMPOSITE_*`), tablet pressure, NDOF and trackpad gestures
  are not normalized; they are not published (they are not part of section 1's needs).
* Multi-window: the pilot scopes one tracked window; other windows are not published.
* Windows: not built or run.

### A3 flip (default-on)

Publication and the host-core session are default-on; probes stay behind the two
pilot flags. **No Python input twin retires in the flip:** every modal operator
(`command_input`, `navigate`, `track_mouse`) and every timer in section 5 still reads
or writes Python-owned state and waits on A1/A2/A4/A6, so deleting one would remove
behaviour, not a duplicate. The only retired site is the A7 automation timer.

## 5. Every timer site and its exact blocker

None of the 37 timer bodies is native-backed today (MEASURED: each reads or writes
Python-owned state or calls `bpy`), so **no timer moves in this slice**. Blocker keys:
A1/A2 native document/kernel authority, A4 native painter/redraw, A5 native scene
publication, A6 native startup, A7 automation servicing, L = viewport layout state
machine (reserved for dedicated layout work), PY = pure-Python policy with no Rust twin yet.

| Site | Callback | Body needs | Blocker |
|---|---|---|---|
| ~~`automation_bridge.py:226`~~ | retired (A7 flip): the host-core native pump services the channel | — | done |
| `ai_modeling.py:126` | `run_export` | AI workflow exchange + `bpy` capture/export | A1, PY |
| `edge_handles.py:138` | `tick` | fillet/chamfer drag preview via `bridge` | A1, A5 |
| `library_panel.py:105` | `_hover_tick` | hover animation + band redraw | A4 |
| `library_panel.py:151` | `run` | deferred library action on the Python model | A2, PY |
| `library_panel.py:188` | `poll` | Python worker-thread completion | PY |
| `library_panel.py:410` | `_release_images` | `bpy.data.images.remove` | A5 |
| `ui.py:1201` | `tick` | viewport layout state machine | L |
| `ui.py:4407` | `_apply_clip_ranges` | `SpaceView3D.clip_start/end` | A5 |
| `ui.py:5649` | `_ai_poll_model_discovery` | Python queue from a thread | PY |
| `ui.py:6299` | `_ai_poll_transport` | Python workflow/transport poll | PY |
| `ui.py:6633`, `:6647` | `_ai_finish_visual_capture` | viewport capture through `bpy` | A4, A5 |
| `ui.py:6754` | `_ai_poll_modeling` | Python generator job | A1, PY |
| `ui.py:7307` | `_usage_heartbeat` | `usage_monitor` (pure Python) | PY |
| `ui.py:8414` | `_sidebar_hover_tick` | animation + band redraw | A4 |
| `ui.py:13228` | `show` | open the Python rebuild popup | A4, PY |
| `ui.py:14312` | `tick` | host keymap suppression through `bpy` | A6 |
| `ui.py:15543` | `_undo_base_tick` | Python document snapshot | A1, A2 |
| `ui.py:15577` | `_snap_prebuild_tick` | snap index build on Python model | A2, PY |
| `ui.py:15670` | `_gumball_warm_tick` | gumball sampling on Python model | A2, PY |
| `ui.py:16110` | `_retess_tick` | re-tessellation into `bpy` meshes | A5 |
| `ui.py:20200` | `_window_scale_tick` | window size + interface scale via `bpy` | A4, A6 |
| `ui.py:20501` | `_exit_scheduler` poll | Python exit coordinator | A6, PY |
| `ui.py:20512` | `save_queue` poll | Python save validation | A2 |
| `ui.py:20519` | `_preclose_tick` | native close mailbox read, then Python `request_exit` | A6, PY |
| `ui.py:20524` | background-loading poll | Python file loading | A2 |
| `ui.py:20528` | `_autosave_tick` | Python recovery write | A2 |
| `ui.py:20535` | `_offer_crash_recovery` | Python modal question | A4, A6 |
| `ui.py:21527` | `tick` | maximize job (viewport layout) | L |
| `ui.py:25369` | `_setup` | layout setup | L, A6 |
| `bootstrap.py:268` | `_presentation_watchdog` | presentation gate env | A6 |
| `bootstrap.py:270` | `_welcome_request` | welcome window request | A6 |
| `bootstrap.py:271` | `_update_exit_request` | updater exit request | A6 |
| `bootstrap.py:294` | `_late` | late startup | A6 |
| `bootstrap.py:302` | `_open_launch_file` | open the launch document | A2, A6 |

The nearest candidates are `_usage_heartbeat` (pure Python policy, no `bpy`; port
`usage_monitor` to Rust first) and `_preclose_tick` (its input is already a native
mailbox; the exit coordinator it calls must become native first).
