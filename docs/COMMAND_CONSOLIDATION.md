# Command unification report and proposal

Status: audit and proposal only. No command behavior changed in this slice.
Supersedes the previous Python-era audit of this file (registry
`command_registry_final.tsv`, 2026-12-03): that audit predates the unified
`Extrude`, the host-run command families, and most of the current session
machines, and it referenced deleted Python sources.

## Method and universe (measured on this tree)

- Catalog names: `native/command_core/src/catalog.rs` `BASE` + `LATE` =
  **227 unique names** (pinned by `native/command_core/tests/catalog.rs:54`).
- Host-only names not in the catalog: `HOST_RUN_COMMANDS`
  (`native/narwhal_host/src/app.rs:734`, 137 names, 25 not catalogued) plus
  `catalog::HOST_ONLY` engine commands (`Extrude`, `ArcBlend`,
  `ConvertToSingleSpans`, `MakeNonPeriodic`, `MakeUniform`) plus ad-hoc
  `DeleteFace`.
- Runnable typed universe today: **≈258 names** (227 + 25 + 5 + 1).
- Engine executors: 86 `CommandId`s (`engine.rs:57-173`); the rest are
  host-dispatched by name. `STATUS.md`'s "191 registered" is stale relative
  to this tree (227 measured) — recount on the target branch before Phase 1.
  This checkout trails `origin/main`; other branches already add
  `ExtrudeCrvAlongCrv`, `ExtrudeSrfToPoint`, `ExtrudeSrfAlongCrv`, so the
  Extrude-family saving below is likely understated on main.

Consolidation means the *user-facing primary verb*: one unified command
detects the branch from the selection/pick channel or a `Mode=` option and
shows only the relevant options. Old names stay as **preset aliases** (see
Compatibility): typed input, macros and positional automation scripts keep
working session-for-session. Nothing is deleted; primaries are demoted.

Two detection rules, from the Extrude precedent:

1. **Per-name dispatch (selection).** A unified step collects names; the host
   effect dispatches per name by kind (curve / surface / picked-edge curve /
   face pick). Mixed selections work in one run, published as one Undo
   record (`extrude_effect`, `native/narwhal_host/src/app/effects_surfaces.rs:260`).
   Where outputs do not commute, refuse by name listing the offending types —
   never silently reinterpret.
2. **Mode option (session shape).** Where branches need different steps or
   options, one enum (`Mode=`, `Operation=`, `Criterion=`, …) selects the
   sub-session; the pieces already share one state struct in most families.

The pick substrate already supports detection: Ctrl+Shift sub-object picks
(vertex/edge/face, `sel_parts`), edge-click-first curve picking materialised
as synthetic `{owner}#edge{k}` names in `picked_edge_curves`
(`app.rs:321,7600-7627`, gated by `curve_pick_wanted` `app.rs:5242`), and
face/edge pick prefixes (`\x01face `, `\x01edge `, `surface_cmds.rs:50-53`).
One gap: preselected edge parts are converted to synthetic curve names only
for in-command clicks, not at command start — unified verbs need that
conversion (`sel_parts` Edge → `picked_edge_curves` entry).

## Headline case: Extrude (finish what #1219/#1303 started)

Already shipped: `CommandId::Extrude = 92`, started by name before catalog
resolution (`app.rs:4771`, `catalog.rs:384-396`), descriptor at
`engine.rs:801-858` (`Mode=Straight|Tapered`, Direction, BothSides, Solid,
DeleteInput, DraftAngle, Corners, FlipAngle, KeepOriginal, SetBasePoint).
Clicking a surface edge extrudes it as its exact curve profile (test
`extrudecrv_profile_is_a_surface_edge_by_clicking`, `app/grips.rs:782`);
Gumball extrude dots already serve curves and surfaces. This is exactly the
requested model: edge of a surface → surface-edge profile; curve → curve;
surface → prism.

Gaps before the four old names can be demoted (each is small; the exact
recipes — `extrusion`, `prism` with draft, `extrude_to_point` — already exist
in geometry_core):

