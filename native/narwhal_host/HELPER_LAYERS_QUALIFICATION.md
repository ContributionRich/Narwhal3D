# Native helper-layer checkpoint (#1254)

> **Note.** References below to a Python or Blender host, tooling or test are historical: that code has been removed, and the application is now the native Rust host only.

## Production boundary

`preview::TransientPreview` explicitly owns a disposable shaded draw layer, with
read-only GPU-upload access and replacement through `Scene::set_preview`. It is
not a document object/archive and cannot be mutated through a `DerefMut` reference.
Existing command/Gumball producers and renderer uploads use this actual layer.
The document authority remains the only persistence/history source; helpers do
not acquire object IDs or enter ordinary document picking. Gumball hit testing
remains the separate `gumball::pick` path. No geometry or file format changed.

## MEASURED source inventory at initial checkpoint

The old README section describes the **persistent** `narwhal_curves` collection.
`narwhal3d/bridge.py:1567-1577,1757,1950` puts curves, point objects and annotation
outlines there. These are NOT disposable helpers. Native counterparts are:

| Persistent kind | Native draw path | Save witness |
|---|---|---|
| Curve | `tess::wires_with_exact`, Renderer wire pass | actual Line archive |
| Point | `App` point marks, `HostUi::encode` point style | actual ON point archive |
| Annotation | `tess` annotation strokes/lines, `Marks.labels` | actual Text archive |

Separate viewport helper inventory is measured from `ui_core::draw_handlers::
DRAW_HANDLERS`, `HostUi::Marks`, `App` mark producers and `Scene::upload`:

| Helper | Native path | Executed witness |
|---|---|---|
| Grid/axes | Renderer analytic CPlane grid shader | existing offscreen grid test |
| Shaded drag preview | TransientPreview -> Renderer::set_preview | offscreen pixels change and restore |
| Rubber band | Marks.preview -> HostUi::encode -> ui_paint_wgpu | encoded draw list changes |
| Gumball | host_gumball handles -> gumball::strokes -> Marks | real projected handle hit, encoded lines |
| Snap marker/label | Marks.snap -> HostUi::encode | encoded draw list changes |
| Grips/point markers | Marks.points -> pointdisplay marker | encoded draw list changes |
| Control polygon | Marks.polygon -> dashed polyline | encoded draw list changes |
| Selected subobject | Marks.parts/part_tris/part_points | edge encoding witness only |
| Hover highlight | Marks.hover/hover_tris/hover_points | edge encoding witness only |
| Annotation labels | Marks.labels | text encoding witness |
| Viewport title | Marks.views | title encoding witness |

The nine-kind encoding test calls the real native draw encoder for each listed
pixel-space kind. It is not a screenshot/pixel-equivalence test, nor evidence that
every variant of faces/points/lines was rendered. Existing selected-object face
and wire highlighting lives in Renderer; it is not new geometry.

Other draw manifest callbacks are chrome (bands, tabs, completion, tooltip and
flyout), persistent rendered Pictures/curves, and two **remaining parity gaps**:

* `ui.py:4224 draw_ground_shadow`: legacy soft ground shadow. The Rust algorithm
  exists in `pure_core::ground_shadow`, but no native-host renderer binding was
  identified at this base. A pure-core function is not claimed as a draw path.
* `ui.py:18706 draw_picture_ghost`: textured image ghost/outline before commit.
  Native `app/picture.rs` places and persists images and Renderer draws committed
  Pictures; no equivalent live textured ghost draw path was identified.

These are concrete remaining implementation gaps, not a request for write approval
or an excuse to block the independent draw/save/pick work. A complete viewport/chrome
parity inventory is broader than what the retired collection patch itself controls.

## Initial checkpoint acceptance (superseded by follow-up below)

Four tests in `src/app/helper_acceptance.rs` pass:

1. Save an actual .3dm with shaded/rubber-band/snap/hover/Gumball helpers active.
   Reopen through openNURBS; object count, curve/point/annotation UUIDs and exact
   geometry archive bytes match; history count unchanged; preview remains active.
2. An actually hittable helper triangle is absent from Scene document picks; a real
   projected Gumball handle remains hittable through its dedicated widget picker.
3. Nine measured overlay kinds each change real native draw encoding; active preview
   replacement/removal works.
