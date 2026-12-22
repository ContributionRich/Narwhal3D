# View cube: Rust core and host boundary (#1097 / PR #1098)

The orientation cube is Rust-owned. This note records exactly where the host
boundary sits, so the native `winit + wgpu` host can pick the feature up without
re-deriving geometry, colours or labels in a second language.

## What is in `ui_core` (this change)

- `view_cube.rs` — projection of the six faces, 3x3 cell classification, the
  screen-consistent neighbour choice, the snapped view quaternion, the panel's
  box placement, and the complete draw list (face fills, outline, grid, hover
  cell and centred face labels with theme colours).
- `view_cube_ffi.rs` — view-cube ABI 1: `abi`, `layout`, `hit`, `draw`,
  `enabled`, `set_enabled`. `draw` returns the standard NWDL draw-list bytes
  (`docs/NATIVE_PAINTER.md`) in a two-pass call; an off/disabled cube still
  returns a valid, empty list.
- `routing.rs` — the pointer plan claims the cube as chrome before selection or
  a point pick, and never over the floating autocomplete list.

Everything the panel paints is in the draw list. There is no host-side polygon,
colour, label-placement or hit-test fallback.

## What a host does

1. Read `view_rotation`, the WINDOW region size and the corner-button rectangle.
2. Call `narwhal_ui_view_cube_draw` with those numbers, the hovered cell and the
   theme colours; paint the returned NWDL bytes with `ui_paint_wgpu` (or any
   thin GPU adapter). A native wgpu painter does not call back into Rust.
3. On a click, call `narwhal_ui_view_cube_hit`. For a face-centre cell (`axis !=
   0`) the host runs its own axis-view operator so the construction grid
   follows; edges and corners take the returned quaternion directly.
4. Expose `narwhal_ui_view_cube_set_enabled` in **View options**. The switch is
   **off by default** (`ViewCubeOptions::default().enabled == false`), and both
   drawing and the FFI switch reflect that.

## Native host wiring (#1099)

`native/narwhal_host/src/view_cube.rs` is the thin ABI adapter. It uses
`narwhal_ui_view_cube_draw`'s two-pass bytes and the existing painter decoder;
`Overlay::list` composes those paint operations before the rest of the chrome,
so menus, autocomplete and modal cards remain above the widget. It does not
reconstruct face geometry, theme colours or label positions.

**View > View options > View cube (toggle)** changes the per-App option (off
by default). The adapter scopes ABI 1's global enabled switch under a lock and
restores its prior state, so multiple headless Apps do not share the preference.
The option is session-local, not a new saved document or user-preference key.

Each visible pane uses its own camera quaternion and the core's box placement,
translated into frame coordinates. Clicking a face centre uses the native
`Camera::axis_view` operator (parallel view and aligned construction grid,
unchanged target/distance). Edge/corner clicks apply the core quaternion and
leave projection/CPlane unchanged. Input is consumed before selection or command
point placement, but after popup/chrome decisions.

**OURS feature policy, not claimed reference-application parity:** the View-options menu entry,
a title-height top-right reservation, and axis-centre grid alignment implement
#1099's stated contract. McNeel's local `commands/setview.htm` describes standard
views and configurable projection/CPlane reset; `commands/cplane.htm` describes
independent per-viewport construction planes. Neither is evidence of reference-application
implementing this project's cube or its exact interaction policy.

Qualification and known integration boundary:
[`VIEW_CUBE_QUALIFICATION.md`](../native/narwhal_host/VIEW_CUBE_QUALIFICATION.md).
The later, unmerged PR #1309 replaces the core API with an axis gizmo and leaves
host wiring to #1099. This cube checkpoint targets the pinned predecessor API;
it must not be represented as compatible with that replacement without porting
and requalification.

## Mutation evidence

`native/ui_core/tests/view_cube_cell_mutations.rs` is an opt-in Rust test that
copies the crate to a disposable temp directory, changes the classifier's `u`
divisor from `3.0` to `2.0` in that copy, requires
`view_cube_tests::cell_classification_splits_each_face_into_a_three_by_three_grid`
to fail with a real assertion, then restores the copy and requires green again.
The working tree is never touched. Run:

```text
cargo +1.95.0 test --manifest-path native/ui_core/Cargo.toml \
    --test view_cube_cell_mutations -- --ignored --nocapture
```

Observed:

```text
control-before: GREEN
cell-u-divisor-broken: RED (assertion failure, not compile failure)
  left: (1, 0)   right: (2, 0)          cell 2,0
  test result: FAILED. 0 passed; 1 failed
control-restored: GREEN
RED then GREEN observed; cell classification is covered
```