| Gap | Evidence |
|---|---|
| No `ToPoint` mode (apex step) | `ExtrudeCrvToPoint` still separate (`surface_cmds.rs:237`); unified `Mode` is Straight/Tapered only |
| No `ToBoundary`, `SplitAtTangents` | present on `ExtrudeCrv` (`engine.rs:774-790`), absent on unified |
| Tapered + BothSides refused in host | `effects_surfaces.rs:267-274` (plan already flags split-halves) |
| Non-planar surfaces refused | `effects_surfaces.rs:309-316`; old `ExtrudeSrf` prism path handles curved faces along CPlane-Z (`effects_surfaces.rs:579-603`) — carry that branch over; tapered non-planar still refuses by name in the kernel |
| Defaults differ per old name | `ExtrudeCrv`/`Tapered`/`ToPoint` Solid=Yes, `ExtrudeSrf`/unified Solid=No — presets must carry each old name's defaults, not just its mode |
| Preselected edge parts not converted | in-command clicks convert (`app.rs:7604`); `sel_parts` preselection does not |

Proposal: `Extrude` with `Mode=Straight|Tapered|ToPoint|AlongCurve`
(AlongCurve pre-empts the branch variants noted above), add `ToBoundary` +
`SplitAtTangents`, port the curved-prism branch, implement tapered split
halves. Then demote `ExtrudeCrv`, `ExtrudeSrf`, `ExtrudeCrvTapered`,
`ExtrudeCrvToPoint` to presets (`ExtrudeCrv` = Mode=Straight + Solid=Yes +
ExtrudeCrv defaults, `ExtrudeSrf` = unified defaults, etc.). Menu/toolbar:
one Extrude entry; variants remain as flyout presets launching the same
command with answers pre-set (the panel already works this way,
`run_toolbar` `app.rs:1761`).

## Tier 1 — finish started work (small, mostly S)

Same session/kernel already; demotion is catalog + preset work.

| Unified verb | Today → 1 | Saving | Why it is ready |
|---|---|---|---|
| `Extrude` | ExtrudeCrv, ExtrudeSrf, ExtrudeCrvTapered, ExtrudeCrvToPoint (+ Extrude) | 4 | Exists; gaps above |
| `Boolean` (`Operation=Union\|Difference\|Intersection`) | BooleanUnion/Difference/Intersection | 2 | All three payloads already collapse to one host `Effect::Boolean{op}` (`commands.rs:820-845`); `DeleteCutters` becomes Difference-only option |
| `Scale` (`Dimension=3D\|2D\|1D`) | Scale, Scale2D, Scale1D | 2 | One kernel fn and one execute branch (`engine.rs:178,3205,3562`); XAxis modes are 1D-only options |
| `Join` (`DeleteInput=Yes\|No`) | Join, JoinCopy | 1 | JoinCopy is host-only today reusing `join_as(...,keep)` (`curves1.rs:2673`); add one flag to `Payload::JoinCurves` |
| `Rotate` (`Axis=CPlane\|Arbitrary`) | Rotate, Rotate3D | 1 | Same payload/preview/second-ref machinery; Rotate3D adds axis-start/end steps |
| `Orient` (`Points=2\|3`) | Orient, Orient3Pt | 1 | One `orient_matrix()` (`engine.rs:8457`); offline `orient.rs` already models the unified session incl. Scale enum/toggle normalisation |
| `MovePart` (kind from pick prefix) | MoveFace, MoveEdge | 1 | Already one session impl parameterised by command (`surface_cmds.rs:762`); `\x01face`/`\x01edge` prefix encodes the branch for free |
| `DupEdge` (`Mode=Edges\|Border`) | DupEdge, DupBorder | 1 | Byte-identical descriptors; one host branch differs only by a `closed()` filter (`effects_surfaces.rs:479-540`) |
| `Snap`, `Ortho` (On/Off/Toggle argument) | Snap/SetSnap, Ortho/SetOrtho | 2 | Both names already write the same hud flag (`app.rs:5439-5457`, `nzcmds.rs:541-561`) |
| `Dim` (`Type=Linear\|Aligned\|Radius\|Diameter\|Angle`) | Dim, DimAligned, DimRadius, DimDiameter, DimAngle | 4 | Host five already one `Kind` session (`annot.rs:16-45`); demotion only. The four offline dims (Area, CurveLength, Ordinate, Rotated) should be born as modes, not verbs |
| `Rectangle` (`Mode=Curve\|Surface`) | Rectangle, Plane | 1 | Already one machine: `RectangleState{family}` (`rectangle.rs:172`, `engine.rs:2284`); expose the toggle |

Tier 1 saving: **20 primaries**.

## Tier 2 — clear wins, medium effort (M)

