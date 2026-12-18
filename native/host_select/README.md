# host_select -- mouse selection for the native host

GPL-3.0-or-later. Pure Rust on `ui_core::selection_gesture` (drag direction, modifier
action, choices route). Works on the DISPLAY data the host draws; never edits the
document.

| Rule | Source |
|---|---|
| Left-to-right drag = Window (whole projected world box inside), right-to-left = Crossing (drawn polylines/points/faces touch the rectangle, incl. a rectangle inside a face) | selection_gesture `drag_mode`; `ui._object_rectangle_hits` |
| A press ON an object is a pick however the hand moves; Alt forces the rectangle; <= 3 px is always a click | #1031 `press_is_pick` (mirrored here until g37-pick-1031 merges) |
| Plain replaces (click on nothing clears), Shift adds, Ctrl removes (wins over Shift); Shift/Ctrl on nothing changes nothing | `select.apply`, `modifier_action` |
| Click aperture 6 px objects, 10 px sub-objects; face interior = distance 0 | `pick_candidates.at`, `ui.CURVE_PICK_PX`, `SUBOBJECT_PICK_PX` |
| Visibility AT the hit: a candidate behind a nearer opaque face (any visible object, locked ones too) is dropped; equal depth is visible; wireframe has no opaque faces | `pick_candidates.at` |
| Order Vertex, Edge, Face, Object, then distance, depth, document order | `pick_candidates.at` priority |
| 0 candidates: plain click clears; 1: chosen directly; >= 2: "Choose object" menu anchored +8/-8 px, nothing changes until a row is confirmed (`Selector::choose`), cancel = no-op | `resolve_choices_route`, `selection_menu.open` |
| Groups: one candidate per group; selecting/removing a member acts on the whole group; Ctrl+Shift picks a single member; rectangles expand groups | `grouped_pick_candidates`, `_select_object_hit` |
| Ctrl+Shift click: brep faces/edges/vertices (`Key::Part`), toggled in `Selection::parts`; a plain object pick clears parts | `_apply_subobject_hit` |
| Hidden objects: never pickable, never occlude. Locked: never pickable/rectangle-selected, still occlude | `sync_locked_selectability` |

Not implemented here: sub-object rectangles, control-point rectangles (points on),
Sweep alignment clicks, command-step answering -- the host's command runner owns those.

## Wiring into narwhal_host (not done here)

On document change, per object: `Object { id, label, group, locked, hidden, display,
parts }` where `display` is what the viewport draws (curve/edge polylines, face
triangles, points) and, for breps from `host_document::display::decode`, `parts` holds
one `Part` per face (its triangles), edge (its polyline) and vertex. Per gesture:
`Selector::release(&scene, &view, press, release, Mods{shift, ctrl, alt})`; on
`ClickResult::Menu` show the rows (labels) at `anchor` and call `Selector::choose`
with the confirmed row; on `Selected` update highlight and selection.

## Tests

`cargo test`: 9 golden tests; 12 mutations seen RED (see commit message).
