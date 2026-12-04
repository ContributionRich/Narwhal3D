# Narwhal command core — native command sessions, ABI 1

This crate holds the #203 session engine and versioned C ABI, plus the implemented
subset of the shared #205 command protocol. One production command is activated: `Point`
runs its protocol here, and Python performs only its document effect (see "Point
activation"). Every other command still uses `Command._feed` in `narwhal3d/commands.py`.
Acknowledged effects with Undo integration (#207) are qualified for `Point` only. The
native document adapter (#234) is not started: the document, OCCT masters and Undo
snapshots are still Python-owned.

- Crate `narwhal_command_core`, edition 2021, Rust 1.95.0, `rlib` + `staticlib`. License
  GPL-3.0-or-later.
- One path dependency: `narwhal-pure-core`, with `default-features = false`. That turns
  off its `c-abi` feature, so a library linking this crate does not re-export a second
  copy of pure-core's C ABI.
- Shipped inside the application-core library, which re-exports exactly the eight `nc_*`
  symbols (`pub use` in `native/application_core/src/lib.rs`). The Python caller is
  `narwhal3d/native_command.py`.
- Header: `include/command_core.h` (the authoritative contract).
- Protocol: `src/protocol.rs` — `Command.begin`/`_feed` and the option framework
  (#205). Text facts come from `narwhal-pure-core` only (`src/text.rs`: coordinate
  and scalar grammar, Python-exact error messages, `repr`, `%g`, CPython `math.dist`),
  so there is one grammar and one message table.
- Engine: `src/engine.rs` — a pure state machine. Every call maps an immutable session
  to a new session plus a reply; the ABI layer (`src/lib.rs`) publishes the new
  session only after the reply has been copied out.

## What the ABI guarantees

- **Typed IDs and handles.** Commands are `u32` IDs (`NC_COMMAND_POINT = 1`). Sessions
  are `{slot, generation}` handles in one bounded table of 64. The generation counter
  never wraps, so a destroyed session's handle is never reissued and stays `NC_STALE`.
  Handles are lifetime checks, NOT capabilities or secrets. Any in-process caller can
  guess a live handle; protecting against that is the host's job, not this ABI's. No
  caller pointer is retained, and no Python object or host address crosses the
  boundary.
- **Versioned records.** Each record starts with `{version, size}`. `size` must equal
  the record's size, reserved fields must be zero, and the C witness pins every layout.
- **Normalized input.** Enter, Cancel, one typed UTF-8 line (bounded, NUL-free,
  parsed natively), or a host-resolved WORLD point (exactly what a viewport pick
  feeds). An optional `NcContext` supplies the active CPlane, model unit and current
  selection; it is copied before the call returns.
- **Request and revision binding.** Request IDs are nonzero and strictly increasing per
  session: a repeat is `NC_DUPLICATE` and a lower ID is `NC_OUT_OF_ORDER`. An input
  older than a document revision the session has already seen is `NC_STALE`; a newer
  one is adopted, and any effect is bound to it.
- **Effects are acknowledged, never assumed.** A `NC_TRANSITION_EFFECT` reply carries
  a nonzero effect ID and its base revision, with no success message. The session then
  accepts only `nc_session_resolve` for exactly that `{request, effect}`; any other
  input, including Cancel, is `NC_BUSY`. Accepted outcomes:
  - `APPLIED` must advance the revision; the message becomes `Created <label>`.
  - `FAILED` and `CANCELLED` must report the **base** revision, so there is no partial
    publication. They finish as `Failed` (`Error: <reason>`) and `Cancelled`.
  - A second outcome for a resolved effect is `NC_DUPLICATE`.
- **Native executors claim before publishing (#234).** `nc_session_claim` lets a native
  document adapter take a pending effect exactly once, for exactly its
  `{request, effect}` and the document revision it was bound to. On `NC_OK` it writes
  the effect kind, base revision and point. A second claim, or a claim for a resolved
  or older effect, is `NC_DUPLICATE`; a moved revision, a mismatched request or no
  pending effect is `NC_STALE`. A refused claim writes nothing. A claim does not resolve
  the effect: the executor still reports `APPLIED` or `FAILED` through
  `nc_session_resolve`, and Cancel stays `NC_BUSY` while the effect is claimed.
- **No state change on refusal.** Every non-`NC_OK` status leaves the session
  untouched. `NC_CAPACITY` writes only the two required lengths, copies nothing, and the
  identical request may be retried. A capacity refusal during create makes no session.
- **No unwinding.** Each export runs under `catch_unwind`. A panic or a poisoned
  registry returns `NC_FAILED`, and the registry stays closed after that.
- **Destruction** works in any state. Destroying a session with an effect pending
  abandons that effect: the host must not publish it, and no outcome can be reported
  afterwards.

## Pilot: `Point`

MEASURED from `narwhal3d/commands.py` (`Point`, `Command._feed`) and `state.py`
(`cancel`, error reporting):

| input at "Location of point object:" | result |
|---|---|
| world point | `Effect CREATE_POINT` at that point, bound to the input's revision |
| Enter / whitespace text | `Cancelled`, "Point cancelled" |
| Cancel (Esc) | `Cancelled`, "Point cancelled" |
| outcome APPLIED(label) | `Done`, "Created <label>" |
| outcome FAILED(reason) | `Failed`, "Error: <reason>" |

## `Delete` (#234, native-adapter slice)

MEASURED from `commands.py` `DeleteCmd`: one OBJECTS_MULTI step "Select objects to
delete:", `preselect_names = 1`, `cancel_on_empty_set`.

| input | result |
|---|---|
| a preselection at create | `Effect DELETE_OBJECTS` at once, carrying the selected names |
| typed name(s), then Enter | "<name> added (n so far) -- press Enter when done", then the effect |
| Enter with nothing selected / Esc | `Cancelled`, "Delete cancelled" |
| outcome APPLIED(count) | `Done`, "Deleted <count> object(s)" |

The names are read with `nc_session_effect_names` (NUL-separated, read-only, CAPACITY
retry like replies). APPLIED's text is the removed count in canonical decimal, no more
than the names. The revision advances exactly when the count is nonzero. Control-point
deletion stays in the host, which never opens a native session for it. OURS: names typed
at the step are deleted. The Python `DeleteCmd.execute` re-reads the live selection, so it
ignores typed names, contrary to its own step's documented contract.

## `Hide`, `Lock`, `Show`, `Unlock` (#234, native-adapter slice 3)

MEASURED from `commands.py` (`HideCmd`/`LockCmd`: one OBJECTS_MULTI step,
`preselect_names = 1`, `cancel_on_empty_set`, `silent_empty_cancel`; `ShowCmd`/`UnlockCmd`:
no steps) and Research13 #160/#161/#181 for the counted wording.

| command | effect | APPLIED(count) message |
|---|---|---|
| Hide / Lock | `HIDE_OBJECTS` / `LOCK_OBJECTS`, carrying the set's names | none (silent) |
| Show | `SHOW_HIDDEN`, no names | "Showing one hidden object." / "Showing n hidden objects." / "No objects are hidden." |
| Unlock | `UNLOCK_LOCKED`, no names | "Unlocking one object." / "Unlocking n objects." / "No objects are locked." |

These are attribute edits. The host journals them, the next observed capture publishes
them, and APPLIED needs only `revision >= effect_revision`. An empty Hide/Lock confirm
cancels silently.

OURS, deliberate differences from the Python commands (a native session only exists when
the adapter is enabled):
- Names typed at the set step are honored. The Python `execute` re-reads the live
  selection and so ignores them.
- Show/Unlock act on each Hidden/Locked object. Python re-resolves each such object by
  name, which also touches same-named objects in another mode.

## `Move` (#234, transform slice)

MEASURED from `commands.py` `MoveCmd` / `_FromToTransformCmd`:
- Steps: the object set; "Point to move from. Press Enter to use bounding box center:";
  "Point to move to:". Options are `Vertical`, `Normal` and `SubCrv`.
- `Vertical` is implemented through a data-driven `ModeSwitch`. It re-kinds the last step
  to `DistanceOrPoint`: a typed signed distance, or a point whose component along the
  CPlane normal is used. The normal comes from the latest input's CPlane, like Python's
  `_plane`.
- `Normal` and `SubCrv` are declared only, so the base refusal answers them.
- The effect is `TRANSLATE_OBJECTS`. Its names are the set, and the vector (to - from, or
  the normal component) is carried in the reply/claim `point`. APPLIED(count) reports
  "Moved <n> object(s)".
- The host supplies the Enter default (the selection's tight bounding-box centre) as a
  picked point, exactly as Python's `_enter_default` substitutes it.

OURS: the typed effect/outcome records, request ordering, revision rules,
"Error: the document refused the change" when no reason is given, and the explicit
`NC_UNSUPPORTED` refusals.

## Base protocol (#205)

MEASURED parity: `tests/protocol.rs` replays traces captured from the real Python
`Command` (bundled interpreter, 2026-12-01) and matches every prompt and message.

- **Options.** MODE/TOGGLE/ENUM/VALUE, inline `Name=Value`, a bare toggle flips, and a
  bare ENUM/VALUE opens the value sub-prompt (Enter there leaves the value unchanged).
  Ambiguous and invalid values re-prompt. Names are resolved by `pure_core`'s
  `options_owned`, prompts are assembled by `options_prompt`.
- **2 versus 2Point.** At a NUMBER/DISTANCE step a typed number is the value; `2P` is
  the option. At a point step a bare number is refused with the parser's
  distance-constraint message.
- **Steps.** Fixed and variable steps. Typed coordinates are read in the active CPlane,
  with relative forms from the last point. DISTANCE takes a number or a point measured
  from the base. Invalid input re-prompts. Empty Enter on a fixed step cancels; on a
  variable or zero-step command it executes. An unknown option on a zero-step command
  finishes.
- **Selection.** `objects` takes the first selected object or a typed name.
  `objects_multi` accumulates names, confirms the typed set or the selection on Enter,
  and reports "Nothing selected" (or cancels when `cancel_on_empty_set`). The
  `NC_REPLY_CLEAR_SELECTION` flag is set only before another set step. Preselection
  fills leading name/set steps at `begin`.
- **Execute is an effect.** Catalog `Point` produces `CREATE_POINT`. Rust-level
  non-catalog descriptors produce a typed `Execute(args)` effect, which never reaches
  the C ABI.

## Not implemented yet (refused, never approximated)

- **Command-specific hooks.** `on_mode` keeps the base "the X option is not implemented
  yet" reply; `on_option_set`, `on_point`/autoclose, `_enter_default`, Circle's pending
  size value and curve sub-object inputs are not ported. A pick at a step a click
  cannot answer returns `NC_UNSUPPORTED`. Descriptor option names must be ASCII.
  Python `float()` of a non-ASCII decimal digit is refused (OURS).
- **No Undo here.** This crate creates no Undo record and has no Undo stack, and it must
  never get one. For `Point`, the host's existing Undo owner records the effect (see
  below).
- **No document mutation.** The host performs effects against the real document (#234).

## Point activation and its publication boundary

`PointCmd.feed` opens its own record in the existing Undo owner (`ctx.begin_undo`). The
publication order is:

1. Insert the point (`ctx.add_geometry`).
2. Acknowledge APPLIED natively, at the new registry revision.
3. Finalize the record (`ctx.end_undo`).

`Command._recorded` only *abandons* history on an exception, and abandoning does not
roll the document back. So any failure after the effect starts is unwound by `_unwind`.
While the line's record is still open, it restores a pre-insertion `model.snapshot()`
through Undo's own restore path (`validate_restore` + `_restore_document`). It also
restores the display-name counter and the "last created" bookkeeping, clears a capture
this line made, and abandons the record if Point opened it (or closes its nesting level
if not). Finally it destroys the native session. The covered failures are: insertion
raising, insertion followed by an exception, acknowledgement failure, and Undo
finalization failure.

A rollback is itself a document change, so the effect cannot be reported FAILED at its
base revision. Destroying the session abandons it instead. Native revision validation
*detects* an inconsistent outcome; it does not by itself make partial publication
impossible. The rollback above is what prevents it, within these limits:

- If finalization fails *after* the Undo owner already committed the record, the
  committed change is kept with its own record. It is not restored.
- A rollback that itself fails propagates with the original error chained to it. It is
  never hidden.

`spike/test_native_point_pilot.py` (actual Blender host, 45 checks) covers all of this.
It also covers a nested enclosing record and a Redo entry surviving every failure, and it
fails against the earlier abandon-only implementation.

## Qualification status

- **Linux:** the actual host is qualified. The full gate and the Blender pilot run
  against the gate-built application-core artifact.
- **Windows and macOS:** the export lists and build-stage probes are updated, and the
  synthetic PE/manifest tests pass. That is NOT platform qualification: no Windows or
  macOS build has run with this change. Releasing for those platforms needs a native
  build plus a run of the pilot there.
- **Fail-closed startup:** `native_command` refuses a library without `nc_abi_version() ==
  1` and all `nc_*` exports. `Point` then raises a `CommandError` naming the missing
  exports, and never falls back to Python.

## Tests

```bash
cargo +1.95.0 test --manifest-path native/command_core/Cargo.toml --offline --locked
```

`tests/protocol.rs` covers the #205 traces. `tests/sessions.rs` covers the full contract through the exported functions: malformed
records and buffers, invalid handles, stale revisions, request ordering, capacity retry,
cancellation, failed and cancelled effects, destruction while an effect is pending, and
eight concurrent independent sessions. `tests/limit.rs` runs in its own process and owns
the bounded table. `tests/abi.c` links the release static archive from C.

The producer mutations below were each confirmed RED and then restored GREEN: an
applied outcome that does not advance the revision; a failed outcome that publishes a
revision; a duplicate request admitted; a stale revision admitted; a point finishing
before acknowledgement; input admitted while an effect is pending; state published
before the reply is delivered; a reused handle generation; and an unchecked message
capacity. A second set of protocol and ABI mutations was also each RED then restored
GREEN: confirm always clears the selection; Enter leaves the option sub-prompt open; a
bare toggle doesn't flip; a distance step never reads a typed number; empty Enter
executes; preselection skips name steps; relative points lose their base; the CPlane
normal or relative-vector term is dropped; an ambiguous option resolves silently; an
unknown option runs a zero-step command; the accumulation message drifts; the host
CPlane origin is ignored; the host model unit is ignored; the clear-selection flag is
dropped. `numeric_input_wins` mirrors Python but is currently redundant with the
resolver's digit guard, so no input can expose its removal.
