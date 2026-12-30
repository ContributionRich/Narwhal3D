# Command consolidation audit

Status: audit and specification only. No command behavior changed in this slice.

## Method

- Registry: `native/command_core/tests/data/command_registry_final.tsv` (the
  MEASURED 2026-12-03 dump of `narwhal3d.commands.COMMANDS` after every late
  registration) and `command_aliases.tsv` for existing aliases.
- Behavior and options: the class bodies in `narwhal3d/commands.py`,
  `narwhal3d/solid_commands.py` and `narwhal3d/surface_commands.py`.
- Existing issue homes: the command umbrellas #91-#100 and the individual
  command issues named below. No new issue was opened: every group already has
  a home, and the dimension family is covered by #98 and #953-#961.

Consolidation means the *user-facing* command: a unified verb detects the picked
object type and shows only the relevant options. Old names stay as catalog
aliases, so typed input, macros and scripts keep working. Aliases stay
discoverable in the command search but are not added to toolbars.

Detection policy for every merged command: decide from the current selection.
If the selection is mixed or ambiguous, ask one short question
(`Object type? Curve / Surface / Edge`) instead of failing. Never silently
reinterpret the input.

## Summary

| Group | Registered today | Verdict | Why |
|---|---|---|---|
| Boolean | `BooleanUnion`, `BooleanDifference`, `BooleanIntersection` | **Merge** | Same operand model and exact kernel path; only the operation enum differs. The shared base class is already named `Boolean`. |
| Scale | `Scale`, `Scale1D`, `Scale2D` | **Merge** | They already share `_ScaleBase`; 1D/2D are the same transform with an axis restriction. |
| Dimension | none registered; #953-#961 plan ten separate commands | **Merge into `Dimension`** | One smart command (Workstream A) with a type option; reference-CAD-style names become aliases. |
| Fillet / Chamfer | `Fillet` (curves), `FilletEdge` (solid edges), `Chamfer`, `ChamferEdge` | **Merge by selection type** | Same verb, different entity class. Edge picking stays its own interaction inside the command. |
| Extend | `Extend` (curves and, with a surface selected, surfaces since #1618); `ExtendSrf` (#1213) is its surface branch and alias | **Merged** | `Extend` dispatches by selection: a surface takes the surface branch (with corner pull points, #1619), curves keep the native Extend. |
| Offset | `Offset` (curves), `OffsetSrf` (surfaces) | **Merge with type-specific options** | Shared Distance/BothSides/Loose/Corner/Tolerance; Cap/OutputLayer are curve-only, Solid is surface-only. |
| Join / JoinCopy | `Join`, `JoinCopy` | **Merge** | The source documentation says they are technically identical; only input deletion differs. |
| Rebuild | `Rebuild` | **No change** | One command already covers curves and surfaces with U/V options. |
| Trim / Split / Intersect | `Trim`, `Split`, `Intersect` | **Keep distinct** | Different results and different undo semantics: Trim removes, Split keeps all parts, Intersect creates new geometry. |
| Untrim | not registered (`UntrimAll` #1212) | **Keep distinct** | Removing trims is not Split/Trim. Register it as its own command. |

## Groups in detail

### Boolean -> `Boolean`

- Today: `BooleanUnionCmd`, `BooleanDifferenceCmd`, `BooleanIntersectionCmd`,
  all subclasses of `_BooleanCmd` (`name = "Boolean"`), with exact execution in
  `native/command_core` (#228).
- Steps: Union one set; Difference two ordered sets (from, with); Intersection
  two sets.
- Options: `DeleteInput` (all); `DeleteCutters` (Difference only, requires
  `DeleteInput=Yes`).
- Proposed: `Boolean` with `Operation=Union|Difference|Intersection` (default
  from the picked count and the current selection: one set -> Union, two sets ->
  Difference, with a prompt to switch to Intersection).
- Aliases: `BooleanUnion` -> `Operation=Union`, `BooleanDifference` ->
  `Operation=Difference`, `BooleanIntersection` -> `Operation=Intersection`.
- Also evaluate `Boolean2Objects` (#1220, not registered) as a selection-driven
  mode of the same command instead of a fourth name.

### Scale -> `Scale`

- Today: `ScaleCmd` (`_NativeTransformCmd`, `_ScaleBase`), `Scale2DCmd(ScaleCmd)`,
  `Scale1DCmd(_ScaleBase)`.
- Shared options: `Copy`, `Rigid`, `SubCrv`. 1D adds the post-factor
  `XAxis`/`YAxis`/`ZAxis` direction step.
- Proposed: `Scale` with `Mode=Uniform|1D|2D`; 1D shows the axis option, 2D
  scales in the CPlane. Old names become aliases with the mode pre-set.

### Dimension -> `Dimension` (Workstream A)

- Today: nothing registered. #953-#961 define `Dim`, `DimAligned`, `DimAngle`,
  `DimArea`, `DimCurveLength`, `DimDiameter`, `DimOrdinate`, `DimRadius`,
  `DimRotated`; #98 is the umbrella.
- Proposed: one `Dimension` (alias `Dim`) that infers the type from the pick
  (Workstream A core in `native/command_core/src/other_commands/dimension.rs`),
  offers a quick toggle, and can drive the geometry locally. The reference-CAD-style
  names remain aliases that pre-select a type for scripts.
- This is the one group where the merged command is the *primary* deliverable,
  not a wrapper around finished commands.

### Fillet / Chamfer -> `Fillet`, `Chamfer`

- Today: `FilletCmd` and `ChamferCmd` (`_TwoCurveCmd`: two curves, radius or
  distances, Join/Trim/Extend options) and `FilletEdgeCmd`/`ChamferEdgeCmd`
  (`_EdgeBevelCmd`: viewport edge picking, two-phase candidate/commit, chain and
  handle options).
- Proposed: `Fillet` detects two curve objects -> curve fillet; edge sub-objects
  on a solid -> edge fillet. `Chamfer` mirrors it. The prompts and option sets
  differ by branch, which is expected: only the relevant options are shown.
- Aliases: `FilletEdge`/`ChamferEdge` map to the edge branch.
- Risk: the edge interaction is a distinct pick lifecycle. The first slice
  should merge the *catalog entry and dispatch*, not rewrite `_EdgeBevelCmd`.

### Extend -> `Extend`

- Today: `ExtendCmd` (curves, `Type=Natural|Line|Arc|Smooth`, `Join`).
- Planned: `ExtendSrf` (#1213).
- Proposed: `Extend` gains a surface branch when the selection is a surface or
  face, with surface-specific options; `ExtendSrf` becomes an alias.
- Do not merge `Extend` into `Offset`: extending is not offsetting.

### Offset -> `Offset`

- Today: `OffsetCmd` (curve): Distance, Loose, Corner, Trim, Tolerance,
  BothSides, InCPlane, Cap, OutputLayer, SubCrv. `OffsetSrfCmd` (surface):
  Distance, Solid, DeleteInput, Corner, ThroughPoint, FlipAll, Loose,
  Tolerance, BothSides.
- Proposed: `Offset` detects curve vs surface vs solid-face selection and shows
  the type's options. Shared options keep one definition. `OffsetSrf` becomes an
  alias.
- Risk: two option sets with different defaults. The union must not leak a
  curve-only option into the surface prompt.

### Join / JoinCopy -> `Join`

- Today: `JoinCmd` and `JoinCopyCmd(JoinCmd)` with `_keep_inputs = True`; the
  source documentation states they are technically identical except that
  JoinCopy keeps the inputs.
- Proposed: `Join` with `DeleteInput=Yes|No`; `JoinCopy` aliases to `No`.

### Kept distinct

- `Trim` removes the picked pieces, `Split` keeps every part, `Intersect`
  creates intersection geometry. Their prompts, results and Undo effects
  differ; merging would be a name change, not a simplification.
- `UntrimAll` (#1212) restores trims; it is not Split or Trim.

## Backward compatibility plan

1. Register the unified name in the catalog (`native/command_core/src/catalog.rs`)
   and keep every old name as an alias with its pre-set option.
2. `AliasTable` keeps the user's existing macro aliases; the built-in alias
   entries are added next to them, not renamed.
3. The command search shows both the unified command and its aliases; toolbars
   list only the unified one.
4. Every alias resolution has a test: `BooleanUnion` and
   `Boolean Operation=Union` must produce the same session input.
5. No script, macro or typed command may break silently: an unresolvable old
   name keeps its old command (no aliasing until the new branch is qualified).

## Implementation order (after the hotkey workstream)

1. Boolean (smallest: one option, shared base, native execution exists).
2. Join/JoinCopy (one toggle).
3. Scale (shared base, mode option).
4. Fillet/Chamfer dispatch (catalog-level first).
5. Offset (option-set split).
6. Extend surface branch (depends on #1213). Done in #1618/#1619.
7. Dimension (Workstream A host command).

## Tests required per merged command

- Every supported type: a session-level test with a curve, a surface and a
  solid/edge input as applicable.
- Ambiguous/mixed selection: the question prompt, then both branches.
- Alias equivalence: old name vs unified name + option produce the same plan.
- Option visibility: an option that does not apply is not shown and is refused
  by name if typed.
- Undo/Redo: one user action is one Undo step for each branch.
- Registry coverage: every old name still resolves (`catalog.rs` tests against
  the registry dump).
