# Driving dimensions: SketchConstraint drives, Dim measures

> **Historical note.** Written while the application ran inside a host with a scripting runtime that has since been removed. Kept as an engineering record; it does not describe the current application. See the [technical reference](technical-reference.md).

Status: native core implemented (`native/command_core/src/other_commands/dimension.rs`,
`dimension_solve.rs`, PR #1275), the `SketchConstraint` command session implemented
(`native/command_core/src/other_commands/sketch_constraint.rs`), and the host command
implemented for planar curves (`native/narwhal_host/src/app/sketch_constraint.rs`).
Persistent constraint objects/display are follow-ups.

## Why

Two different jobs were conflated under "dimension":

- **Measure** - the `Dim` family (`Dim`, `DimAligned`, `DimAngle`, `DimArea`,
  `DimCurveLength`, `DimDiameter`, `DimOrdinate`, `DimRadius`, `DimRotated`) creates
  annotation objects for points, curves, surfaces and solids. It must stay
  measurement-only: `Dim` will also measure surfaces and solids, and a measuring
  command must never move the geometry it measures.
- **Drive** - `SketchConstraint` works like a smart dimension over planar sketch
  curves: pick geometry, get the obvious constraint, type or edit a value, and have
  the geometry move - without becoming a strict parametric modeler. Constraints
  assist the user; they never refuse to let the user continue.

PR #1275 originally claimed the driving core for a unified `Dim`; that claim is
corrected here: the core is the `SketchConstraint` half, and `Dim` keeps measuring.

## Existing issue homes (no duplicates opened)

| Issue | Scope |
|---|---|
| #98 | Umbrella: unregistered Drafting and annotation commands |
| #958 | `Dim`: linear dimension between two points in the CPlane |
| #953 | `DimAligned` |
| #954 | `DimAngle` |
| #955 | `DimArea` |
| #956 | `DimCurveLength` |
| #957 | `DimDiameter` |
| #959 | `DimOrdinate` |
| #960 | `DimRadius` |
| #961 | `DimRotated` |

The annotation commands above create document text and stay as they are. This work
adds the *driving* half as its own command, `SketchConstraint`, reusing the same
geometry picks - not another `Dim` variant, so measuring (including surfaces, via
`DimArea`) can never collide with driving.

## Goals (v1)

- One command, auto-detected from the current selection.
- Editable values: changing a value edits the selected planar curves only, by moving
  the minimum set of endpoints/control points with a local solve. No global rebuild.
- Per-dimension state: Driving, Reference, Suspended.
- Constraint kinds for planar curves: distance, angle, radius/diameter,
  horizontal/vertical, coincident, tangent.
- Never block: a conflicting, redundant, unsatisfiable or non-convergent dimension
  becomes Reference with a non-modal explanation; geometry is left untouched.

## Non-goals

- A feature tree, history replay or global regeneration.
- 3D constraints on solids or surfaces (only planar curves in v1).
- Replacing the existing annotation commands or their prompts.
- Kernel changes.

## Data model

`other_commands::dimension`:

- `Entity`: host-independent pick (`Point`, `Line`, `Circle`, `Arc`, `Curve`), mapped
  from rhino3dm/OCCT picks by the host.
- `Selection`: picks flattened to an indexed `Point2` array with `EntitySpan`s.
  `Selection::with_tolerance` takes the document's absolute linear tolerance for
  arc endpoint validation; `Selection::new` uses `DEFAULT_SELECTION_TOLERANCE` for
  exact geometry.
- `DimKind`: `Distance`, `CurveChord`, `HorizontalDistance`, `VerticalDistance`,
  `Angle`, `Radius`, `Diameter`, `Horizontal`, `Vertical`, `Coincident`, `Tangent`.
  `CurveChord` is measurable but display-only in v1.
- `DimSpec { kind, state, points: Vec<usize>, value }`; angles in radians, lengths in
  model units.
- `DimState`: `Driving`, `Reference`, `Suspended`.
- `infer(&Selection)`: primary candidate plus alternatives for the quick toggle.
- `measure(kind, points, refs)`: the exact displayed value.

`other_commands::dimension_solve`:

- `SolveRequest { points, locked, constraints, arcs }`; the host locks points that
  must not move (for example a circle's center for a radius edit) and registers
  picked arcs as `ArcEnds { center, start, end }`.
- `solve(&request, settings) -> Result<SolveReport, DimError>`.
- `SolveReport { points, constraints, values, failures }` with
  `SolveFailure::{DuplicateConflict, Redundant, NoFreedom, NonConvergent,
  UnsupportedEdit}` and a non-modal `message()` for each.

## UX flow

1. `SketchConstraint` with one or two planar curves selected (or picked): infer the
   primary constraint; the prompt shows
   `SketchConstraint: <label> <value> ( Toggle ) - type a value or Enter:`.
   Angles are typed in degrees. `Toggle` cycles the alternatives.
2. `Toggle` or a modifier cycles the alternatives (distance, axis distances,
   horizontal/vertical, coincident; radius/diameter/chord for arcs).
3. Type a value or Enter to accept: the value is solved as Driving.
4. Double-click/Enter on an existing dimension edits it: the host rebuilds the
   request with the new value.
5. A failed solve leaves the geometry unchanged and prints e.g.
   `Distance was not applied: it conflicts with an existing driving dimension on the
   same geometry. It is now a reference dimension.`
6. One click toggles Driving/Reference/Suspended; layers and a show/hide toggle can
   hide dimensions.

## Solver

- One scalar residual per row (two for `Coincident`); analytic derivatives.
- Levenberg-Marquardt with isotropic damping scaled by the largest curvature.
  Damping preserves the row space, so a rank-deficient Jacobian (the common case:
  one dimension, many degrees of freedom) yields a minimum-norm step instead of
  null-space motion.
- Driving dimensions are applied incrementally in order. A candidate that conflicts
  with an equal measurement, is redundant, has no free point, or misses the
  tolerance is converted to Reference; earlier dimensions stay applied.
- Limits (OURS): 512 points, 128 constraints, 128 scalar variables, 64 iterations,
  tolerance 1e-9.

## Review follow-ups (v1)

- **Arc radius/diameter stays a circle.** An arc is flattened to center/start/end,
  but a radius/diameter spec names only the center and one rim point. Without an
  implicit row, a solve moved that rim and left the other endpoint on the old
  circle, so `edited_entities` returned an inconsistent arc. `implicit_arc_rows`
  adds a second equal-radius row for the other endpoint with the same target and
  attributes it to the driving constraint, so both endpoints converge to the
  solved radius. It works whether the spec names the arc's start or its end as
  the rim; `MAX_VARIABLES` counting includes the implicit row's points.
- **Curve chords are display-only.** A NURBS curve has no exact edit derivable
  from two moved endpoints, so open-curve chords use `DimKind::CurveChord`. `solve`
  converts a driving chord to Reference with `UnsupportedEdit` and leaves the
  curve out of `edited_entities`. Other driving dimensions in the same request
  still apply.
- **Arc picks use the document tolerance.** `on_radius` no longer applies a 1e-9
  relative check that rejects real arc endpoints; hosts pass their absolute
  document tolerance through `Selection::with_tolerance`. Invalid tolerances are
  refused with `DimError::InvalidTolerance`.

## Test plan

Implemented now (`cargo +1.95.0 test --manifest-path native/command_core/Cargo.toml`):

- Inference per pick type, pick-order normalization, alternatives, refusals.
- Value edits: distance, locked point, radius with locked center, horizontal +
  vertical, angle, coincident, tangent.
- Degradation: duplicate conflict, redundancy, inconsistent triangle (geometry
  bit-identical to the accepted baseline), all points locked, reference/suspended.
- Contract: malformed requests, determinism, Cholesky, analytic Jacobian against
  finite differences.
- Command plan: `entity_of_point` maps an index back to its pick,
  `plan_candidate` applies a typed value on top of existing dimensions, and
  `edited_entities` returns only the entities a solve moved.
- Review follow-ups: arc radius/diameter edits put both endpoints on the solved
  circle (including when the spec names the arc's end), out-of-range arc indices
  are refused, curve chords become Reference with `UnsupportedEdit` and never
  edit the curve, they do not block other driving dimensions, arc picks inside
  the document tolerance are accepted, and invalid tolerances are refused.
- Mutation evidence: removing `implicit_arc_rows` from `run_solve` fails the arc
  endpoint tests (the other endpoint keeps its old radius); removing the
  `CurveChord` refusal fails both curve tests; restoring the 1e-9 relative
  `on_radius` check fails the document-tolerance test. All pass when restored.
- Properties: 200 random distance targets and 100 random angle targets converge
  within tolerance.

Implemented since (host, `native/narwhal_host/src/app/sketch_constraint.rs` tests):

- Preselected line driven to a typed length in ONE Undo step; Undo restores the
  exact control points; `Dim` afterwards still prompts for measurement points.
- `Toggle` to Horizontal makes a diagonal line horizontal.
- An arc's radius drives both ends onto the new circle (centre pinned); the
  rewrite is the exact similarity the solved centre/rim imply, and a solve the
  similarity cannot reproduce is refused with nothing changed.
- Off-construction-plane curves are refused by name.
- The command is in `HOST_RUN_COMMANDS` (`host_run_commands_are_dispatched`).

Still required before constraint *objects* ship:

- Persistent dimension/constraint objects with state icons, in-place editing
  and layer visibility (v1 applies the typed value immediately, one per run).
- Save/reopen of constraint objects and their states.
- Picked-point pairs in the host (the core session already accepts them) and
  the Settings-level driving/reference default toggle.

## Risks

- Host point mapping must lock the right points (center for radius, one endpoint for
  an anchored edit) or the solve distributes movement more than the user expects.
- Exact NURBS curves have many control points; v1 does not drive curve chords at
  all (Reference only) rather than approximating an edit the host cannot apply.
- Hosts must pass their document tolerance to `Selection::with_tolerance`; the
  `Selection::new` default is only appropriate for exact test geometry.
- The angle convention is the directed start-to-end line angle in `[0, pi]`;
  the quick toggle should offer the supplement for users who expect the acute angle.

## Follow-ups

1. ~~`SketchConstraint` host command registering the inference through
   `plan_candidate` and `edited_entities`.~~ Done (v1: preselected/picked planar
   curves, one constraint per run, one Undo step; `Dim` stays measurement-only).
2. Persistent constraint objects with state icons, in-place editing, layer
   visibility, and save/reload coverage.
3. Host picked-point pairs, and several constraints held across runs
   (`Session::begin` already takes `existing` dimensions).
4. A Settings toggle for driving-by-default versus reference-by-default.
