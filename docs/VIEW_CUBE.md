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

## Follow-up (not in this change)

`native/narwhal_host` does not exist in this checkout (nor on `main`), so the
native host wiring is deliberately split out rather than guessed:

- a follow-up issue will paint the `narwhal_ui_view_cube_draw` bytes through
  `ui_paint_wgpu` in `native/narwhal_host`, route the click through
  `narwhal_ui_view_cube_hit`, and add the View-options toggle to that host;
- in the meantime this change is the self-contained Rust part requested by the
  direction note: no new Python panel and no `ui.py`/`shell_input.py` drawing.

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
