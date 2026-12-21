# Axis orientation gizmo: Rust core and host boundary (#1307)

This adds a second viewport orientation widget, an **axis orientation gizmo**:
six axis endpoints that follow the camera orientation, with no cube, no face
polygons and no 3x3 grid. It is additive alongside the existing view cube
widget (#1097 / PR #1098), which keeps its module, exports, routing stage and
tests intact. A host selects which widget to use through the independent
off-by-default View-options switches.

## Clean-room and IP note

This implementation was written from the behaviour specification in #1307
only. No third-party gizmo source code was opened, copied, ported or
translated, and no third-party icons, bitmaps, SVGs or exact colour values
were reused. Every shape is original geometry generated in Rust, and every
colour comes from `native/ui_core/src/theme.rs` tokens (`AXIS_X`, `AXIS_Y`,
`AXIS_Z`, `TITLE_CHIP_BG`, `CHIP_TEXT`, `ACCENT`). Keep the terminology
neutral ("axis orientation gizmo") in code, docs and future PRs; this is
important for avoiding patent, trademark and copyright claims or other IP
issues.

## What is in `ui_core`

- `view_gizmo.rs` — endpoint projection, depth-sorted layout, circular hover
  footprint, depth-resolved endpoint hit test, six axis-view target quaternions
  with aligned-axis flip, shortest-path slerp/eased 200 ms transition, clamped
  turntable orbit-drag math, click-slop classification, and the complete NWDL
  draw list.
- `view_gizmo_ffi.rs` — view-gizmo ABI 1: `abi`, `layout`, `hit`, `draw`,
  `enabled`, `set_enabled`. `draw` returns the standard NWDL draw-list bytes
  in a two-pass call; a disabled gizmo still returns a valid, empty list.
  `layout` writes zero endpoints, `hit` reports `NO_AXIS` and `draw` paints
  nothing while the View-options switch is off (fail closed).
- `view_cube.rs`, `view_cube_ffi.rs` and `view_cube_tests.rs` — unchanged: the
  cube's face polygons, 3x3 cells, 26 edge/corner snaps, `ViewCube` routing
  stage and `narwhal_ui_view_cube_*` ABI 1 exports remain available.
- `routing.rs` — the pointer plan keeps `PTR_VIEW_CUBE`/`ViewCube` and adds a
  separate `PTR_VIEW_GIZMO`/`ViewGizmo` claim: the gizmo is chrome before
  selection or a point pick, never over the floating autocomplete list, and the
  `GIZMO_DRAG` capture owner holds pointer moves and the left release until
  the drag ends.
- `theme.rs` — `AXIS_X`, `AXIS_Y` and the new `AXIS_Z` token in both light and
  dark palettes.

Everything painted is in the draw list. There is no host-side polygon, colour,
label-placement or hit-test fallback, and no Python widget code or fallback.

## Geometry and behaviour

The identity view quaternion is Top view. Each world unit axis is rotated by
`conj(camera_quat)` into view space `v`; its endpoint is
`centre + ring_radius * (v.x, v.y)` with depth `v.z` (larger is nearer). Region
pixels use the same bottom-left origin and +y-up convention as the viewport
chrome and the view cube widget, so +Y is up on screen. Layout returns
endpoints back to front by depth, so +X is right, +Y is up and +Z is toward the
viewer at identity.

- **Placement:** an 88 px square at 100% DPI (inside the 80-100 px target), just
  below the pane corner button with the same region-fit rule as before. All
  radii, line width and placement scale with the DPI factor; the layout is
  `None`/hidden when the pane cannot fit the box.
- **Drawing, back to front:** a translucent circular backdrop while the pointer
  is inside the footprint; thin spokes from the centre to positive endpoints;
  then the endpoint discs. `+X`, `+Y`, `+Z` are full-size 10 px discs in their
  raw axis tokens with an `X`/`Y`/`Z` label. `-X`, `-Y`, `-Z` are smaller 7 px
  muted discs with no label until hovered, when they gain an accent highlight
  ring and signed label. Farther endpoints have lower alpha. Discs are
  tessellated as 32-segment triangle fans; no circle primitive or new
  dependency was added.
- **Hit testing:** the front-most endpoint whose disc contains the pointer;
  overlapping endpoints resolve by depth. `pointer_inside` reports whether the
  pointer is inside the circular hover footprint, including empty space between
  endpoints.
- **Click:** press/release movement within 4 px is a click. The six axis snaps
  reuse the tested face-centre quaternions: `+X` Right, `-X` Left, `+Y` Back,
  `-Y` Front, `+Z` Top, `-Z` Bottom. Clicking the endpoint of the axis currently
  being viewed flips to its opposite view.
- **Drag:** left-button drag on the gizmo returns only an updated camera
  orientation (`orbit_drag`). Target and zoom are not inputs to the gizmo and
  are never changed. Sensitivity and per-step yaw/pitch are clamped.
- **Transition:** `transition_quat` uses eased shortest-path quaternion slerp
  over 200 ms; with animations disabled it returns the target immediately.
- **View options:** off by default (`AxisGizmoOptions::default().enabled ==
  false`); `enabled`/`set_enabled` back the gizmo's independent FFI switch
  (`narwhal_ui_view_gizmo_enabled` / `narwhal_ui_view_gizmo_set_enabled`).
  The view cube keeps its own off-by-default switch, so a host can select
  either widget without changing the other.

## ABI change

This is an additive ABI change. View Cube ABI 1 (`narwhal_ui_view_cube_abi`
and its `layout`, `hit`, `draw`, `enabled`, `set_enabled` exports) and its
struct layouts are unchanged. The gizmo adds a new export family,
`narwhal_ui_view_gizmo_*` (view-gizmo ABI 1), with its own documents and
struct layouts in the C header, README, `EXPORTS`, `release_ui_core.json`,
`scripts/test_release_ui_core.py` and the source manifests. No existing export
was renamed or removed, and the `ViewGizmo` routing stage has its own code
(50) next to the cube's stage code (49).

Struct sizes confirmed with a C11 probe against `narwhal_ui_core.h`:

```text
ViewCube Face=88 Hit=112 Colors=128 DrawInput=224
ViewGizmo Endpoint=40 Hit=80 Colors=192 DrawInput=280
```

## What a host does

`native/narwhal_host` does not exist in this checkout; the native host wiring is
tracked by #1099 and must use this ABI rather than add a second implementation.
The host boundary is:

1. Read `view_rotation`, the viewport region size, the corner-button rectangle
   and the DPI scale; compute the box with `box_for_region` (the FFI exposes the
   same `(x0, y0, size)` input convention).
2. Call `narwhal_ui_view_gizmo_draw` with the box, region, hovered endpoint,
   pointer-inside flag, theme colours and font, then paint the returned NWDL
   bytes with `ui_paint_wgpu` (or any thin GPU adapter).
3. Call `narwhal_ui_view_gizmo_hit` for hover/click. The reply carries the
   hit endpoint, inside flag, endpoint geometry and target quaternion.
4. On click, snap the view using the returned target quaternion and the host's
   own axis-view operator so the construction grid follows. On drag, route
   moves/releases through the `GIZMO_DRAG` capture stages and apply the Rust
   orbit-drag orientation step without changing target or zoom.
5. Bind `narwhal_ui_view_gizmo_set_enabled` to **View options** (and keep
   `narwhal_ui_view_cube_set_enabled` for the cube). Both switches are off by
   default; whichever widget the host enables reports its own hit bit
   (`PTR_VIEW_CUBE` / `PTR_VIEW_GIZMO`), and both hit paths stay fail-closed
   while their switch is off.

## Mutation evidence

`native/ui_core/tests/view_gizmo_mutations.rs` is an opt-in Rust test that copies
the crate to a disposable temp directory, breaks one behaviour at a time in the
copy, requires a genuine assertion RED, restores the copy and requires GREEN
again. The working tree is never touched and no repository Python is involved.
Run:

```text
cargo +1.95.0 test --manifest-path native/ui_core/Cargo.toml \
    --test view_gizmo_mutations --locked --offline -- --ignored --nocapture
```

Observed on 2026-12-21 (macOS aarch64, Rust 1.95.0):

```text
control-before-depth: GREEN
depth-order-broken: RED (assertion failure, not compile failure)
  layout must be back-to-front: Endpoint { axis: PosZ, ..., depth: 1.0 }
  then Endpoint { axis: PosX, ..., depth: 0.0 }
control-restored-depth: GREEN
control-before-axis: GREEN
axis-view-mapping-broken: RED (assertion failure, not compile failure)
  PosX: [0.5, 0.5, -0.5, -0.5]
control-restored-axis: GREEN
RED then GREEN observed; depth ordering and axis mapping are covered
test result: ok. 1 passed; 0 failed
```
