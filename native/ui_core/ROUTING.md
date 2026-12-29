# Modal event routing policy (#211): route ABI 1

> **Note.** References below to a Python or Blender host, tooling or test are historical: that code has been removed, and the application is now the native Rust host only.

`src/routing.rs` owns the modal routing policy: normalized events in, actions out.
Python snapshots a Blender event and a few booleans, then executes the action.
Each rule cites the `narwhal3d/ui.py` / `shell_input.py` branch it was measured from
(public main fe355b0e). `src/routing_tests.rs` holds the trace tests.

MEASURED (Blender 5.2.2 Event RNA, headless): there is no `REPEAT` event value. A
held key is `PRESS` with `is_repeat`, so Python `value in ("PRESS", "REPEAT")` tests
admit repeats. The policy models this as `PRESS` plus the repeat bit.

## Host-integrated: the command line

`narwhal_ui_route_console` (declared in `narwhal_ui_core.h`) is a pure, stateless
call: no registry, no allocation, no callback. `narwhal3d/shell_input.py` binds it
from the same library and loader as the editor. A missing export or ABI mismatch
raises; there is no Python fallback. `NARWHAL_OT_command_input.modal` calls it
twice:

* **head** (before captures): Enter → Submit, idle-blank Space → RepeatLast,
  Esc → Escape, Tab → Tab;
* **tail** (snapshot bit 32, after captures/pointer branches): the focus/Delete/Ctrl
  gate, field edits, Up/Down, trim-last Backspace, Ctrl+Z/Y, OS-key ASCII append,
  otherwise pass-through.

Python keeps executing the actions (completion, history, Undo, the TextField edit).

MEASURED routing overhead: Rust release build, 27 ns per C-ABI console route and 6 ns
per full `plan`. Through the Python ctypes snapshot, about 5.5 µs per event.

## Host-integrated: modal owners and release guards (modal ABI 1)

`narwhal_ui_modal_plan` returns the owners that may claim an event, in order, as at
most 12 `{kind, detail}` stages ending at the first unconditional one.
`NARWHAL_OT_command_input.modal` takes the owner bits from `_modal_owner_bits` and
plans twice: once on entry (exit confirmation precedes popups) and once after the
popup owners (they may change which owners are live). The original code read live
state at each branch, and nothing between the second snapshot and a claiming branch
changes another holder's bit. The branches execute these stages:

* exit confirmation, layer row (RMB/F2), flyout close/click-through, dock right-click;
* `field_key` for layer rename, layer search, AI chat, Bug Report and Print dialog.
  The Python key maps are gone; `shell_input.field_edit` only attaches the payload
  (clipboard, first clipboard line for search, unicode or ascii);
* AI/bug drags, print-dialog move/release/pointer, the Gumball (Alt/Shift/move/end),
  Relocate (commit, swallowed release, cancel), control-point/trim/selection drags;
* the pending-menu release.

`narwhal_ui_modal_guard` owns `ReleaseGuard` behind handles (nonzero, monotonic,
never reused). `shell_popup._failure_releases` is a `native_popup.ReleaseEscrow`.
It is created on the first failure, so an unused escrow never loads the core. Rust
decides what is escrowed: native guards minus an in-flight release, plus an in-flight
press while open. Rust also decides that any event of an escrowed key is swallowed,
the release once, and that WINDOW_DEACTIVATE clears everything. The capacity is 1024
names of at most 64 bytes; the popup's own limit is 512. Adoption is all-or-nothing.
A failed adoption is reported, never silent.

Why a separate modal ABI and not route ABI 2: route ABI 1 is a stateless, fixed
8-byte reply already in the packaging contract. The plan returns a variable-length
list and the guard has handle lifetime. Separate ABIs version independently, and
the console path stays unchanged.

## Host-integrated: pointer claim order, shell-chrome & pending-menu release (pointer ABI 1, #365)

`narwhal_ui_pointer_abi` (returns `1`) and `narwhal_ui_pointer_plan` extend
`routing.rs` / `modal_ffi.rs` with stateless ordered pointer-routing plans across
four phases: `TitleDoubleClick` (0), `ShellChrome` (1), `ModalPointer` (2), and
`ToolScroll` (3). Python snapshots which chrome/viewport hit rects contain the
pointer into a 37-bit `PTR_*` bitmask (`shell_input.pointer_bits`), calls
`shell_input.pointer_plan`, and executes the returned ordered stages (up to 12,
ending at a terminal stage). A missing export or ABI mismatch fails closed.

## Known finding (documented, deliberately not fixed)

The console head's Esc (ui.py:9473) returns before
any gesture branch. So the Gumball Esc (ui.py:9573) and the control-point revert are
unreachable. Esc during a control-point drag cancels the command and does not revert
the drag.

The finding is pinned by `known_finding_esc_never_reaches_a_drag` (Rust) and
`test_known_finding_esc_does_not_revert_a_control_point_drag` (ModalTrace). The
unreachable branches in ui.py are marked `KNOWN FINDING (#211)`. A deliberate fix
must flip those tests.
