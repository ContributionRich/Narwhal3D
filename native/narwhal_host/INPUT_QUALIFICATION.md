# Mouse and keyboard qualification (#1135)

## Baseline and scope

The exact baseline is `d3e2badddf34a6e7c362b2755f44489e831783c9`.
Existing implementation `db1f7c17` is an ancestor. This checkpoint reuses
`buttons`, `App`, `ctxmenu`, and the existing chrome field/dialog models;
it does not introduce another input engine.

MEASURED from the baseline production implementation:

- `buttons.rs` uses ui_core's RMB motion threshold and context-menu delay.
  Window releases dispatch to `App::right_click`, `context_menu`, or `middle_click`.
- `app/input.rs` already routes shortcut ownership and committed Unicode text.
- The window enables IME and forwards preedit/commit/focus-loss events.
- Left press released Bug Report focus but retained AI and Library focus.
- Ctrl+M had a separate window event arm before the focused-widget shortcut gate.

## Changes

A left press now releases all three dock text fields, after modal dialog
consumption. Chrome can restore the clicked field's focus normally. This fixes
AI/Library retaining keyboard ownership after a viewport click; the new actual
App test failed on the baseline with `AiAssistant retained keyboard focus`.

Ctrl+M now calls the same existing maximize operation through `App::shortcut`,
after the focused-widget gate. The window no longer has a bypassing special arm.
The old control-held behavior, including additional modifiers, is preserved.
No geometry algorithms, document representation, persistence, or Undo changes.

## Headless public-App witnesses

`tests/input_acceptance.rs` creates the real App, command line and document, with
no window/GPU. The only layout substitute is a deterministic text measurer.

| Acceptance | Witness |
| --- | --- |
| Quick RMB accepts, held RMB opens menu | Synthetic monotonic button times and jitter; real pending Polyline commits only on quick Enter; held context leaves document and pending command unchanged. |
| MMB popup, no selection | Real recent Line popup; unchanged document/selection; no left release state. |
| Viewport typing and IME | Ordinary routed key, changing Japanese preedit without insertion, CJK and non-BMP commit once, preedit cleared on commit/focus loss. |
| Focused widget first | Selected real Line survives Delete/Save/Exit chords in Report; composed text and Backspace edit that field; unfocused Delete works again. |
| Focus returns to viewport | Report, AI message, Library query each receive composed text; actual press/release returns following key to command line. |
| Window shortcut and modal priority | Ctrl+M toggles normally, including extra modifier; Library/Units dialog suppress it; dialog receives committed text without document exit or command-line insertion. |

These tests exercise the production gesture recognizer and App entry points,
not OS event delivery. They assert gesture outcomes then invoke the corresponding
App method used by the window. Actual desktop click timing, OS IME candidate
windows, preedit rendering in dock fields, clipboard interoperability and native
focus service delivery are not newly qualified. The window handler compiles;
its zero-test binary target is not counted as an executed behavioral witness.

## Production mutations

Each temporary production fault produced assertion failure (exit 101), then the
restored suite passed all six tests:

1. Classify held RMB as Enter.
2. Empty the actual MMB recent-command list.
3. Drop committed command-line IME text.
4. Bypass the focused-widget shortcut gate.
5. Retain AI focus after a press.
6. Retain Library focus after a press.
7. Suppress the existing maximize toggle.

An outer timeout interrupted the initial mutation batch during shared-lock
admission. The source was explicitly restored and the remaining three faults
were rerun completely; the interrupted empty log is not qualification evidence.

## Validation and limits

- Six new App acceptance tests pass.
- Twelve existing scoped tests pass: input 7, buttons 2, context menu 2,
  Report caret/clipboard 1.
- Crate `cargo fmt --check` passes.
- Strict all-target Clippy reports four untouched baseline diagnostics:
  `curve_cmds.rs:399` redundant closure, `curve_cmds.rs:693` unnecessary map_or,
  `ui.rs:1428-1429` lazy doc continuation. Replacing only this checkpoint's three
  production files with exact baseline files reproduces identical diagnostic
  messages and locations. All-target Clippy passes with only those three lint
  categories allowed on the command line; no source suppressions or unrelated
  fixes were added. This is not an unqualified strict-Clippy success.
- Production mutation files were restored; no tests weakened or deleted.

Every build/test/Clippy/fmt command ran under `nw-cap.slice`, nice 19, four jobs,
the shared build lock, debug info zero and incremental compilation disabled.
The pinned cached openNURBS SDK is used for real curve/document command execution;
these scoped tests do not require an OCCT build or a desktop session.

No full `run_tests.sh`, GUI/Blender, cross-platform, or release qualification is
claimed. The full harness includes prohibited local GUI work and is left to
integration. No Python change, external publication or push.
