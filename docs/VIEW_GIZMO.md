# Axis orientation gizmo: Rust core and host boundary (#1307)

The viewport orientation widget is an **axis orientation gizmo**: six axis
endpoints that follow the camera orientation, with no face polygons and no 3x3
grid. It replaced the earlier corner widget (#1097), whose module, exports,
routing stage and tests were removed.

## Clean-room and IP note

This implementation was written from the behaviour specification in #1307
only. No third-party gizmo source code was opened, copied, ported or
translated, and no third-party icons, bitmaps, SVGs or exact colour values
were reused. Every shape is original geometry generated in Rust, and every
colour comes from `native/ui_core/src/theme.rs` tokens (`AXIS_X`, `AXIS_Y`,
`AXIS_Z`, `TITLE_CHIP_BG`, `CHIP_TEXT`, `ACCENT`). Keep the terminology
neutral ("axis orientation gizmo") in code, docs and future PRs.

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
- `routing.rs` — the `PTR_VIEW_GIZMO`/`ViewGizmo` claim (bit 37, the removed
  widget's hit, is reserved and plans nothing): the gizmo is chrome before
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
chrome, so +Y is up on screen. Layout returns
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
  The native host does not use this switch: it calls the Rust API with the gizmo
  on and keeps its own saved `view_gizmo` setting, on by default.

## ABI

View-gizmo ABI 1 is the `narwhal_ui_view_gizmo_*` export family, documented in
the C header, README, `EXPORTS`, `release_ui_core.json` and the source
manifests. The `ViewGizmo` routing stage has code 50; code 49 (the removed
widget's stage) is not reused. Struct sizes confirmed with a C11 probe against
`narwhal_ui_core.h`:

```text
ViewGizmo Endpoint=40 Hit=80 Colors=192 DrawInput=280
```

## The native host

`native/narwhal_host/src/view_gizmo.rs` builds one gizmo per visible
**perspective** pane from that pane's camera and rectangle (top-right corner,
below the title strip) and paints ui_core's draw list through the overlay
painter. Parallel panes (Top, Front, Right, ...) have none by default; a pane
that changes projection gains or loses its gizmo at the next frame. OURS #1617:
the opt-in `view_gizmo_all_panes` preference (Options > View: Viewports >
"Axis gizmo in parallel views too", off by default) also shows it in parallel
panes. It is on by default and saved as the `view_gizmo` preference; the
`ViewGizmo` command, View > View options > Axis gizmo and Options > View:
Viewports > "Axis gizmo in perspective views" all set the same value.
`src/app/gizmo_input.rs` routes the pointer:

1. Hover: the front-most endpoint under the pointer is highlighted and the
   backdrop shows while the pointer is over the footprint.
2. Press on a gizmo: its pane becomes active and the press is grabbed, so
   nothing underneath is picked, selected or placed, even while a command waits
   for a point.
3. Release within the 4 px click slop on an endpoint: the pane turns to look
   along that axis (`target_quat`) and keeps its projection (a perspective pane
   stays perspective; with the opt-in, a parallel pane stays parallel); target,
   distance, CPlane and name are kept. Clicking the axis already viewed flips
   to the opposite side. A locked pane refuses by name. Changing a pane's
   projection is the pane controls' and the title menu's Set View job (below),
   never the gizmo's.
4. Drag past the slop: every move applies `orbit_drag` to that pane's camera
   rotation only. A drag never ends in a snap.
5. View history: the press goes through `press_with`, which settles the view
   history first, so each snap and each whole drag is one UndoView/RedoView
   step, and the resulting view saves and restores with NamedView.

The snap is immediate; the 200 ms `transition_quat` animation is not yet used
by the host.

Host witnesses: `native/narwhal_host/tests/view_gizmo_acceptance.rs` and the
unit tests in `src/app/gizmo_input.rs` and `src/app/viewmenu.rs`.

### Pane controls (#1617)

Every pane's title strip also carries, left of its corner button
(`viewchrome::pane_controls`, drawn in `ui.rs`, routed in
`src/app/pane_controls.rs`): a magnifier button (Zoom Extents for that pane
only, exact bounds, the clicked pane made active), a `PERSP`/`ORTHO` chip
(click toggles that pane's projection keeping rotation, target, distance and
CPlane; the title follows the new label), and the chip's chevron, which opens
a small menu for the pane (projection ticked, Top/Front/Right/Perspective,
Zoom Extents, Zoom Selected -- greyed with no selection -- and a Grid toggle).
Menu standard-view rows are `SetView World` for that pane
(`set_pane_world_view`, shared with the typed command). The viewport title
("hamburger") menu's Set View submenu (`src/app/viewmenu.rs`) offers the same
standard world views (Top, Bottom, Left, Right, Front, Back, Perspective --
the `SetView World` prompt's order), ticking the pane's current view, so Top
can be turned into Perspective (and back) from the title menu too; a locked
pane refuses by name. Locked panes refuse these actions by name. Witnesses:
the unit tests in `src/app/pane_controls.rs`, `src/app/viewmenu.rs` and
`viewchrome`.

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
