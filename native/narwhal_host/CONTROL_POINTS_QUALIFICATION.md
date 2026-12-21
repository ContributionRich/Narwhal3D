# Surface control-point qualification — #1141

## Scope and audit result

Qualified on exact base `d3e2badddf34a6e7c362b2755f44489e831783c9`.
The existing App already implements PointsOn/Off, surface control nets, point
picking, Gumball/Move transforms, exact trimmed-face edits, polysurface refusal,
and the single authoritative document history. No production defect was exposed
by this bounded audit; no duplicate editor or speculative production fix was added.
The gap filled here is actual rational-surface pointer-drag/evaluation coverage
and exact-master/recipe/history coverage. Existing tests remain intact; the
trimmed-face test retains its master-only case and adds a recipe-backed case.

## Actual-App witnesses

- `h1141_surface_gumball_drag_preserves_rational_surface`: a curved rational
  degree-(2,2), 3x3 NURBS patch with middle weight 0.5. PointsOn returns every
  Euclidean CV and both U/V control-net coordinates in order. A real App click
  selects its middle point; public press/cursor/release on the X Gumball handle
  performs a 40-pixel drag. The authoritative surface and history remain unchanged
  during motion. Release changes only the picked homogeneous position, retaining
  every weight, both knot vectors, both orders/counts and rational flag, under the
  same object UUID. One Undo restores the original CVs; Redo restores the result.
  Authoritative SDK decoding must return a NURBS surface, never a mesh.
- Surface evaluation uses the production tensor-product evaluator on the
  authoritative SDK-decoded NURBS at 49 parameter pairs. The independent quadratic
  Bernstein oracle uses `b = 4*u*(1-u)*v*(1-v)` and influence
  `0.5*b/(1-0.5*b)`. Original Z equals this influence; the X displacement equals
  drag distance times influence and Y/Z displacement is zero. This checks a
  genuinely curved patch, not a straight/planar case that cannot expose faceting.
  Finite samples are numerical evidence, not a mathematical certification.
- `trimmed_surface_points_move_exactly` and
  `h1141_trimmed_point_edit_replaces_stale_recipe`: actual OCCT holed single face,
  exact master-only and construction-recipe-backed inputs. The existing native
  point-edit path changes one CV in one transaction. UUID/attributes remain,
  master bytes change, the document retains one exact NURBS face and two trim
  loops (outer and hole), and degree/count remain (1,1)/2x2. Undo/Redo restores
  byte-identical original/edited masters. The pre-edit construction recipe is
  intentionally invalidated after a non-parametric point edit; retaining that
  stale recipe would rebuild the wrong surface. This is the existing snapshot
  policy, not a new recipe or archive policy. Mixed unsupported edits still refuse.
- Existing `surface_control_points_move_exactly` also exercises actual typed Move
  and the named polysurface refusal. Existing curve, selection, window-picking,
  attributes, multi-object and Gumball tests are retained unchanged.

## Production mutations

Each fault below was an actual temporary production-source edit, assertion RED
(exit 101), followed by source restoration and the complete 20-test control-point
filter GREEN. All seven were rerun against the final curved-surface fixture.

| Fault | Witness |
|---|---|
| Add 0.001 to returned U-control-net X coordinates | exact-net coordinate assertion |
| Drop the selected-point transform dispatch | pointer drag/history assertion |
| Omit homogeneous X reweighting | rational CV/evaluation assertion |
| Remove named polysurface diagnostic | existing actual PointsOn refusal assertion |
| Replace exact-master point transform with identity | master/CV assertion |
| Return original master instead of native edited master | recipe-backed edited-face assertion |
| Retain the old construction recipe after editing | stale-recipe assertion |

The first net mutation initially survived a count-only assertion. It was rejected
as evidence; exact U/V coordinate assertions were added, and the same production
fault then failed and restored GREEN. An outer timeout once interrupted shared
lock admission; its own waiting process was terminated, source restored, and the
complete mutation batch rerun under one admitted capped/locked scope. No compiler
error, lock timeout, or zero-test execution is counted as mutation evidence.

## Validation and limits

- Complete exact host: **391 library passed, 1 existing ignored; 17 integration
  passed**; binary/doc-test targets execute zero tests (not behavioral evidence).
- Focused control-point filter: **20 passed**; host_document library: **3 passed**
  (not a claim of its complete integration suite).
- Host crate formatting check and `git diff --check`: GREEN.
- Strict all-target exact Clippy reproduces four untouched base diagnostics:
  `curve_cmds.rs:399` redundant_closure, `:693` unnecessary_map_or, and
  `ui.rs:1428/1429` doc_lazy_continuation. Exact-base app.rs was temporarily restored
  to reproduce those same messages/locations, then the current test source restored.
  Scoped all-target Clippy passes with only those three baseline categories allowed
  on the command line and `-D warnings` otherwise. No source lint suppressions or
  unrelated production fixes. An introduced needless_range_loop was fixed.
- Own-clone geometry_core, exact host worker and converter supervisor were built;
  existing pinned openNURBS/OCCT inputs were read only. This does not qualify a new
  kernel build or a release artifact. The refreshed shared exact environment was
  inspected; execution retains explicitly pinned SDK/OCCT inputs and own binaries.
- Every build/test/fmt/Clippy invocation used `nw-cap.slice`, nice 19, jobs 4,
  dev/test debug=0, incremental=0, shared build.lock and bounded runtime.
- No production geometry, display triangles, recipe format or Undo policy changed.
  Whole-repository tracked Python: **16,612,234 bytes -> 16,612,234 bytes (net 0)**.
- No GUI windows, Blender, designserver, integration checkout, personal-project
  writes, publication or push. Existing headless/offscreen GPU tests ran in the
  complete host suite. Physical desktop input, cross-platform/GPU behavior,
  arbitrary surface singularities and full `run_tests.sh`/desktop/release gates
  are not newly qualified. No new save/reopen acceptance is claimed here.