4. Shaded preview changes >100 offscreen pixels without creating a document object;
   clearing it restores the exact prior pixels (no window).

Temporary production changes each caused assertion RED101, then were restored:
no-op preview replacement; picking the preview instead of document faces; inserting
the preview mesh into the saved document; suppressing the real snap draw branch;
suppressing the preview GPU upload. Compilation/environment failures do not count.
Restored four tests, strict all-target Clippy, scoped rustfmt/diff checks pass.

The patch/applicator/README and build/provenance references remain until the full
replacement inventory is qualified. Thus patch removal acceptance 4 is still OPEN,
and acceptance 1 is only qualified for the measured subset above. No equivalence
claim, Python test retirement, full desktop gate, Blender/GUI or remote run is made.

## Follow-up: native gaps implemented and patch retired

The two parity gaps identified above are now implemented, not blockers:

* Live Picture placement uses the same `shaped` construction as commit for its
  world-space corners. Decoded pixels are shared with `Arc`, and pointer motion
  updates only six GPU vertices when the image is unchanged. A dedicated alpha
  pipeline draws it above the scene without writing depth; its outline uses the
  existing native mark encoder. The window's preview-dirty upload path handles it.
* The Rendered ground shadow binds `pure_core::ground_shadow` to the native GPU:
  per-visible-meshable-owner hulls, automatic world-Z ground, unchanged falloff,
  alpha blending, depth test without depth writes, and above-ground visibility.
  Camera `forward` is negated to match the legacy target-to-eye convention.
  Only authoritative scene display meshes cast shadows, never helper layers.

The new actual App/GPU tests verify the Picture texture above an occluding exact
box, moving cached-image vertices, native outline, object picking, save while
placement remains active, matching final rectangle, exactly one commit history
step, and cancellation without another step. The shadow test checks finite soft
shadow pixels beyond the footprint, white pixels beyond its extent, suppression
from below, and unchanged saved object/history counts. Existing Picture tests
(5) and pane-mode/render tests (16) also pass.

`app_drawn.patch`, its Python applicator and its README section are removed. Linux
and Windows builders, UI bundle inputs, source-tools publication/provenance lists
and packaging instructions no longer apply or require it. Windows no longer
requires the obsolete binary/RNA property. The legacy C++ SDK bridge uses optional
RNA discovery instead of the removed DNA enum; this minimal compatibility glue
cannot live in Rust because it directly accesses Blender RNA. Old patched hosts
still get the property set when present; stock/new hosts need no exclusion.
Legacy actual-host tests are retained (their existing unpatched-host skip is not
changed). No persistent curve/point/annotation geometry was deleted.

The inventory witness now pins every non-chrome callback in the actual Rust draw
manifest; introducing an unknown helper fails until its native path is qualified.
The retirement witness checks absent files/README/build references and absent
mandatory Windows property/DNA coupling.

Six more actual production mutations caused assertion RED101, restored afterwards:
missing Picture sync, suppressed texture draw, depth-tested instead of on-top
ghost, omitted cached vertex update, reversed ground visibility, zero shadow
opacity. Restoring the patch file, restoring an obsolete builder input, and
introducing an unhandled source helper each also caused assertion RED101.
Final eight helper tests pass. Strict all-target host Clippy and fmt pass.

Legacy build/provenance tests are updated only for removed input names/indices,
not loosened hashes or guards. Synthetic Linux provenance (18), Windows script
contracts and deferred-present contracts pass; the existing Rust provenance
serializer witness exercises the actual updated serializer. No Blender or native
release build was performed. Real Blender SDK compilation and Windows runtime
qualification remain integration checks, not claims of this native-host checkpoint.

Whole-repository tracked Python: **16,434,680 -> 16,430,029 bytes, net -4,651**.
This includes the applicator removal and all legacy-script/test edits, not just
production code. Retired originals are backed up only in local ignored storage.

The actual optional-RNA C++ compatibility branch was also extracted and compiled
against a no-patched-DNA boundary model: absent property, present property, failing
setter, and unrequested flag all pass. Inverting the property guard caused an
actual branch assertion RED101, then restored GREEN. This does not substitute for
compiling the whole legacy runtime against Blender SDK headers.
