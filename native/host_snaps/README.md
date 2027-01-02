# host_snaps -- object snaps (Osnap) for the native host

> **Note.** References below to a Python or Blender host, tooling or test are historical: that code has been removed, and the application is now the native Rust host only.

GPL-3.0-or-later. Pure Rust, depends only on `pure_core` (no C ABI feature).
Snapping returns a location; it never changes document geometry.

## Modes and what each does on EXACT geometry

Every candidate is the document's own NURBS evaluated by `pure_core::nearest::Nurbs`
at a solved parameter. No display polyline or tessellation is read.

| Mode | Source | How |
|---|---|---|
| End | curve / brep edge | ends; every vertex of a degree-1 curve; one seam point when closed |
| Mid | curve / brep edge | degree 1: each segment, the closing segment, then the whole-curve arc-length midpoint; else the exact arc-length midpoint (Gauss-Legendre on the exact speed, inverted by Newton/bisection) |
| Cen | curve | circle/arc/ellipse recognised from the exact curve (planar, all samples on the fitted circle/conic within 1e-9 x size -- tolerance OURS); closed polyline: corner average |
| Quad | curve | extremes along the CPlane X and Y axes: roots of C'(t).axis per span, plus breaks/ends; order u-min, u-max, v-min, v-max, duplicates removed |
| Knot | curve | distinct interior knots (never End) |
| Near | curve | the curve point whose SCREEN projection is closest to the pointer (golden section on exact points); only when no other snap is in range |
| Perp | curve, needs a previous point | roots of (C - base).C', end feet of open curves excluded |
| Tan | curve (degree >= 2), needs a previous point | planar: roots of n.((C - base) x C'); else zeros of the cross product |
| Int | curve pairs and a curve with itself | `pure_core::curvex` (the app's `intersect.curve_curve`: span subdivision then Newton on the true curves), tol 1e-6, depth 40; self-intersections solved separately |
| Point | point / point cloud | the points |
| Vertex | mesh vertices | "Snap to a mesh or SubD vertex" |

Construction guides (`Guide`, `Snapper::set_guides`) are endless straight lines beside the
targets. They offer Near (solved exactly on the projected line) and Int (with each other and
with curves, on the curve), nothing else. A curve that runs along a guide has no Int with it.

Choice (MEASURED from `osnap.best_on_screen` / `_choose`): pixel distance (radius
inclusive), Near only as fallback, ties by distance rounded to 1e-9 then mode order
Cen End Int Knot Mid Near Perp Point Quad Tan Vertex, then generation order (per
target: Point/Vertex, End, Mid, Cen, Quad, Knot; then Perp, Tan by target; then Int).
Locked targets are skipped unless `snap_to_locked`. Targets whose projected world box
cannot reach the pointer are culled (never culled when the box reaches the eye plane).

`Settings` is the Osnap control: enabled set (default Cen End Mid Point Quad, OURS),
Disable, Project, radius 10 px (OURS), SnapToLocked (off). `active(suspend, first_point)`:
Alt inverts Disable; Perp/Tan are dropped on a command's first point.

The marker is the same open square for every mode (ui_core `ui_snap_marker`); draw
`Snap::label()` beside it at `Snap::screen`.

### Deliberate differences from the Blender-hosted app

* The app offers the CHORD midpoint of a smooth curve's two ends as a Mid (it is
  not on the curve); this crate does not.
* The app's Perp/Tan/Int/Quad/Mid use a 128-sample display polyline; here they are
  solved on the exact curve (the app's own code calls its route APPROXIMATE).
* The app's Knot list is empty for real curves (`bridge.curve_snap_target` passes no
  knots); here Knot snaps to the interior knots, as the help describes.
* Vertex is implemented (mesh vertices); the app reports it unimplemented.
* Not implemented (no snap is offered, never a stand-in): Mid-only segment
  proximity, edit points other than the ones the host passes as control points.

### Added in the second pass

* **Quad on oblique ellipses:** the axis ends (normal feet from the recognised centre)
  are added after the CPlane extremes, duplicates removed (help: object_snaps, Quad note).
* **Control/edit points:** `Target::set_control_points` with the points the host
  displays (PointsOn or selected grips); they are Point snaps (help: Point).
* **Int on one curve:** a curve crossing itself (grid seeds, Gauss-Newton on the exact
  curve; a closed seam is not a hit). `Snap::other == Some(self)`.
* **One-shot snaps:** `Settings::one_shot("end")` (typed name or Shift-click) makes
  that snap the only one for the next pick; `Settings::picked()` spends it. OURS: it
  applies even with Disable on; Perp/Tan still never on a first point.
* **SmartTrack basics** (`SmartTrack`, help options/modeling_aids_smarttrack): hover
  capture for End/Point/Mid/Cen/Vertex only, Ctrl manual capture, clear, max count
  dropping the oldest, CPlane-ortho tracking lines and crossings of two smart points'
  lines (crossing preferred, OURS). Refused by name (`SmartTrack::unsupported()`):
  OrthoAngle, tan/perp tracking lines, tracking-line x curve intersections, guides,
  typed distances. Delay and max count have no documented defaults: caller supplies.

## Wiring into `native/narwhal_host` (not done here; that crate has another owner)

```rust
// on document change, from host_document::display::decode(archive):
let mut s = narwhal_host_snaps::Snapper::new();
match geometry {
    DisplayGeometry::Curve(c) if c.dim == 3 =>
        { s.push(Target::new(id, 0, Geometry::Curve(Curve::new(c.order, c.knots, c.cvs, c.rational)?), locked)?); }
    DisplayGeometry::Brep { edges, .. } => for (i, e) in edges.into_iter().enumerate() {
        s.push(Target::new(id, i as u32, Geometry::Curve(Curve::new(e.order, e.knots, e.cvs, e.rational)?), locked)?);
    },
    DisplayGeometry::Point(p) => { s.push(Target::new(id, 0, Geometry::Point(p), locked)?); }
    DisplayGeometry::Points(v) => { s.push(Target::new(id, 0, Geometry::Points(v), locked)?); }
    DisplayGeometry::Mesh { vertices, .. } => { s.push(Target::new(id, 0, Geometry::MeshVertices(vertices), locked)?); }
    _ => {} // surfaces/unsupported: no snaps yet
}
// per pointer move (camera.view_projection() is row-major; x0/y0/width/height the pane):
let view = View { matrix: cam.view_projection(), x0: cam.x0, y0: cam.y0, width: cam.width, height: cam.height };
let snap = s.query(&Query { view: &view, mouse: [x, y], cplane, modes: settings.active(alt, first_point),
    radius_px: settings.radius_px, base: previous_point, snap_to_locked: settings.snap_to_locked,
    project: settings.project })?;
// marks.snap = snap.map(|s| (s.screen, s.label())); the pick point is s.point.
```

Only visible objects should be pushed (the help's default is visible-only snapping).
A curve `Curve::new` refuses (`CurveRefusal`) offers no snaps; report it, do not
substitute a polyline.

## Tests

`cargo test` (19 golden tests ported from `spike/test_osnap.py` and selection_core's
snap tests, re-run on exact NURBS, plus exact-only cases: rational circle Near/Tan/
Int/Quad, arc Mid, cubic Knot, ellipse Cen, perspective). Each rule was mutation-
tested (see the commit message).
