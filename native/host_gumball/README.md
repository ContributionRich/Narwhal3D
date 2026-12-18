# host_gumball -- the Gumball for the native host

GPL-3.0-or-later. Pure Rust on `ui_core` (handle geometry and pick choice, already
the app's code) and `pure_core` (handle + modifiers -> mode routing, Grid Snap).
Everything ends in a 4x4 row-major MATRIX (`M4`, p' = M p). Applying it to the
selection -- exactly, as one Undo record -- is the host's job; this crate never
touches document geometry.

| Piece | API | Ported from |
|---|---|---|
| handles | `handles(origin, axes, size_world, view_dir, extrude)` | ui_core `build` with `PROPORTIONS` (= `gumball.PROPORTIONS`), plane angle 50 deg |
| picking | `pick(&handles, project, mouse, size_px)` | nearest projected hot polyline per handle, ui_core `pick_scored` (11 px; menu ring radius + 2 px) |
| modes | `drag_mode(kind, shift, ctrl)` | pure_core `route_drag_mode`; refused modes keep the app's messages |
| drag | `Drag::begin(...)`, `Drag::update(&Pointer, &DragSettings) -> Update { total, extrude }` | `ui._gumball_update` |
| typed values | `typed(mode, axis, value, &frame)` | `gumball.numeric_kind` (distance / angle deg / factor) |

Drag behaviour (all from the app): Move and Scale measure mouse travel along the axis
AS DRAWN on screen; Move snaps the distance to the grid when Grid Snap is on, else
applies Drag Strength. Scale1D/3D switch live with Shift; factors never drop below
1e-4 (flatten, never mirror). Rotate accumulates the swept angle on the rotation plane
(right-handed); Shift rounds the total to 45 deg; no object snaps while rotating.
Move-2D removes the plane-normal component; Grid Snap (3-D, CPlane) or, for the origin
handle, a Snappy object snap puts the widget CENTRE on the snapped point. Scale2D is
the ratio of in-plane distances from the origin. Extrude modes return a distance or
vector (`Update::extrude`) and the identity matrix -- the host builds the extrusion.
Copy (Alt tap toggles, hold >= 250 ms is momentary) is for Move/Move-2D/origin only.

Not implemented, refused by name: Ctrl-Rotate loft, Shift Both-Sides extrude, Cut.
Alignment frames (CPlane/World/View/Object) come from the host (`pure_core::gumball_frame`
for Object); the menu entries live in the host UI.

## Wiring into narwhal_host (not done here)

Per frame: `handles(...)` with `size = DEFAULT_SIZE_PX * world_per_pixel_at(origin)`,
draw `polylines`/`solids` (ui_core `shade` for shading). On press: `pick`, then
`Drag::begin` with the axis projected to screen (`axis_2d`), its world length, the
scale handle position (`PROPORTIONS.scale_at * size`) and the pointer's plane hit. On
move: compute the mouse ray's hit on the plane the mode needs, call `update`, preview
`total`; on release apply `total` once via the exact transform path. Click without
drag: `numeric_kind` -> prompt -> `typed`.

## Tests

`cargo test`: 9 golden tests (handle positions, pick priority/tolerances, routing,
move/strength/grid, rotate + Shift steps, Scale1D/3D/2D, Move-2D/origin snapping,
typed values, extrude distance). 10 rules mutation-tested (see commit message).