| Unified verb | Today → 1 | Saving | Notes |
|---|---|---|---|
| `Offset` (dispatch by picked kind) | Offset, OffsetSrf | 1 | Shared option names (Distance/BothSides/Loose/Corner/Tolerance); swap option sets per branch — curve-only Cap/InCPlane/SubCrv, surface-only Solid/ThroughPoint/FlipAll; defaults differ (Tolerance, Corner enum) so branch defaults stay per-kind. Keep both backends |
| `Fillet` / `Chamfer` (branch by pick channel) | Fillet+FilletEdge, Chamfer+ChamferEdge | 2 | Catalog/dispatch merge only: curve branch = whole-curve picks, edge branch = viewport edge picks (existing bevel lifecycle, `engine.rs:297-379`). Do not unify lifecycles |
| `Array` (`Kind=Rectangular\|Linear\|Polar`) | Array, ArrayLinear, ArrayPolar | 2 | Host already unified via `Effect::CopyEach` (`commands.rs:713-733`); fold three session structs into one enum. Per-kind defaults are measured behaviour |
| `Move` (`Copy=` toggle + repeat-to) | Move, Copy | 1 | Payloads differ (single vector vs vector list); Move's Normal mode and Copy's InPlace need branch handling |
| `Select` (`Criterion=…`) | 35 `Sel*` + Select + Invert + SelColor/SelWindow/SelCrossing/SelVisible = 41 | 40 | One policy module already (`selection.rs`); host dispatch is split four ways. Flyout presets keep one-click criteria; fact enrichment must gate per criterion |
| `Visibility` (`Mode=` × `Scope=`) | Hide, Show, Lock, Unlock, ShowSelected, UnlockSelected, HideSwap, LockSwap, Isolate, Unisolate = 10 | 9 | One mode byte + one transaction already; scope (picked/preselected/document/complement) is orthogonal to Hide/Show/Lock/Unlock |
| `Layer` (`Action=` modes) | ChangeLayer, ChangeToCurrentLayer, MatchLayer, CopyToLayer, DupLayer, OneLayerOn, OneLayerOff, SetLayerToObject = 8 | 7 | 8 of 11 already return one `Plan` (`layer_commands.rs:26-82`); fold host-only `Layer` create/rename and `ChangeLayer` in. `LayerStateManager` and `SelLayerNumber` stay out (panel / Sel family) |
| `UserText` (`Scope=Object\|Document`, `Action=Set\|Get`) | SetUserText, GetUserText, SetDocumentUserText, GetDocumentUserText | 3 | One storage + one policy module already (`nzcmds.rs`, `pure_core::user_text_policy`) |
| `ObjectName` | SetObjectName, Rename | 1 | Name pair merges cleanly (bulk vs single+unique stays a branch rule); alone it is S |
| `Group` (`Operation=Create\|Add\|RemoveMember\|Ungroup\|UngroupAll\|Rename`) | Group, Ungroup, UngroupAll, AddToGroup, RemoveFromGroup, SetGroupName = 6 | 5 | All mutate one group table; measure.rs four already share one Pending/target helper |
| `Curve` (`Source=Pick\|PointObjects\|PolylineObjects`, `CurveType=`) | Curve, InterpCrv, CurveThroughPt, CurveThroughPolyline | 3 | Already one `CurveRequest`/host builders (`curve_cmds.rs:51`, `app/curve_cmds.rs:259`). Keep `HandleCurve` (paired anchor/handle loop) and `CurveThroughSrfControlPt` (surface-Cp resolution) distinct. Note InterpCrv is offline-only today — born as a mode |
| `Conic` (`Kind=Conic\|Parabola\|Parabola3Pt\|Hyperbola`) | Conic, Parabola, Parabola3Pt, Hyperbola | 3 | Cheap now: only Conic has a session; Parabola/Hyperbola have only the pure_core solver (`conic_modes.rs:42-51`). Born as modes before sessions are written three times. Keep Catenary (approximate chain curve) and Helix/Spiral (already one offline `CoilOperation`) distinct |
| `Arc` (`Sweep=` full circle) | Arc, Circle | 1 | Same circumcentre construction; Circle's size modes/sticky radius and host Tangent/AroundCurve hand-off must survive. Keep Ellipse (two axes + foci) and ArcBlend (curve-fed solver) distinct |
| `Point` (`Repeat=` toggle) | Point, Points | 1 | Points is literally repeat-Point; fold the host loop into the engine session (M, boundary move) |
| `Plane` (`Mode=ThroughPoints`) | PlaneThroughPt → Plane | 1 | Same corners→surface output via `plane_fit`; needs the point-objects branch |
| `Blend` (`Mode=Tween\|Blend`) | TweenCurves, BlendCrv | 1 | Already one `Kind`-switched session/host module (`object_cmds.rs`); an enum is thin. Fillet/ArcBlend stay separate solvers |
| `Sweep` (`Rails=1\|2`) | Sweep1, Sweep2 | 1 | Not detectable by selection (rails are sequential steps, preselect deliberately unused); ask after rail 1. Keep both host kernels |
| `DupEdge` (`Mode=Wireframe`) | ExtractWireframe → DupEdge | 1 | Same prompt/output; fold its Brep-source branch into the DupEdge host path (M) |
| `Measure` (`Type=Length\|Area\|Volume\|…`) | Length, Area, Volume, AreaCentroid, VolumeCentroid, BoundingBox, Distance, Angle = 8 | 7 | Host eight already one `Tool` session on exact geometry (`measure.rs:26-59`); demotion only. What/Radius/Diameter/Curvature/CrvDeviation/EvaluatePt keep their incompatible pick protocols |
| `Rebuild` (`Operation=` for the batch trio) | MakeUniform, MakeNonPeriodic, ConvertToSingleSpans → Rebuild modes | 2 | Engine trio share one skeleton (`engine.rs:1009-1013,3047-3077`); S for the trio alone |

