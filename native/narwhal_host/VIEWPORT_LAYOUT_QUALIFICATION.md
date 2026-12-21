# Viewport layout acceptance (#1133)

Scoped qualification of the existing native implementation at
`d3e2badddf34a6e7c362b2755f44489e831783c9`. No second layout engine or
production behavior change is introduced.

## Executable witnesses

`tests/viewport_layout.rs` uses public `App` methods, the real document writer
and reader, and windowless GPU capture:

- Both split orientations copy the actual camera/projection/CPlane, allocate the
  expected rectangles, and leave independently mutable camera values. Closing
  returns the space without overlaps and preserves every surviving camera.
- Actual press/move/release divider input changes rectangle coordinates by the
  expected physical-pixel fraction. Maximize/restore returns the complete layout.
  Both `.3dm` and `.narwhal` are saved and opened in a fresh App, including the
  maximized state, split/divider arrangement, distinct camera targets/distances,
  and translated Front/Right CPlanes. Direct camera comparisons do **not** use
  the serializer as their expected-value oracle.
- Offscreen capture follows each pane's pixel dimensions after both splits and
  actual divider drags. Changing one camera changes its own pixels but not Top's.
  Closing the split panes restores Top's original pixels and dimensions.
- An actual Line command supplies exact document NURBS, never a mesh fixture.
  Document geometry is equal before/after layout operations and after real
  save/reopen. This is curve/layout qualification, not a new solid-kernel audit.

## Production fault sensitivity

Every fault below was an actual temporary production-source edit, observed as an
assertion failure, then restored with all three acceptance tests passing:

| Fault | Witness |
|---|---|
| Swap horizontal/vertical split axes | literal expected split coordinate |
| Reset copied camera target | direct camera equality after split |
| Remove pane zero instead of the active pane | surviving camera/rectangle equality |
| Ignore divider destination | expected pointer-drag displacement |
| Save `{}` instead of layout | fresh-App layout/pane restoration |
| Replace rectangles with four-view defaults during maximize | exact restoration |
| Capture the active camera instead of the requested pane | independent pane pixels/dimensions |
| Serialize World Top instead of actual CPlane | direct reopened camera/CPlane comparison |

The initial JSON-only roundtrip witness survived the CPlane fault because the
same broken serializer supplied both sides. That survived mutation was rejected;
the final independent in-memory comparison kills it. No compiler failure or
shared-lock admission timeout is counted as RED. All production files are
restored byte-for-byte to the base.

## Validation and boundaries

Three new integration tests pass. Existing scoped regressions pass: viewport
save/reopen (1), title/menu/double-click (4), layout split/close/divider clamp (2),
and offscreen pane rendering (1). Crate formatting check passes. Strict Clippy
for the new test target reaches two existing production diagnostics in unchanged
`app/curve_cmds.rs` (redundant_closure at 399, unnecessary_map_or at 693).
Test-target Clippy passes with only those two command-line baseline allowances
and `-D warnings` otherwise; no source suppression or unrelated fix.

All build/test/lint commands use bounded execution, the shared build lock,
`nw-cap.slice`, nice 19, jobs 4, dev/test debug 0 and incremental 0. Tests link
the existing pinned openNURBS PIC SDK. The refreshed exact-env script was read;
this curve/layout scope needs no OCCT runtime or borrowed geometry-core binary.
No GUI window, Blender, designserver or publication was used. No full desktop,
cross-platform, cross-GPU, release, or complete `run_tests.sh` result is claimed.
Physical-pixel divider grab scaling and dragging titles to rearrange panes remain
outside this issue's five acceptance requirements and are not newly implemented.
