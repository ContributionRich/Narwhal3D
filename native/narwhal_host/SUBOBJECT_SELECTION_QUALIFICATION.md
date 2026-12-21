# Sub-object selection qualification (#1132)

MEASURED on the `d3e2badd` implementation: existing Ctrl+Shift picking,
`SubObjectFilter`, exact topology indices, and archive persistence already exist.
This checkpoint adds acceptance witnesses, not another selection engine or a
production geometry/history change. New witnesses are in `src/app.rs`, the
`exact_solids` test module, named `h1132_*`.

## Acceptance coverage

- Box top face: full `(object UUID, Face, topology index)` key survives three
  cold display-cache rebuilds and actual Undo/Redo. Exact signature independently
  resolves the selected index to a planar face with area 16 and centroid Z=4.
  One Undo removes the sole creation; Redo restores the identical authoritative
  object, archive/master and recipe. Picking/filter commands add no history.
- Cylinder top edge: the picked index resolves through the exact-master
  signature ABI to `CIRCLE`, length `4*pi`, centroid Z=4. Display sampling grows
  after zoom, but the full key and exact signature remain unchanged. Document
  master is unchanged, airtight, with two planar faces and one cylindrical face;
  three drawable topology edges are two circles and one seam, not mesh segments.
- Actual `SaveAs` and `Open`, separately for `.narwhal` and `.3dm`: all three
  box face/edge/vertex full UUID-qualified keys and exact-master signatures agree
  before/after. Open has empty history; selection creates no second Undo stack.
- Positive face-only, edge-only and vertex-only pointer picks; filtered selectable
  parts contain only the requested kind. The vertex signature has the expected
  exact coordinate and valence 3. Vertices-only rejects a face-interior pick;
  `All` restores all three kinds.

The hit location uses existing display-only picking. Exact identity and
measurements come from the authoritative B-rep ABI, not the display triangles
or sampled edge lengths. No analytic document geometry is replaced by display
geometry. This qualifies unchanged topology through redraw/history/archive, not
persistent naming across arbitrary topology-changing operations.

## Deliberate production faults

Each fault was applied independently, observed assertion RED (exit 101), fully
restored, and rerun GREEN. No compiler failure counted as RED.

| Fault | Witness failure |
| --- | --- |
| Shift face topology indices in `mouse::scene` | Box picked signature has wrong centroid Z |
| Shift exact edge indices in `mouse::scene` | Cylinder resolves to `LINE`, not `CIRCLE` |
| Corrupt UUID mapping after opening a saved document in `parts_by_id` | Full face key differs after `.narwhal` Open |
| Corrupt UUID mapping only for `.3dm` paths | Full face key differs after `.3dm` Open |
| Bypass `select_scene` kind filtering | Selectable parts include disallowed kinds |
| Shift vertex topology indices in `mouse::scene` | Vertex resolves to Z=0 instead of Z=4 |

## Validation

Own geometry_core, host geometry-worker executable and converter supervisor built
from the checkpoint source, with existing openNURBS and OCCT SDK inputs. Linux,
headless only; no GUI window or Blender build/run.

- Four new `h1132_*` tests GREEN; six existing subobject-filtered tests GREEN.
- Complete exact host library: **393 passed, 1 existing ignored**.
- Complete host_document: **126 passed**, including doc-tests.
- host_select: **9 passed**; host_scene: **3 unit + 1 integration passed**.
- Host `cargo fmt --check` and `git diff --check` GREEN.
- Strict exact all-target Clippy reports four existing diagnostics, byte-identical
  to a fresh run with exact-base `app.rs`: redundant closure and unnecessary
  `map_or` in `app/curve_cmds.rs`, plus two doc-list continuations in `ui.rs`.
  Scoped all-target Clippy GREEN with only command-line allowances for
  `clippy::redundant_closure`, `clippy::unnecessary_map_or` and
  `clippy::doc_lazy_continuation`, retaining `-D warnings`. No source suppression
  or unrelated lint cleanup.

An initial full host run had two missing-supervisor refusals. After building the
actual supervisor and host worker, the unchanged tests pass in the complete run;
no assertions were relaxed. All builds/tests/fmt/Clippy serialized under the
shared build lock in `nw-cap.slice`, nice 19, four Cargo jobs, debug info off and
incremental compilation off. Mutation/restore and validation logs are local,
ignored evidence, not committed artifacts. No new Python (whole tracked
repository 16,612,234 bytes, net zero). Full desktop/cross-platform/release gates
and `run_tests.sh` are not claimed; the local GUI prohibition remains in force.
