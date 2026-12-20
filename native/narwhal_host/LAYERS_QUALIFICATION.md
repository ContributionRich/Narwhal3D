# Native Layers panel (#1246)

The existing native panel already creates/renames/deletes layers, sets colors and
changes visibility/lock in document transactions. The base showed a flat table,
kept a separate non-undoable current-layer override, and defaulted to excluding
locked objects from snaps. This change closes those three gaps:

- Stable preorder and indentation display parent/child layers, while row action
  IDs remain document indices, not visual positions. Imported cycles are bounded
  and remain visible rather than disappearing from the panel.
- `Authority::set_current_layer` uses the existing document table transaction.
  The document is now the only current-layer authority for new objects, Undo,
  Redo, save and reopen; the parallel override is removed.
- OURS, explicitly required by #1246: native startup enables SnapToLocked.
  Locking still prevents picking, not display or snapping. The explicit user
  SnapToLocked toggle remains available. This differs from the base default.

Measured source baseline: `narwhal3d/rightpanel.py` defines Name, Current, Color,
On, Lock and Menu controls; `Authority::new_layer` reproduces the existing
numbered names. Native base `app.rs::sync_layers` flattened document order;
`chrome_input` assigned `Authority.current_layer` directly. No desktop/Blender
runtime was launched for measurement; this is source and headless execution
qualification, not interactive visual qualification.

## Acceptance witnesses

Six `app::layers_acceptance` tests use the actual App, chrome hit rectangles,
openNURBS document and real private `.3dm` files:

1. A Default child appears in preorder with depth 1 and retains its parent UUID
   after save/reopen, even when inserted after another root.
2. Hidden-layer objects leave shared display, wire/shaded data, picking and snaps
   in all four viewports.
3. Locked-layer objects remain visible and snappable but unpickable in all panes.
4. Rename, color, visibility, lock and current-layer each add exactly one history
   step, Undo restores the whole layer/current table and Redo restores the edit.
5. Deleting a noncurrent, nonempty layer reports its object count and refuses
   without adding history.
6. Layer records (tree, color, visibility, lock) and current layer compare equal
   after actual `.3dm` save/reopen, including the authority used for new objects.

Every witness was observed assertion-RED under a temporary production mutation:
drop tree depth, bypass hidden-layer display filtering, disable locked snaps,
cancel current-layer transaction, bypass nonempty-delete guard, and return a
fallback layer instead of the persisted current layer. All restored before
GREEN. Additional chrome paint-list test proves 24 px depth-2 indentation and
unchanged action ID; dropping indentation also produced assertion RED.

Focused host layer regression suite: 14 passed, no failures or skips. Chrome
suite includes headless layout/event tests and existing offscreen GPU pixel test;
no GUI window. Strict Clippy and formatting checks run for affected crates.
Existing host_document no-exact-feature dead-code warnings are dependency
warnings, not suppressed. Full desktop gate, cross-platform clipboard/window
behavior and exact OCCT geometry suites are outside this layer-only checkpoint.
No geometry producer, Python source or public artifact was changed.
