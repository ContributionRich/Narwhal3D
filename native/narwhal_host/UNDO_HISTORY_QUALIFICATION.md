# One native Undo history and memory budget (#1252)

## Implementation

The existing authoritative `host_document::History` remains the **only** stack.
Object geometry, exact OCCT masters and recipes, layers, properties, named CPlanes
and active viewport CPlanes use its transactions. No application-side edit stack
was introduced.

`Document::set_undo_memory_budget(bytes)` sets the retained-history charge limit;
`history_usage()` returns Undo/Redo counts, charged bytes and configured budget.
The default is 256 MiB (OURS). This is a conservative **retained history charge**,
not total application RSS: it includes owned vector/string capacities, before/after
archives, master bytes and nested summary JSON, and table snapshots. Shared Arcs
are charged in full per occurrence. Document/render/runtime baseline memory is
not the history budget. A single oversized record is purged without cancelling
the committed edit. The existing record-count limit is retained.

Undo and Redo are charged together. Purging removes the oldest Undo record and
advances the history floor; if only Redo remains, the farthest future is removed,
keeping a contiguous next-redoable prefix. Notices aggregate purged counts and
report remaining Undo/Redo steps through the host transcript. A new edit still
clears Redo. First Ctrl+Z or a history menu/toolbar action cancels a running
command without navigating history; a second press undoes the preceding edit.
The old Esc-first refusal test was updated to the issue's new explicit contract,
with additional cancellation, second-press Undo and Redo assertions.

## Active CPlane integration

`App::set_viewport_cplane(pane, final_frame)` is the common commit entry point.
It binds the current pane frames before the first edit, then makes one document
table transaction. Undo/Redo reapply the document's frame to camera/grid and runner.
Invalid frames refuse; equal frames add no record. Storage is reserved document
text `Narwhal3D:ViewportCPlanes`, indexed by the existing saved-layout pane slot.
No geometry is transformed by changing a construction plane.

This branch exposes World Top/Front/Right commands and refuses other forms by
name. **When integrating the separate B5 producers**, route their final frames
through this entry point and remove B5's pane-local CPlane history/Undo handler.
Keep B5's full parsing/pick/preview behavior instead of the bounded World dispatcher
in `app/history_cplanes.rs`. Do not merge a second stack. Reordering/splitting
layout slots must remap the stored planes with that layout; dynamic-layout
integration across B5/B8 remains an integration qualification, not proven here.

## Executed tests

`tests/undo_history.rs`: **7 pass**, using the actual native application and
openNURBS/OCCT authority, not mock history:

1. Twenty mixed create/boolean/move/layer edits undo to empty and redo to the
   identical objects, exact archived geometry/master bytes/recipes and layers.
2. Small budget purges oldest steps, reports counts, stops at a valid boundary;
   Redo is also charged and a zero budget purges it.
3. A new edit after Undo clears Redo.
4. Ctrl+Z/Ctrl+Y and actual Edit/History menu clicks and Standard toolbar left/right
   clicks follow the same cancellation/Undo/Redo path.
5. Property and named-CPlane records share object history.
6. Actual active CPlane World command interleaves with lines/properties; camera and
   runner restore on Undo/Redo, other panes stay unchanged; no-op/invalid cases.
7. Actual OCCT masters and archives are charged; a large new property record is
   purged on commit while the exact master and committed edit remain intact.

Full headless native host library: **300 passed, 1 existing ignored**.
Document library/history/settings/states: **17 passed**. Host exact all-targets
and document all-targets Clippy `-D warnings`, fmt checks and diff check passed.

Temporary production mutations, each assertion RED (not compiler/linker failure),
then original source restored and final seven tests GREEN:

| Break | Witness |
|---|---|
| Skip Undo change application | 20-step exact state compare |
| Ignore byte budget in trim | purge/count boundary |
| Retain Redo on push | new edit clears Redo |
| Refuse rather than cancel active command | actual keyboard/menu/toolbar test |
| Drop chrome command callback | actual menu/toolbar test |
| Cancel active CPlane transaction | active-plane command's history increment |
| Charge archive payloads as zero | actual exact retained-byte lower bound |
| Skip budget trim on new commit | oversized record must purge |

An interrupted editing mistake temporarily truncated the integration test file;
the resulting **zero-test run was rejected**, all tests were restored and executed.
A shared target collision between the two clone paths once produced duplicate
symbols; only this worker's path-package artifacts were cleaned under the shared
lock. That linker failure was not counted as mutation evidence.

All builds/tests/fmt/Clippy ran in nw-cap.slice at nice 19, jobs 4, debug=0,
incremental=0, serialized through the shared build lock. Existing native OCCT and
openNURBS caches were read; the exact-base geometry core and the headless geometry
supervisor were built privately. No Python, GUI window, Blender, design server,
public publication or personal-tree writes. No full desktop/cross-platform gate
or integrated B5 branch qualification is claimed.
