# Narwhal command core — native command sessions, ABI 1

> **Historical note.** Written while the application ran inside a host with a scripting runtime that has since been removed. Kept as an engineering record; it does not describe the current application. See the [technical reference](../../docs/technical-reference.md).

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
- Shipped inside the application-core library, which re-exports exactly the nine `nc_*`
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
- **Exact curve input.** `nc_session_feed_curve` feeds one named document curve as its
  NURBS form (`NcCurveInput`, kind `NC_INPUT_NURBS_CURVE`): degree 1..31, rational flag,
  openNURBS knots and homogeneous control points, at most 65,536 of them. The record is
  validated in full before any session sees it; a malformed one returns `NC_MALFORMED`
  with its refusal by name in the reply message. A non-curve or a curve with no NURBS
  form is reported by flag with no arrays. Only a session whose state asks for curves
  accepts it; anywhere else it is `NC_UNSUPPORTED`. Measurement then happens on the exact
  curve in Rust, never on host samples.
- **Exact curve output.** `nc_session_effect_curve` reads one curve of a pending effect, or
  of the session's live preview (request = effect = 0), as exact NURBS data validated by the
  same rules, plus a class hint (`NC_OUT_CURVE_LINE/ARC/POLYLINE/NURBS`, refused when the data
  contradicts it) and a join hint (`NEW`, `MERGE` = replaces the source, `JOINED` with a
  group). A `NC_OUT_CURVE_SOURCE` entry has no data and stands for the source curve itself.
  No family produces curves yet.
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
- `Normal` replaces steps 1.. with "Select surface for normal direction:" (`Objects`),
  "Point on surface for normal direction:" (`Point`), and "Point to move to:"
  (`DistanceOrPoint`). Precondition refusals (before objects selected, after the from point,
  combined with `Vertical`) answer natively. At the surface-point step, the host supplies
  the resolved surface foot point (`INPUT_POINT`) and unit normal (`cplane.zaxis`), and
  displacement is computed via `narwhal_pure_core::transform_normal`.
- `SubCrv` is declared only and refuses with `MoveCmd.subcrv_refusal`
  ("Move: SubCrv is not implemented yet (Move transforms document objects rather than an ephemeral sub-curve)").
- The effect is `TRANSLATE_OBJECTS`. Its names are the set, and the vector (to - from, or
  the normal component) is carried in the reply/claim `point`. APPLIED(count) reports
  "Moved <n> object(s)".
