# Native view cube — #1099 scoped qualification

## Contract and scope

This checkpoint targets the view-cube ABI 1 at `d3e2badd`. It introduces no
Python, document geometry, recipe, archive-format or Undo implementation.

- `view_cube.rs` passes each visible pane's actual camera quaternion through
  `narwhal_ui_view_cube_draw` and `narwhal_ui_view_cube_hit`.
- The two-pass NWDL bytes are validated by `ui_paint_wgpu::decode_v4` and painted
  by the existing `Overlay::paint` path. Geometry, colours and label positions
  remain in `ui_core`; the host translates the pane-local box into frame space.
- View > View options > View cube (toggle) is off by default and session-local.
  ABI 1's global option is scoped/restored under a host adapter mutex, preserving
  independent App snapshots. Disabled draw lists are valid and empty; hits miss.
- Face centres call `Camera::axis_view`: parallel projection and a grid aligned
  with the core's returned orientation, without changing target or distance.
  Edge/corner clicks apply the combined quaternion only (same CPlane/projection).
- Popup, completion and modal/chrome input retains priority; the cube takes
  viewport input before object selection, gumball or command point placement.

**OURS, not a reference-application parity claim:** menu extension, upper-right title-height
reservation and axis-centre CPlane/projection policy implement #1099's requested
feature. The local McNeel `commands/setview.htm` documents standard views and
configurable projection/CPlane reset; `commands/cplane.htm` documents independent
viewport CPlanes. These sources do not establish an identical reference-application cube.

## Behavioral evidence

`tests/view_cube_acceptance.rs` exercises public App methods, not a parallel
interaction engine. Seven tests:

1. Real rendered menu targets toggle on/off, with empty disabled lists and
   misses; independent Apps do not inherit another App's enabled option.
2. Hover updates the exact 3x3 cell, camera orbit changes core bytes, and the
   decoded cube operations reach the final painter list unchanged.
3. Six literal axis orientations through actual press/release: grid basis,
   parallel projection, correct pane name, same target/distance and other panes.
4. Literal edge/corner directions through click: combined camera quaternion,
   unchanged CPlane/projection/target/distance.
5. Every pane's input coordinate/active view, resized placement and cube click
   while Line awaits a point; no accidental document objects until real input.
6. A popup above the cube keeps input priority and leaves the camera unchanged.
7. Display-free Vulkan software rendering through the real native painter:
   every pane changes more than 100 pixels, changes stay in its cube box, and
   disabling restores the viewport pixels byte-for-byte.

## Production mutations

Each fault produced an assertion failure (exit 101), was restored, and the
complete seven-test suite passed after each restoration:

| Fault | Detection |
|---|---|
| Suppress toggle | actual menu leaves option off |
| Default enabled | default-off assertion |
| Force ABI option on | disabled list/hit assertions |
| Drop cube paint operations | operation-count and offscreen-pixel assertions |
| Drop all ABI hits | menu enabled-hit / camera-input assertions |
| Skip native axis operator | parallel/grid assertions |
| Run axis operator for edge/corner | preserved projection/CPlane assertions |
| Replace camera orientation with identity | changed camera snapshot assertion |
| Omit input Y conversion | actual click/camera assertions |
| Corrupt hovered face | exact hover-cell assertion |
| Omit pane X origin | placement/input/offscreen containment assertions |
| Misroute actual menu command | menu enabled-state assertion |

The first paint mutation already failed at runtime but exposed a slice-bounds
panic before the intended equality check. An explicit operation-count assertion
was added (no assertion removed); the mutation was rerun to an assertion RED and
restored GREEN. Compiler failures and shared-lock timeouts are not mutation kills.

## Validation

All Cargo, rustfmt, Clippy and mutation commands ran with bounded timeouts under
`nw-cap.slice`, nice 19, jobs 4, a shared build flock, debug info off and
incremental compilation off. Display/Wayland variables were unset and the Vulkan
software ICD selected. No GUI window, Blender build or remote gate was used.
Exact geometry core, converter supervisor and native host worker were built from
this checkout against the existing pinned OCCT/openNURBS inputs.

- Full exact-feature native host: **389 library passed, one existing ignored;
  24 integration passed**, including all seven new acceptance tests; binary and
  doc targets have zero tests. Final restored run passed.
- Full host_chrome: **14 integration passed**, zero unit/doc tests.
- ui_core view-cube unit scope: **16 passed**.
- Host/chrome formatting, ui_core root-module scoped rustfmt, diff checks pass.
- Strict host all-target Clippy reports four unchanged baseline diagnostics:
  `curve_cmds.rs:399` redundant_closure, `:693` unnecessary_map_or, and two
  doc_lazy_continuation diagnostics in unchanged ui.rs documentation. A temporary
  pristine-base control reproduced the same messages (ui.rs baseline1428/1429;
  new lines shift their positions). Restored current all-target exact Clippy
  passes with ONLY those three lint categories allowed on the command line and
  `-D warnings` otherwise. No source suppression or unrelated lint fix.
- host_chrome strict all-target Clippy passes without allowances.
- Source-tools project/publication check and ui_gate_literals source-closure
  integration tests pass. The naming check initially rejected reference-product
  names in new commentary; wording was corrected, no check weakened.

No claim of full `run_tests.sh`, desktop/window-system input delivery,
cross-platform, physical-GPU, release or installed-runtime qualification.
The seven tests qualify App input/state and offscreen drawing, not actual OS
mouse dispatch. Whole-repository tracked Python is **16,612,234 bytes**, net zero.

## Integration boundary

A final read-only PR check found later **PR #1309 / issue #1307**, replacing the
core cube API with an axis orientation gizmo. Its stated scope excludes native
host wiring and keeps that in #1099, but it removes the predecessor symbols used
here. This checkpoint is qualified only against the explicitly pinned base; do
not combine it blindly with that API replacement. Port and requalify the adapter,
menu and camera policy if the replacement is selected. No contributor branch was
modified or imported, and no remote issue/PR/push was written.