Tier 2 saving: **92 primaries** (40 of them the Sel* family; 52 outside it).

## Tier 3 — optional, large, or deferred

| Group | Saving if done | Why deferred |
|---|---|---|
| Rest of curve surgery into `Rebuild Operation=` (ChangeDegree, InsertKnot, RemoveKnot, InsertControlPoint, InsertKink, CrvSeam, ReducePolyline) | +8 (family total 10) | Batch no-point ops vs single-curve pick loops vs multi-curve seam session; in-place replace vs DeleteInput defaults differ. L effort, real regression risk |
| `Helix`/`Spiral` → one `Coil` verb | +1 when promoted | Already one offline `CoilOperation` (`coil_command_v1.rs:188`); promoting to production is L regardless of naming |
| `Extend` surface branch | avoids +1 future name | **Done (#1618/#1619):** `Extend` dispatches by selection — a surface takes the surface branch (with corner pull points), curves keep the native Extend; `ExtendSrf` (#1213) is its surface branch and alias, not a separate verb |

## Keep distinct (verified, with reasons)

- **Trim / Split / Intersect** — remove vs keep-all vs create-new; looping picks
  vs batch vs none. They already share the cut solver (`split.rs:634` →
  `trim.rs:418`); merging verbs would be a rename, not a simplification.
- **Line / Lines / Polyline** — one line vs N lines vs one polyline, plus
  Line's constrained-end modes. Extract one variable-point collector (S);
  keep verbs.
- **Primitives** (Box, Cylinder, Sphere, Cone, Torus, Ellipsoid,
  TruncatedCone, Pyramid, TruncatedPyramid, Tube, MeshBox, MeshSphere) —
  implementation already shared for the nine solids (`primitives.rs`
  `PrimState`); the panel is button-driven, so one typed verb gains nothing
  and costs a `Type=` question before step 1. Keep.
- **PlanarSrf / EdgeSrf / SrfPt / Cap** — detection impossible (two are both
  curve sets; SrfPt takes points; Cap replaces solids). A `Type=` menu here
  is cosmetic.
- **Pipe vs Sweep** — implicit circular profile with station law vs explicit
  section geometry; distinct host producers. Keep.
- **Shell** — standalone lifecycle (face-removal picks, thickness edit); no
  sibling to merge with.
- **HandleCurve, CurveThroughSrfControlPt, Ellipse, Polygon, ArcBlend,
  Catenary, Fillet-vs-BlendCrv solvers** — disjoint inputs or solvers;
  shared-impl only where noted.
- **Toggles with different owners** — Grid/SnapSize (per-viewport settings),
  Osnap (popup), PointsOn/PointsOff (per-object grip state). Keep; only the
  Snap/Ortho name pairs merge (Tier 1).

## Totals

| | Primaries retired | Primaries remaining (of ≈258) |
|---|---|---|
| Tier 1 | 20 | ≈238 |
| Tier 1 + 2 | **112 (43%)** | **≈146** |
| + Tier 3 (Rebuild family, Coil) | 121 (47%) | ≈137 |

Outside the Sel* family alone, Tier 1 + 2 retires 72 primaries. Every
retired name remains typable as a preset alias, so the *vocabulary* does not
shrink — the menu hierarchy, toolbar primaries, option sets and prompt
surfaces do. Estimated visible effect: menu primary entries drop by the
retired catalog names; toolbar duplicate slots (e.g. four Extrude entries
across Surface menu + Solid Tools flyout) collapse to one slot plus flyout
presets where one-click variants earn their place.

## Compatibility mechanism (the load-bearing design)

1. **Preset executor in the catalog.** Add `Executor::Preset { target:
   CommandId, presets: &[(name, Value)] }` beside the existing
   `Native`/`HostCompatibility`/`Unavailable` (`catalog.rs:266-274`).
   Demoted entries keep their registry row/catalog position (prefix search
   still finds them; `catalog.rs:689-721` unchanged) but resolve to the
   unified `CommandId` with presets applied via
   `protocol.set_option_value` (`protocol.rs:403`) right after session start.
   Later user typing of the same option overrides the preset (last write
   wins in the slot). Presets carry the old name's *defaults* as well as its
   mode (see Extrude Solid=Yes/No above).
2. **Why not macro aliases?** `Catalog::resolve` checks exact command names
   before aliases (`catalog.rs:695-707`), so a macro cannot shadow a
   catalogued name. Macros remain the user-level mechanism and keep working
   through demotion (macro → old name → preset executor).
   `by_name_command` (`app.rs:650-673`) is the interim host-only path for
   names with no catalog row (`Extrude` today); once Extrude is catalogued
   as a primary, that special case retires.
3. **ABI freeze.** `CommandId` numeric values are C ABI (`engine.rs:54-56`):
   demoted ids stay valid and never get reused for a different command.
   `EffectKind`s likewise. Demotion changes routing, not numbering.
4. **Positional scripts.** Automation and host tests type
   command + options + answers in sequence. Per-branch step order/count must
   therefore match the old command's exactly (this is why Fillet-edge keeps
   its own lifecycle and Sweep asks `Rails=` up front rather than detecting).
