# Exact-solid snaps: issue #1131

Qualification-only continuation of the existing implementation at `d3e2badd`.
No second snap engine, geometry producer, proxy conversion, or runtime policy is added.

## Measured production path

`authority::display_of` obtains real block leaf members from
`host_document::Document::instance_members` and applies their composed placement
with `geom::transform`. Exact solid sources remain exact recipes or master bytes.
`exact::Cache` extracts unique exact OCCT edge NURBS through `edge_curves_v1`;
`snap::snapper` passes those curves to `host_snaps`. Render triangles are not snap
curves. This is source inspection plus fresh actual App/openNURBS/OCCT tests,
not a visible-desktop interaction claim.

## Acceptance witnesses

Existing tests retained unchanged:

- `object_snaps_on_exact_solids`: plain box End and cylinder circular-edge Cen,
  coordinate error below 1e-12 (stricter than the issue's 1e-9).
- `object_snaps_on_exact_block_instance_members`: actual block reference,
  rotation plus translation, exact box End and cylinder Cen.
- `exact_solid_snap_targets_are_its_topology_not_its_triangles`: many-facet
  cylinder, exactly three edge targets (two circles and the seam).
- `object_snaps_on_a_filleted_box`: exact curved multi-face topology regression.

Added `issue_1131_instance_snaps_follow_move_undo_and_redo` changes the actual
block instance via `Document::transformed_object` and `Transaction::replace_object`.
Starting from Rz(90 degrees) then T(10,0,0), the box corner (2,3,4) snaps at
(7,2,4). A world translation (3,2,1) moves it to (10,4,5). The test verifies the
old location offers no End, the same instance UUID retains exactly twelve edge
targets, Move adds exactly one authoritative history record, and real command
Undo/Redo restore both the wanted location and absence of the unwanted location.
No synthetic replacement for the document API is used.

## Production mutation evidence

Each temporary change produced assertion failure (exit 101), then its unmodified
production source was restored and the focused test passed:

| Requirement | Deliberate production break | Assertion evidence |
| --- | --- | --- |
| 1, plain and instance End | Add 0.001 to offered End X in `host_snaps::query` | Exact coordinate assertions fail for both plain and placed instance |
| 2, circle center | Add 0.001 to offered Cen X | Cylinder center coordinate assertion fails |
| 3, topology-only count | Emit every solid edge twice in `snap::snapper` | Six targets versus three |
| 1, nonidentity placement | Drop instance placement X translation in `authority::display_of` | Placed-instance geometry/bounds assertion fails |
| 4, moved instance | Keep old archive bytes for instance in `Document::transformed_object` | New test fails at `moved End` |

The initial movement mutation also failed on the unchanged one-record assertion;
it was rerun with the geometric assertion first to prove direct snap sensitivity.
No compiler failure is counted as mutation qualification. A command timeout
interrupted the mutation batch; restoration and the last mutation were explicitly
rerun before final validation. No deliberate fault remains in the commit.

## Final scoped validation

- Exact host library: **390 passed, 0 failed, 1 existing ignored**.
- `cargo fmt --manifest-path native/narwhal_host/Cargo.toml --check`: passed.
- Host lib/tests Clippy with `-D warnings`: four pre-existing diagnostics, reproduced
  on exact base with identical locations: `app/curve_cmds.rs:399` redundant closure,
  `:693` unnecessary map_or, `ui.rs:1428,1429` doc lazy continuation.
- Host lib/tests Clippy with only those three baseline lint categories allowed
  on the command line, still `-D warnings`: passed. No source suppressions added.
- `git diff --check`: passed.

Built this checkout's geometry core, host worker and converter supervisor; cached
pinned openNURBS and matching OCCT dependencies were read-only inputs, not newly
qualified kernel builds. The first broader run had two missing-supervisor errors;
after building the actual required binaries, the complete library passed without
test changes. The library includes existing offscreen render tests; no GUI window
was opened. Builds/tests/fmt/Clippy serialized through the shared build lock in
`nw-cap.slice`, nice 19, four Cargo jobs, debug info off, incremental off.

No Python changes, geometry changes, new dependency, GUI/Blender run, remote
server use, publication, or full desktop/cross-platform/release qualification.
The issue's other snap modes are not newly comprehensively qualified by this
bounded four-acceptance checkpoint.