- The host supplies the Enter default (the selection's tight bounding-box centre) as a
  picked point, exactly as Python's `_enter_default` substitutes it.

OURS: the typed effect/outcome records, request ordering, revision rules,
"Error: the document refused the change" when no reason is given, and the explicit
`NC_UNSUPPORTED` refusals.

## `Line` (#219, Point/Line family)

MEASURED from `commands.py` `LineCmd` (traces captured in the Blender host, 2026-12-03):
steps "Start of line:" / "End of line:" (both points), options `BothSides` (toggle) then
the modes `Normal Angled Vertical FourPoint Bisector Perpendicular Tangent Extension`.

| input | result |
|---|---|
| two points (typed, relative, CPlane, or picks) | `Effect CREATE_LINE` start -> end |
| `BothSides` on (plain line) | first prompt "Middle of line:"; the start is mirrored, `2 * p1 - p2` |
| `Vertical` before the start | "Line: Vertical mode -- pick the start, then the end or a length."; start point, then typed length or point projected onto the active CPlane normal (`BothSides` mirrors across start) |
| `Angled` before the start | base start, base end, `Pivot angle:` (degrees about the CPlane normal), then typed length or point projected onto the rotated direction |
| `FourPoint` before the start | base start, base end, `Start of line:`, then typed length or point projected onto the base direction |
| `Bisector` before the start | `Start of bisector line:`, `Start of angle to bisect:`, `End of angle to bisect:`, then typed length or point projected onto the angle bisector |
| zero-length end (plain or any native mode) | re-prompts "End of line" with no message |
| degenerate base / zero arm / 180-degree bisector | `Cancelled`, Python's exact refusal ("Line: the base line has no length", "Line: an arm of the angle has no length", "Line: a straight (180 degree) angle has no single bisector") |
| Enter / Esc | `Cancelled`, "Line cancelled" |
| Normal/Perpendicular/Tangent/Extension before the start | `NC_UNSUPPORTED`, nothing changed: the host runs the Python compatibility path (curve/surface queries) |
| any mode after the start | "Line: <mode> is chosen before the start point" |
| outcome APPLIED(label) | `Done`, "Created <label>" (the revision must advance) |

The two ends are read with `nc_session_effect_points` (read-only, CAPACITY retry, refused
like `nc_session_effect_names`); the reply/claim `point` is the start. Live step index,
active mode, `BothSides` toggle, collected args, and resolved `(axis_origin, axis_dir)` at
the `End of line:` step are read with `nc_session_line_state` (`NcLineState`) for host
preview, `axis_constraint`, and pick-constraint consumers. OURS: a line whose ends or length
are not finite is refused ("Line: the line is not finite"); Python builds a NaN curve there.

## `Copy` (#224)

MEASURED from `commands.py` `CopyCmd` (traces captured in the Blender host, 2026-12-03):
the object set (preselection fills it), "Point to copy from. Press Enter to use bounding
box center:" and a REPEATED "Point to copy to:" step. Options `Vertical InPlace
FromLastPoint UseLastDistance UseLastDirection`.

| input | result |
|---|---|
| a TO point (typed or picked) | collects `to - from`, "pick another point to copy to, or Enter to end"; the prompt becomes "Point to copy to. Press Enter when done" |
| Enter at the TO step | `Effect COPY_OBJECTS`: the set's names x the collected vectors (`nc_session_effect_points`) |
| Enter with no TO point | `Cancelled`, "Copy: no destination point given" |
| Esc | `Cancelled`, "Copy cancelled" (nothing was created) |
| `Vertical` | constrains copy vectors to the active CPlane normal component ("Copy: Vertical -- copies are constrained along the CPlane normal"); clears `InPlace` |
| `InPlace` | with objects selected, immediately emits `COPY_OBJECTS` with `[0, 0, 0]`; before selection, arms in-place mode and executes as soon as selection completes |
| `FromLastPoint` / `UseLastDistance` / `UseLastDirection` | toggles applied at collection time in `CopyCmd._normalised_destination`'s exact float evaluation order |
| outcome APPLIED(names) | `Done`, "Created <n> copy(ies): <names>"; the text is the display names joined by ", " |

The host supplies the FROM Enter default (the selection's bounding-box centre) as a
picked point, as for Move. OURS: names typed at the set step are honored (Python's
`execute` re-reads the live selection); a relative TO point is read from the previous TO
point (Python reads it from the previous copy vector); a non-finite vector re-prompts.

## `Rotate`, `Scale`, `Mirror` (#225-#227)

MEASURED from `commands.py` (`RotateCmd`, `ScaleCmd`, `MirrorCmd`; traces and matrices
captured in the Blender host on 2026-12-03). Each command takes the set first. Then:
- Rotate asks for the centre, then an angle or a first reference point.
- Scale asks for the base point, then a factor or a first reference point.
- Mirror asks for the start and end of the plane.

A reference point adds "Second reference point". For Scale that step takes a new size or a
point.

The matrix is computed here with Python's exact float evaluation order
(`_rotation_m3`/`_affine`, `_mirror_xform`, and openNURBS `ScaleTransformation` for
`r3.Transform.Scale`). `tests/sessions.rs` pins ten of Python's own matrices bitwise.

| outcome | effect |
|---|---|
| Rotate / Scale / Mirror (`Copy=No`, `Rigid=No`) | `TRANSFORM_OBJECTS` (10), in place; APPLIED(count): "Rotated/Scaled <n> object(s)" |
| Rotate (`Copy=Yes`) / Mirror (`Copy=Yes`, default) / Scale (`Copy=Yes, Rigid=No`) | `COPY_TRANSFORMED` (11); APPLIED(names): "Mirrored/Scaled <n> copy(ies): <names>" |
| Scale (`Rigid=Yes`, `Copy=No` / `Copy=Yes`) | `RIGID_TRANSFORM_OBJECTS` (13) / `COPY_RIGID_TRANSFORMED` (14); APPLIED: "Moved <n> object(s) rigidly" / "Moved <n> copy(ies) rigidly: <names>" |
| Scale Enter at the factor prompt | default factor 1 natively (the host substitutes its sticky factor as text) |
| zero factor, base-point reference, reference on the axis, degenerate plane | finishes with Python's refusal ("Scale: a scale factor of 0 would collapse the objects to a point", ...) |
| Mirror 3Point / Copy / XAxis / YAxis / ZAxis / Object | Native mirror plane and copy policy; Object consumes a host-resolved exact planar surface frame |
| Rotate `UseLastCenter` | host supplies its sticky centre as a picked point, or native policy reports the named missing-centre refusal |
| SubCrv | "<Command>: the SubCrv option is not implemented yet" (as in Python) |

`nc_session_effect_points` returns the matrix as four columns (the bottom row is 0 0 0 1),
then the command's defining points (Rotate: its centre, for the host's `UseLastCenter`).
`TRANSLATE_OBJECTS` (7) is kept for Move: it is TRANSFORM_OBJECTS with a translation.
OURS: a non-finite matrix is refused ("<Command>: the transform is not finite").

## `Circle` (#220)

MEASURED from `commands.py` `CircleCmd` (traces and stored geometry captured in the Blender
host, 2026-12-04): steps "Center of circle:" (point) and "Radius:" (distance), options
`Deformable=No 2Point 3Point AroundCurve FitPoints Tangent Vertical Radius/Diameter=Radius
Orientation Circumference Area`.

| input | result |
|---|---|
| centre, then a typed number, a typed (absolute/relative/CPlane) point or a pick | `Effect CREATE_CIRCLE` (12) in the CPlane of the radius input |
| `Radius/Diameter`, bare `"diameter"`/`"radius"`, `Circumference`, `Area` (inline, sub-prompt, or parked before centre) | native size conversion (`d/2`, `c/(2*pi)`, `sqrt(a/pi)`) into `CREATE_CIRCLE` |
| `2Point` / `3Point` (before first point) | native diameter circle / 3-point circumcircle into `CREATE_CIRCLE`; coincident/collinear or late choice refused |
| `Vertical` (before first point) | native vertical plane `[u, n]`, Enter keeps prompt, typed number locks radius, pick sets direction; `APPLIED` reports `"Created <label> (vertical, r=<_num>)"` |
| "2" at the radius | the radius, never a prefix of 2Point; at the centre it is the distance-constraint refusal |
| a typo / an out-of-range number | re-prompts with the parser's message |
| radius <= 0 (typed, or a pick at the centre) | finishes "Radius must be positive", nothing created |
| Enter at the centre / Esc | `Cancelled`, "Circle cancelled" |
| Deformable, AroundCurve, FitPoints, Tangent (any step), and Orientation at the plain Radius step | `NC_UNSUPPORTED`, nothing changed: the host replays the lines into the Python `CircleCmd` |
| Orientation before centre or in 2Point/3Point/Vertical | refused natively with Python's message |
| outcome APPLIED(label) | `Done`, "Created <label> (r=<%g radius>)" (or `(vertical, r=...)` for Vertical; the revision must advance) |

`nc_session_effect_points` gives `{centre, frame x, frame y, {radius, 0, 0}}`; the reply/claim
`point` is the centre. The frame is the active CPlane's x and y axes at the input that
supplied the radius (Python reads `_active_cplane(ctx)` in `execute`), or the 3Point/Vertical
frame for those modes. The Enter default `Radius <r>` is `_StickySizeMixin` state the Python
Sphere/Cylinder/Cone share, so the host shows it and feeds it as typed text on Enter (as
Scale's factor default, except in Vertical mode where Enter keeps the prompt); Enter that
reaches the session cancels. `_NativeCircleCmd` projects accepted native points and mode flags
for `preview.segments`, so the rubber-band preview renders in native mode too. OURS: a
non-finite circle (a radius that overflows) is refused ("Circle: the circle is not finite");
Python builds a non-finite curve.

## Reserved ABI numbers (gate 31)

Several command-family PRs (#562/#610 Box, #563/#611 Cylinder, #607 Arc, #608 Ellipse,
#609 ExtrudeCrv, #612 Polygon, #613 Boolean, #617 Loft, #618 Fillet/Chamfer, #415 Rectangle) each claimed
`NC_COMMAND` 14 and `NC_EFFECT` 13, and effect kinds 13 and 14 already belong to the
base's rigid transforms. The numbers below are reserved so they can land in any order. They
are **not implemented**: `CommandId::from_raw` refuses them, so `nc_session_create` returns
`NC_UNSUPPORTED`, and no session emits a reserved effect kind. A PR that implements a
family adds its variant with exactly this value and removes its rows from
`RESERVED_COMMAND_IDS` / `RESERVED_EFFECT_KINDS` in `src/engine.rs`.

| Family | `NC_COMMAND_*` | `NC_EFFECT_*` |
|---|---|---|
| Box | 14 `BOX` | 15 `CREATE_BOX` |
| Cylinder | 15 `CYLINDER` | 16 `CREATE_CYLINDER` |
| Arc | 16 `ARC` | 17 `CREATE_ARC` |
| Ellipse | 17 `ELLIPSE` | 18 `CREATE_ELLIPSE` |
| ExtrudeCrv | 18 `EXTRUDE_CRV` | 19 `EXTRUDE_CRV` |
| Polygon | 19 `POLYGON` | 20 `CREATE_POLYGON`, 21 `CREATE_POLYGON_POLYLINE` |
| Boolean | 20 `BOOLEAN_UNION`, 21 `BOOLEAN_DIFFERENCE`, 22 `BOOLEAN_INTERSECTION` | 22 `BOOLEAN_UNION`, 23 `BOOLEAN_DIFFERENCE`, 24 `BOOLEAN_INTERSECTION` |
| Loft | 23 `LOFT` | 25 `CREATE_LOFT` |
| Fillet/Chamfer | 24 `FILLET_EDGE`, 25 `CHAMFER_EDGE` | 26 `FILLET_EDGES`, 27 `CHAMFER_EDGES` |
| Rectangle (#320, implemented) | 26 `RECTANGLE` | 28 `CREATE_RECTANGLE` |
| Plane (#713, implemented) | 27 `PLANE` | 29 `CREATE_PLANAR_SURFACE` |
| Pipe (#231, implemented) | 28 `PIPE` | 30 `CREATE_PIPE` |
| Revolve (#52, implemented) | 29 `REVOLVE` | 31 `CREATE_REVOLVE` |
| Array (#006, implemented) | 30 `ARRAY` | 32 `CREATE_ARRAY` |
| ArrayPolar (#705, implemented) | 31 `ARRAY_POLAR` | 33 `CREATE_ARRAY_POLAR` |
| Divide (implemented) | 32 `DIVIDE` | 34 `CREATE_DIVIDE` |
| Extend (implemented) | 33 `EXTEND` | 35 `CREATE_EXTEND` |
| Split (implemented) | 34 `SPLIT` | 36 `CREATE_SPLIT` |
| ArrayLinear (implemented) | 35 `ARRAY_LINEAR` | 37 `CREATE_ARRAY_LINEAR` |
| Fillet (curves, implemented) | 40 `FILLET` | 39 `CREATE_FILLET_CURVES` |
| Chamfer (curves, implemented) | 41 `CHAMFER` | 40 `CREATE_CHAMFER_CURVES` |
| Trim (curves, implemented) | 43 `TRIM` | 42 `TRIM_CURVES` |
| Offset (curve, implemented) | 44 `OFFSET` | 43 `CREATE_OFFSET_CURVE` |
| Join (implemented) | 42 `JOIN` | 41 `JOIN_CURVES` |

Scale2D, Scale1D and Rotate3D take commands 36-38 and reuse the transform effects. Trim's effect
resolves with `NC_TRANSITION_CONTINUE` (6): the outcome is accepted and the session keeps prompting
for the next pick; Enter after a trim ends it with `DONE`. The next free values are recorded in the
shared id ledger (command 45, effect kind 44 at the time of writing).

Fillet and Chamfer (curves) choose two curves (a click also gives its pick point), then ask for
each curve's exact data (`NC_CORNER_ROLE_CURVES`; a joined curve's segments first, flagged
`NC_CURVE_SEGMENT_START | NC_CURVE_SEGMENT_END`). Rust picks the segment, solves the corner, trims
(openNURBS `Trim`), extends and joins; the effect row 0 is `[action_a, action_b, flags]` and the
exact output curves come in groups (0/1 replace each curve, 2 is the new arc or line).

## `Pipe` (#231)

`Pipe` owns its rails (`Multiple` turns the single pick into a set), `Cap` (default Flat),
`Thick` (two walls; settable only before the radii), `Diameter/Radius` (switching rescales the
sizes already entered so their physical size is kept), `ShapeBlending`, the start/end radius
steps with their Enter defaults (start 1, or 2 as a diameter; end = start; Thick's second start
= half the first) and the loop "Point for next radius. Press Enter for none:". A point there is
projected on the first rail by the host (`NC_INPUT_CURVE_POINT`, text `"t,d,0"`), then its size
is asked (with Thick both wall sizes, in either order); stations sort along the rail and a
duplicate or rail-end station is refused. Esc at that loop builds the pipe
(`NC_PIPE_ESCAPE_COMMITS`). `FitRail=Yes` (`NC_PIPE_EFFECT_FIT_RAIL`) asks the host to fit each
rail to one smooth curve. `ChainEdges` collects surface edges until Enter, as in Sweep1
(`Session::sweep_chain`), and names them as one rail, joined by `|`. `Output=SubD` is refused by
name, adding nothing. Validation is
`narwhal_pure_core::pipe_options`; the host builds each rail with the exact OCCT pipe
(a line rail is one cylinder face, an arc rail one torus face) and never a faceted fallback.

## `Array` (#006)

`Array` owns the X/Y/Z counts (Enter = the last counts, kept by the session registry across
sessions), the spacing steps they imply ("Unit cell or X spacing" when X and Y both repeat),
the unit cell from two corners or a typed length, the Y/Z Enter defaults, "Press Enter to
accept", the zero-spacing, 1 x 1 x 1 and Z-level refusals and the exact offset of every copy
along the active CPlane axes. The host copies the objects to those offsets in one Undo record.

## `ArrayLinear`

`ArrayLinear` owns the count (`Number of items <n>:`, Enter = the last created array's count,
original included; below 2 refused, non-whole asked again), the two reference points with the
`Number` and `Preview` options, the live-preview copy offsets for the cursor
(`nc_session_array_linear_preview`) and the exact offset of every copy, k times the reference
vector. The second point creates at once. `Number`/`Preview` are remembered only after the host
acknowledges a created array. The host copies the objects in one Undo record.

## `ArrayPolar` (#705)

`ArrayPolar` owns the centre (Enter = the CPlane origin), the item count (a non-whole count is
asked again silently, below 2 is refused by message), the fill angle (Enter = 360), "Press Enter
to accept", the zero-fill refusal and the exact rigid transform of every copy about the active
CPlane normal (`narwhal_pure_core::array_polar_spec`). The host copies the objects in one Undo
record.

## `Divide`

`Divide` owns the curve selection, the number (segment count, or a length / chord length after
the `Length` / `EqualChordLength` modes, which relabel the prompt), `Split`, `DeleteRemainder`,
`MarkEnds`, `GroupOutput`, the Split-with-SubCrv refusal and every refusal of the number. Once
the number is in, the session asks for curves (`NC_DIVIDE_ROLE_CURVES`): the host feeds each
selected object's exact NURBS form with `nc_session_feed_curve`, and Rust solves the stations on
it -- arc-length inversion (`ArcLengthTable`) or the equal-chord walk, to 1e-12 of the length --
plus the cut parameters (a closed curve is also cut at its seam), the shorter last piece to drop
and the MarkEnds duplicate check. At `NC_DIVIDE_ROLE_SUBCRV` the host runs the shared sub-curve
picker and feeds the source curve's name. The host adds the points, splits the curves at the
given parameters and groups the output in one Undo record.

## `Extend`

`Extend` owns the phases (boundary objects or a typed length, then the curves until Enter, each
extended at the end nearest its pick; Enter with no boundary starts dynamic extend), `Type`,
`Join`, Undo of the last curve, and every refusal. Each object answer (its pick sent as
`INPUT_TEXT_CURSOR`) is followed by `NC_EXTEND_ROLE_CURVES`: the host feeds a polycurve's first
and last segments (`NC_CURVE_SEGMENT_*`) and then the whole curve, with the `NC_CURVE_KIND_*`
class hints (`NC_CURVE_MISSING` for an unknown name). Rust builds the extension on that data --
a merged line or polyline, a same-radius arc on the same circle (`ON_Arc::GetNurbForm` exactly),
or a tangent line or arc joined beside the curve -- and solves a boundary length on the exact
tangent line or circle with `pure_core::curvex::curve_curve_hits`. `Type=Smooth` and `Natural`
on a free-form end are refused by name. The effect's exact curves come from
`nc_session_effect_curve`; the host rebuilds, joins and replaces them in one Undo record. When
nothing extends there is no effect. `nc_session_set_document_tolerance` gives the session the
document tolerance first.

## `Revolve` (#52)

`Revolve` owns the profile, the axis (Enter at its end steps one unit along the active CPlane
Z), the start angle (Enter 0) and revolution angle (Enter 360; zero or beyond one turn
re-prompts), `FullCircle` (commits as soon as the axis exists, keeping an entered start),
`DeleteInput`, `SplitAtTangents` and the refused `Output=SubD` / `Deformable=Yes`. A pick at
an angle step is fed as `NC_INPUT_CURVE_POINT` with the angle's zero direction (axis toward the
profile) as its vector; the angle about the axis, measured from the start angle for the
revolution, is computed here. The host builds the exact OCCT surface of revolution (a line
parallel to the axis is one cylinder face, an offset circle a full turn one torus face) and
publishes it, with `DeleteInput`'s removal, in one Undo record.

## Mode families: `nc_mode_plan` (#729, #730)

`HideSwap`, `LockSwap`, `ShowSelected` and `UnlockSelected` are decided natively by one
stateless export over a snapshot of object modes (`src/other_commands/mode_plan.rs`). It
drives the V1 sessions in `other_commands/mode_swaps.rs` and `other_commands/selected_modes.rs`
and answers the selected forms' resolution service from the same snapshot. The host reads
each object's Mode, maps names to rows, writes the planned modes after `note_change` (one
Undo record) and prints the returned message. These commands take no `NC_COMMAND` ID.

| call | result |
|---|---|
| swap, BEGIN | READY (both directions at once; the third state and other modes untouched), or NO_CHANGE "No visible or hidden objects to swap." / "No unlocked or locked objects to swap." |
| ShowSelected BEGIN, nothing hidden | NO_CHANGE "No objects are hidden." (no prompt) |
| selected BEGIN, a preselected row in the state | READY on those rows only, "Showed n object(s)" / "Unlocked n object(s)" |
| selected BEGIN, otherwise | PROMPT |
| selected CONFIRM | READY on the chosen rows in the state, or silent NO_CHANGE |

Rows sharing a display name are each decided from their own Mode (OURS).

## `PlanarSrf`: `nc_planarsrf_plan` (#715)

`PlanarSrf` is decided natively by one stateless export over the resolved selection
(`src/other_commands/planarsrf_plan.rs`), which drives the V1 session in
`other_commands/planarsrf.rs`. The host resolves each selected name to a curve (a document
query) and passes one row per item (`NC_PLANARSRF_CURVE`, `NC_PLANARSRF_CLOSED`); it builds
the exact planar surfaces (`bridge.make_planar_srf`) only from the rows the plan sends, adds
them in its one Undo record, and prints the returned message. It takes no `NC_COMMAND` ID.

| call | result |
|---|---|
| PLAN, no curve | DONE "PlanarSrf: select planar curves" |
| PLAN, no closed curve | DONE "No faces were made. Curve must be closed and planar." (MEASURED) |
| PLAN, otherwise | BUILD: every curve row (open ones too: the builder refuses the batch by name) |
| RESULT, `built` > 0 | DONE, silent, or "Not curves, ignored: <names>" |
| RESULT, `built` = 0 | DONE "PlanarSrf: exact service built no surfaces" (OURS) |

## `Dir`: `nc_dir_plan`

`Dir` is decided natively by one stateless export (`src/other_commands/dir_plan.rs`): which
options are offered, what an option or typed text means, and every message. The host samples
the exact geometry, draws the arrows and flips inside its one Undo record.

## Layer commands: `nc_layer_plan`

ChangeToCurrentLayer, CopyToLayer, MatchLayer, SetLayerToObject, OneLayerOn, OneLayerOff,
DupLayer and SelLayerNumber are decided by one stateless export (`src/layer_commands.rs`).
The host sends the layer table, the current layer, one row per named object (layer,
hidden/locked, chosen/picked) and the typed answers; the reply lists the objects to move or
copy, layer on/off changes, the layer to make current, a layer to create, rows to select and
the report line. The host applies it inside its one Undo record (none when nothing changes);
copies go through the exact copy path, so analytic masters and recipes are duplicated.

## `Rectangle` modes (#320, #556, #564)

All six Rectangle options run natively (`src/rectangle.rs`): the default corners,
`3Point`, `EdgeMidpoint`, `Vertical`, `Center`, `AroundCurve` and `Rounded`. EdgeMidpoint
solves its corners with `narwhal_pure_core::primitive_modes::solve_rect_edge_midpoint`.
AroundCurve takes the frame perpendicular to the curve tangent from
`narwhal_pure_core::picture_frame::perpendicular_curve_basis`, with the CPlane normal as
the up hint. The host only resolves the selected curve, snaps the centre pick onto it,
and feeds `NC_INPUT_CURVE_POINT` (7): `point` is the curve point and `text` is the tangent
as `"x,y,z"`. Every other session refuses that input kind as MALFORMED.
`nc_session_rectangle_state` reports the whole step list (`steps`, `step_count`,
`step_index`), so the host can show every prompt and each step's kind.

## `Box` modes (#221)

`Box` takes two corners, or a corner with a typed length and width, and then a height (#487).
Its options are chosen at the first prompt, before the first point:

- `Diagonal`: two opposite corners of the solid. There is no height step.
- `3Point`: two adjacent corners of the base, then a point on the opposite side.
- `EdgeMidpoint`: the midpoint and an end of the first edge, then a point on the opposite side.
- `Vertical`: an edge and a height, which make a base standing on the CPlane, then how far the
  box grows from it. A negative number, or a pick or cursor on that side, goes down or to the
  right of the edge.
- `Center`: the centre and a corner of the base.

`src/rectangle.rs` (`Family::Box`) collects the base and `RectangleState::box_base` gives its
corners and frame. `CREATE_BOX` carries that frame in place of the CPlane, so a host needs
nothing new. The base lies at the elevation of the first point. An answer that leaves no base
is refused and asked for again. `nc_session_rectangle_state` stays `NC_UNSUPPORTED` for Box.

## `BooleanUnion`, `BooleanDifference`, `BooleanIntersection` (#228)

MEASURED from `commands.py` (`_BooleanCmd`, `BooleanUnionCmd`, `BooleanDifferenceCmd`,
`BooleanIntersectionCmd`):
- `BooleanUnion` (20): one `OBJECTS_MULTI` step "Select surfaces or polysurfaces to union:", `preselect_names = 1`,
  `cancel_on_empty_set = false`, option `DeleteInput=Yes`.
- `BooleanDifference` (21): two `OBJECTS_MULTI` steps ("Select surfaces or polysurfaces to
  subtract from:" / "... to subtract with:"), `preselect_names = 1`, `cancel_on_empty_set = false`,
  options `DeleteInput=Yes` and `DeleteCutters=No`. Setting `DeleteCutters=Yes` while
  `DeleteInput=No` is refused without mutating `DeleteCutters`
  ("BooleanDifference: DeleteCutters requires DeleteInput=Yes").
- `BooleanIntersection` (22): two `OBJECTS_MULTI` steps ("Select first set of surfaces or polysurfaces:" /
  "Select second set of surfaces or polysurfaces:"; Enter with no second set intersects a first set of two or more), `preselect_names = 1`, `cancel_on_empty_set = false`,
  option `DeleteInput=Yes`.

| input / outcome | result |
|---|---|
| empty Enter with nothing selected | stays on prompt, "Nothing selected" |
| Esc | `Cancelled`, "<Name> cancelled" |
| Union / Intersection with < 2 deduplicated operands | `Cancelled`, "<Name> needs at least two objects (<n> given)" |
| Difference with empty targets or cutters (after stripping targets from cutters) | `Cancelled`, "BooleanDifference needs target and cutter sets -- nothing changed" |
| valid sets | `Effect BOOLEAN_UNION` (22) / `BOOLEAN_DIFFERENCE` (23) / `BOOLEAN_INTERSECTION` (24) |
| outcome APPLIED(names) | `Done`, "Created <names>" (revision must advance; names `", "`-separated, non-empty) |
| outcome FAILED(reason) | `Failed`, `<reason>` verbatim (revision must equal base revision: no partial publication) |

`nc_session_effect_names` returns the ordered, deduplicated operand names (for Difference:
targets followed by cutters). `reply.point` / `claim.point` (and `nc_session_effect_points`)
carries `{target_count, delete_input ? 1.0 : 0.0, delete_cutters ? 1.0 : 0.0}`. The host performs
the exact OCCT boolean through the existing kernel route inside one Undo record and acknowledges
APPLIED or FAILED.

## `FilletEdge` and `ChamferEdge` (#232)

MEASURED from `narwhal3d/solid_commands.py` (`_EdgeBevelCmd`). The session owns the whole
command: the phase, every option, the selected edges and their `(r0, r1)` size laws, and the
publication policy (`narwhal_pure_core::bevel_options::plan_trim_and_join`). Nothing is handed
back to Python (`NC_UNSUPPORTED` is never returned). The host answers geometry queries that need
the exact solid (is this an edge, what is its chain, which edges has this face, what does this
recipe hold) and feeds the edges back as typed operations.

`nc_session_bevel_state` (`NcBevelState`) reports the state; a host never reads it from prompt
or message text. `NC_INPUT_POINT` is `{edge_id, NC_BEVEL_OP_*, value}`:

| operation | effect |
|---|---|
| `ADD`, `REMOVE` | one edge of `selection[0]` in `SELECT_EDGES`; another solid's edge is refused, a re-add keeps the edge's law |
| `SET_BOTH` | one size for the whole edge |
| `SET_START`, `SET_END` | one end of a fillet edge, in `EDIT_HANDLES` |
| `RESTORE_START`, `RESTORE_END` | puts back a fillet pair (Escape, or a recipe's law) in any phase |
| `END_QUERY` | the edges of the picked face, or the remembered ones, were fed |
| `BEGIN_EDIT` size, `ADD`..., `COMMIT_EDIT` count | an existing bevel's recipe; goes to `EDIT_HANDLES` |
| `DOCUMENT_ANGLE`, `DOCUMENT_GAP` | the document's tolerance, kept only while the option is unset |

| input | result |
|---|---|
| `ChainEdges` | shows its five options; `ChainContinuity=Curvature` is refused by name and the old value kept |
| `FaceEdges`, `Edit`, `PreviousEdgeSelection` | `pick` in the state names the query to answer; Enter leaves it |
| Enter in `SELECT_EDGES` with edges | `EDIT_HANDLES` |
| Enter in `EDIT_HANDLES` | `Effect FILLET_EDGES` (26) / `CHAMFER_EDGES` (27): `effect_names=[owner]`, `effect_points=[[default_size, flags, count], [edge_id, r0, r1], ...]`, flags `NC_BEVEL_EFFECT_*` |
| `TrimAndJoin=No` while editing in place, `History` | refused by name |
| `APPLIED(display)` (revision > base) | `Done`, `"Filleted/Chamfered <n> edge(s) of <owner> at radius/distance <r>: <display>"` |
| `FAILED(reason)` (revision == base) | `Failed`, `"<Command>: unable to fillet/chamfer <owner> at radius/distance <r> -- <reason>. Nothing was changed."` |

The host claims the effect (`nc_session_claim`), builds the exact bevel from those rows alone
(a cached preview is reused only if it was built from the same rows) and publishes as the flags
say, in one Undo record.
## `ExtrudeCrv` (#229)

MEASURED from `commands.py` `ExtrudeCmd`: steps "Select curves to Extrude" (`OBJECTS_MULTI`,
`preselect_names = 1`; a single typed name advances at once) and "Extrusion distance `<d>`"
(a signed number, a typed coordinate or a picked world point). Options in order:
`Output=Surface (Surface/SubD)`, `Direction`, `BothSides=No`, `Solid=Yes`, `DeleteInput=No`,
`ToBoundary`, `SplitAtTangents=No`, `SetBasePoint`. The session owns all of it (`src/extrude.rs`);
no input returns `NC_UNSUPPORTED` and the host has no second path.

| input | result |
|---|---|
| curves, then a distance or point | `Effect EXTRUDE_CRV` (19): names = the curves; points = `{{signed distance, flags, 0}, unit direction}` |
| `Direction` | two point steps; the axis is their direction. Coinciding points end the command by name |
| `SetBasePoint` | one point step; a picked distance is measured from it, not from the curve's start |
| `ToBoundary`, `_ToBoundary=_Yes` / `=No` | the last step selects the boundary object: the last effect name, with `NC_EXTRUDE_TO_BOUNDARY` and distance 0 (and `NC_EXTRUDE_DIRECTION` when a `Direction` was picked). `No` returns to the distance |
| a mode before the curves, or while another mode's point is asked | refused by name, still prompting |
| `ToBoundary` with `BothSides` or `SplitAtTangents`, or a zero distance | `Cancelled` with the reason; no effect |
| `Output=SubD` (inline or through `Output`) | back to `Surface`, "ExtrudeCrv: Output=SubD is not implemented yet" |
| Enter at the curve step, nothing selected | "Nothing selected", still prompting |
| Enter at the distance step | takes the default shown; `<0>` cancels |
| outcome APPLIED(`<names>`) | `Done`, "Created `<name>` (h=`<%g>`)", "Created `<n>` extrusions: `<names>` (h=`<%g>`)", or "(ToBoundary)" for the height |
| outcome FAILED(reason) | `Failed`, "Error: `<reason>`" at the base revision |

**Axis.** Without `Direction` it is the reference curve's plane normal, turned to the active
CPlane's positive side (a clockwise curve still extrudes up), or the CPlane's z for an open or
non-planar curve. The host answers where that curve lies once, with `NC_INPUT_CURVE_POINT`: its start
and its plane normal. Every host feed may carry the last previewed cursor
(`NC_INPUT_TEXT_CURSOR`): a positive typed distance goes to that side, a negative one keeps its sign.

**Default distance.** Process-wide; only an APPLIED distance changes it. A refused, cancelled,
failed or boundary extrusion does not.

`nc_session_extrude_state` is the host's read-only view (step, pending option, flags, the
Direction and SetBasePoint step indices, curve names, accepted points) for the prompt, preview
and pick axis. The host claims the effect, builds exactly its rows with the existing exact kernel
route, and publishes in one Undo record (no kernel, recipe or `bridge` changes: native exact
publication is #234).

## `Extrude` (#1219)

The unified Extrude: curves and surfaces, straight or tapered, with the popup's parameter
set. `NC_COMMAND_EXTRUDE` 92, `NC_EFFECT_EXTRUDE` 88. It is **native-only for now**: the
host opens it by its typed ID, and it has no catalog entry (the Python registry does not
list it yet, so `catalog::NATIVE` has no row and the catalog test allows exactly this ID).

Steps: "Select curves or surfaces to Extrude:" (`OBJECTS_MULTI`, `preselect_names = 1`)
and "Extrusion distance:" (`DistanceOrPoint`). Options, in popup order: `Mode=Straight`
(`Straight`/`Tapered`), `Direction`, `BothSides=No`, `Solid=Yes`, `DeleteInput=No`,
`DraftAngle=5` (degrees), `Corners=Sharp` (`Sharp`/`Round`/`Smooth`), `FlipAngle=No`,
`KeepOriginal=No`, `SetBasePoint`.

The parameters are `narwhal_pure_core::extrude_plan::ExtrudeParams`; the session plans
them with `plan_extrusion` (direction resolution, taper clamp at ±89°, BothSides halves).
The popup's taper sign is positive-growing-outward; the exact kernel's `extrusion`/`prism`
draft sign is positive-inward, so the host negates it when it writes the recipe.
`profile_extent` is unknown in the session (the host owns the profile), so the early
collapse refusal is skipped there and the exact kernel refuses a collapsed draft.

`Direction` and `SetBasePoint` behave as in `ExtrudeCrv`; the frame comes from
`NC_INPUT_CURVE_POINT` (profile start and plane normal). Effect rows:
`nc_session_effect_names` = the profiles; `nc_session_effect_points` =
`[[distance, flags, taper_deg], unit direction]` with the `NC_EXTRUDE_CMD_*` bits and the
corner style in bits 8-9. APPLIED text is "Created `<name>` (h=`<%g>`[, draft=`<%g>°`])"
or the plural "Created `<n>` extrusions: `<names>` (...)".

## `Loft` (#230)

MEASURED from `commands.py` `LoftCmd`: one OBJECTS_MULTI step "Select curves to loft:"
(`preselect_names = 1`, `cancel_on_empty_set`), options `Style=Normal` (`Normal Loose Tight
Straight Uniform`), `Closed=No` (toggle), and `Point` (mode for optional start and/or end
taper points).

| input | result |
|---|---|
| preselected or typed curves + Enter | `Effect CREATE_LOFT` (25) carrying curve names in pick order and validated options |
| `Closed=Yes` + `Point` (either order) | refuses "Loft: Closed and Point cannot be used together", leaves `Closed=No` |
| `Point` before curves -> point | sets start taper point, returns to "Select curves to loft:" |
| `Point` after curves -> point | sets end taper point and emits `CREATE_LOFT` |
| `NC_INPUT_UNKNOWN_NAMES`, the context's selection listing typed names the document lacks | "Loft: no object(s) named 'a', 'b'", the typed set is dropped, still prompting (BH-0003); malformed outside the curve step or for a name never typed |
| start point + Enter with no curves | `Cancelled`, "Loft: select at least one curve (all-point loft is invalid)" |
| outcome APPLIED(label) | `Done`, "Created <label> (<Style>[, Closed], <n> curve(s)[, Point])" (revision must advance) |
| outcome FAILED(reason) | `Failed`, "Error: <reason>" (revision must stay at base; no partial publication) |

The host reads the step, pending option, Style, Closed, Point, start point and typed names from
`nc_session_loft_state` (`NcLoftState`) and never parses a prompt or message. It claims the
effect (`nc_session_claim`) before building anything; a publication that fails afterwards is
rolled back.

`nc_session_effect_names` gives the curve names in pick order; `nc_session_effect_points` gives
`{{style_code, closed, point_flags}, [start_point], [end_point]}` where `style_code` is
`0=Normal 1=Loose 2=Tight 3=Straight 4=Uniform`, `closed` is `0|1`, and `point_flags` has bit 0
for start point and bit 1 for end point. The host builds the exact NURBS surface through
`bridge.loft_brep` inside one Undo record and resolves APPLIED or FAILED.

## `Cylinder` size modes (#222, on the #488 engine)

`NC_COMMAND_CYLINDER` (15) and `NC_EFFECT_CREATE_CYLINDER` (16) are #488's. #222 makes every
size mode native. MEASURED from `commands.py` `SizeStepMixin` / `_StickySizeMixin`:

| input at any step | result |
|---|---|
| `Diameter` | size step reads "Diameter:", option 0 becomes `Radius`; typed value `d` gives `r = d / 2` |
| `Radius` (offered only in diameter mode) | back to "Radius <r>:" with the sticky default |
| `Circumference` | size step reads "Circumference:"; `r = C / (2 pi)` |
| `Area` | size step reads "Area:"; `r = sqrt(A / pi)` (the base circle's area, not the surface area) |

Each answer is "Cylinder: size mode is now <mode> -- type a <mode> value at the next prompt.".
Only the Radius step shows and accepts the sticky `<r>` default (a replaced label has none).
The effect always carries the converted radius. `CYLINDER_HOST_OPTIONS` now lists only the
construction modes (`Vertical`, `AroundCurve`, `2Point`, `3Point`, `FitPoints`).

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

## Command catalog (#204) and controller (#206)

- `src/catalog.rs`: the registry the Python host builds (`_build_registry` plus the
  eight late `PROVIDED` modules, replaced in place in import order), the default
  aliases, and `state.py::resolve_command` (exact name, implemented alias, best
  prefix, single fuzzy match). Alias grammar, prefix/fuzzy ranking and casefold are
  pure-core's. Each entry's executor is `Native` only for the seven `CommandId`
  commands supplied by `commands.py` and only when the host reports the document
  adapter enabled; otherwise `HostCompatibility`, or `Unavailable(reason)` for a late
  module that failed to load (refused by name: OURS, Python just omits them).
- `src/controller.rs`: the command-line policy formerly in `state.py`'s
  `start_command`/`feed_line`/`_run_nested`/`cancel` (`-Name`, alias options fed token
  by token, `NEVER_REPEAT`, dialog openers, zero-step commands run once, nested
  zero-step commands restore the outer command, refusals) as a returned-action
  `Machine`. `Controller` performs its actions over Rust `Command`s for the tests.
- Parity is MEASURED: `tests/data/*.tsv` are dumps of the live Python registry, alias
  table and 1255 `resolve_command` inputs (probe described in `src/catalog.rs`), and
  `tests/catalog.rs` also checks the Python source lists for drift.
- C ABI (additive to ABI 1, exports 10-14, `src/catalog_abi.rs`): `nc_catalog_configure`
  (adapter flag + `NC_PROVIDER_*` bits of the late modules that loaded),
  `nc_catalog_count`/`nc_catalog_entry` (ordered listing with executor kind, command id
  and unavailable reason), `nc_catalog_resolve` (`NC_NOT_FOUND` when nothing matches)
  and `nc_catalog_alias` (prefix, implemented, inline options, honest message). Status
  `NC_NOT_FOUND` = 12 is new. The native mapping is the data table `catalog::NATIVE`:
  a new `CommandId` needs one row there.
- Active: `state.py` resolves names, alias options/messages and nestable aliases
  through it (`native_command.catalog_*`), configures it after the late imports, and
  refuses to start if `COMMANDS`' ordered keys differ from the available catalog
  entries. `COMMANDS` still holds the instances.
- Controller C ABI (exports 15-16, `src/controller_abi.rs`): `nc_controller_begin`
  (LINE, START or CANCEL request) returns the first action; `nc_controller_report`
  takes its outcome and returns the next, until `NC_ACTION_DONE`. Actions: LOG,
  REPEAT, DIALOG, CREATE (key, executor, nested), BEGIN, FEED, GATE (host facts for
  nesting), CLEAR, RESTORE. Requests nest LIFO (depth 32); `NC_OUTCOME_RAISED` lets a
  raising `begin` propagate after a nested run is undone; on `NC_CAPACITY` the action
  is kept for `NC_OUTCOME_REDELIVER`. `state.AppState._drive` only performs actions
  (deepcopy, `begin`/`feed`, dialog openers, history, gate facts).

## Selection family (#223), first native slice

`src/selection.rs`, exports 17-18 (`nc_selection_compute`, `nc_selection_report`):
SelAll, SelNone, Invert, SelCrv, SelSrf, SelPolysrf, SelPt, SelClosedCrv, SelOpenCrv and
SelNonManifold (#1010) are native by default. The host reports `(name, kind, flags, faces)` per named object
(`commands._selection_facts`), applies the returned rows (REPLACE) in
`_NativeSelectCmd.execute` and prints the returned report. SelAll/Invert take only
visible, unlocked objects (MEASURED). Deliberate correction: the type filters now skip
hidden and locked objects too -- MEASURED (help, Lock) "You cannot select locked
objects."; (help, Hide) Hide "conceals selected objects from view". The Python host
selected them, which was a parity bug.

Property family, same exports (no new ones): SelName (`fnmatch` `*`/`?`/`[...]`,
case-insensitive), SelGroup (exact, case-sensitive group name; missing/ambiguous
refused), SelKey/SelValue/SelKeyValue (`?`/`*`/`~`, key and value on the SAME row) add
Normal-mode objects after the current selection; SelID (#358) adds the one object whose
ID (carried in the row's text slot) matches the typed ID, case-insensitively with or
without braces, refusing unknown, malformed, hidden and locked IDs by name. SelColor
(#1004, native host only, no C fields) adds Normal-mode objects, grouped or not, whose
display color matches a typed RGB or RGBA color; the color is resolved here from the
host's raw color and material facts. Fact rows carry group indices and user
text; the request carries the group table and the typed answers. `property_select.py`
is retired. Correction: its user-text dedupe keyed on `id()` of transient rhino3dm
wrappers, which CPython reuses, so it could silently drop matching objects (MEASURED:
`SelKey *` missed an object in a differential run, and matched once wrappers were kept
alive); native rows are object identities.

Rest of the family, same exports: SelLayer (fnmatch on layer names, quoted names
unquoted; every named object on the matching layers, as the Python host did), SelLast /
SelPrev (the host passes its selection history and the DeselectOthersBeforeSelect
flag; add or replace), SelDup (the host passes each object's geometry fingerprint;
every copy after the first, hidden objects skipped, as before) and Select's typed words
(All = Normal-mode objects, None, a name, Enter ends). Rows past the object and
`before` ranges index `arguments`. Deliberate correction, as for the type filters
(MEASURED, help Lock: "You cannot select locked objects."; hidden: the recorded Hide
inference): SelLayer no longer selects hidden or locked objects and counts only what
it selects; SelDup never selects a locked copy (a locked original still makes its
copies duplicates). The Python host selected them. SelDupAll (#1394) compares the same
way and selects the first of each group as well.

## `Plane` (#713)

`Plane` (`NC_COMMAND_PLANE` 27) runs the Rectangle corner machine
(`src/rectangle.rs`, `Family::Plane`): the default corners, typed length and width,
`3Point`, `EdgeMidpoint`, `Vertical` and `AroundCurve`, with Plane's prompts ("First
corner of plane:", "Center of plane:") and its name in every message. MEASURED from the
retired Python `PlaneCmd`: there is no `Rounded` option, `Center` is refused by name
("Plane: the Center option is not implemented yet"), `3Point` is chosen before the first
point, `3Point` and `EdgeMidpoint` switch without a message, the 3Point builder's refusal
is prefixed "Plane: ", and only "Other corner or length" refuses Ortho.

A completed session emits `NC_EFFECT_CREATE_PLANAR_SURFACE` (29) with the four ordered
world corners. The host closes them into a degree-1 boundary and caps it with
`bridge.make_planar_srf` into ONE exact `PLANE` face carrying its `planar_face` recipe,
inside the same one-record Undo publication and rollback as Rectangle. `APPLIED` reports
"Created <name> (planar surface, area <%g>)", the product of the rectangle's sides.

Deliberate corrections inherited from Rectangle (the Python twin differed): an AroundCurve
curve name that does not resolve is refused when it is selected, not at commit; a Vertical
edge end at another elevation is projected into the CPlane instead of tilting the edge.

`src/other_commands/plane.rs` remains an offline V1 design session (no `CommandId` or
host route); the production route is the one above.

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
- **Windows:** the export lists and build-stage probes are updated, and the
  synthetic PE/manifest tests pass. That is NOT platform qualification: no Windows
  build has run with this change. Releasing for those platforms needs a native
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
