# Driving dimensions: unified, non-restrictive Dimension

Status: native core implemented (`native/command_core/src/other_commands/dimension.rs`,
`dimension_solve.rs`); host command, display and persistence are follow-ups.

## Why

Dimensioning is split across one annotation command per shape. The unified `Dimension`
(alias `Dim`) should work like a smart dimension: pick geometry, get the obvious
measurement, type or edit a value, and have the geometry move - without becoming a strict
parametric modeler. Constraints assist the user; they never refuse to let the user continue.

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

The annotation commands above create document text. This work adds the *driving* half:
a dimension can also resize the selected planar geometry locally. It reuses those
commands' geometry and prompts instead of adding another `Dim` variant.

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
- `DimKind`: `Distance`, `HorizontalDistance`, `VerticalDistance`, `Angle`, `Radius`,
  `Diameter`, `Horizontal`, `Vertical`, `Coincident`, `Tangent`.
- `DimSpec { kind, state, points: Vec<usize>, value }`; angles in radians, lengths in
  model units.
- `DimState`: `Driving`, `Reference`, `Suspended`.
- `infer(&Selection)`: primary candidate plus alternatives for the quick toggle.
- `measure(kind, points, refs)`: the exact displayed value.

`other_commands::dimension_solve`:

- `SolveRequest { points, locked, constraints }`; the host locks points that must not
  move (for example a circle's center for a radius edit).
- `solve(&request, settings) -> Result<SolveReport, DimError>`.
- `SolveReport { points, constraints, values, failures }` with
  `SolveFailure::{DuplicateConflict, Redundant, NoFreedom, NonConvergent}` and a
  non-modal `message()` for each.

## UX flow

1. `Dim` with a selection: infer the primary dimension; the prompt shows
   `Dimension: <label> <value> (Toggle)`.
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
- Properties: 200 random distance targets and 100 random angle targets converge
  within tolerance.

Not runnable in this environment and still required before the command ships:

- The Blender host suite for the `Dim` command, display, focus and prompts.
- Undo/Redo restoring both geometry and dimension state.
- Save/reopen of dimensions and their states.
- The pointer/picker interaction and the Settings-level state toggle.

## Risks

- Host point mapping must lock the right points (center for radius, one endpoint for
  an anchored edit) or the solve distributes movement more than the user expects.
- Exact NURBS curves have many control points; v1 limits variables and refuses larger
  solves as Reference rather than approximating.
- The angle convention is the directed start-to-end line angle in `[0, pi]`;
  the quick toggle should offer the supplement for users who expect the acute angle.

## Follow-ups

1. `Dim` host command registering the inference (reusing #958's prompt/options)
   through `plan_candidate` and `edited_entities`.
2. Dimension objects with state icons, in-place editing and layer visibility.
3. Undo/Redo and save/reload coverage.
4. Arc/circle control-point resizing through the exact bridge.
5. A Settings toggle for driving-by-default versus reference-by-default.