5. **Deliberate registry test updates.** `tests/catalog.rs:54` pins 227
   names; each demotion slice updates the TSV/test on purpose, with the new
   count in the commit message — never silently.

## Implementation order

0. **Mechanism + recount.** Preset executor, preselected-edge conversion,
   alias-equivalence test harness; recount the universe on the target branch
   (this tree trails main).
1. **Tier 1** (Boolean, Scale, Join, Orient, Rotate, MovePart, DupEdge mode,
   Snap/Ortho pairs, Dim demotion, Rectangle/Plane toggle) and **Extrude
   completion + demotion** — the user's headline case and the template for
   the rest.
2. **Tier 2 in dependency order:** Offset dispatch → Fillet/Chamfer dispatch
   → Array → Move/Copy → Curve core → Conic kinds (before Parabola/Hyperbola
   sessions exist) → Arc/Circle → Point → PlaneThroughPt → Sweep →
   Tween/Blend → ExtractWireframe → Measure → Visibility → Layer → Groups →
   UserText/Name → Sel Criterion → Rebuild trio.
3. **Tier 3** only if measured pain justifies it (Rebuild Operation family,
   Coil promotion). The `Extend` surface branch is done (#1618/#1619).

Per merged command, required tests (house style: differential, mutation
RED/GREEN): old name vs unified+preset produce identical session input;
every branch type (curve/surface/edge/face/mixed as applicable); ambiguous
selection refuses by name or asks once; non-applicable option is hidden and
refused by name if typed; one Undo step per branch; catalog coverage test
green at the new count.

## Risks

- **Prefix collisions** during transition (`Extrude` vs `ExtrudeCrv` today;
  `Dim` vs `DimAligned`): preset entries stay in the searchable entry list,
  and exact-name-first resolution is preserved. The by-name priority in
  `app.rs:4767-4781` shows the pattern.
- **Default drift:** unified defaults must not silently override a demoted
  name's measured defaults — presets carry them (Extrude Solid, Offset
  Tolerance/Corner per branch, Array per-kind counts).
- **AI/automation surface:** the typed AI catalog and MCP tooling enumerate
  command names; demoted names must resolve to presets there too, from the
  same catalog rows — one mechanism, no second list.
- **Branch ambiguity at first pick** (Fillet curve-vs-edge): lock the branch
  at the first pick, echo it in the prompt (`Fillet (edges):`), Esc restarts.
  Preset aliases force the branch for scripts.
- **Scope creep:** several families have offline V1 twins duplicating
  production sessions (`create_control_curve_v1.rs`, `catenary_command_v1.rs`,
  `other_commands/plane.rs`, join V1 modules). Retire or share those as part
  of their family's slice; do not merge verbs across the duplicate.
