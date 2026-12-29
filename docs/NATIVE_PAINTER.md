# Native draw lists, painter and text measurement (#214 / #217 / #213, blocker A4)

> **Historical note.** Written while the application ran inside a host with a scripting runtime that has since been removed. Kept as an engineering record; it does not describe the current application. See the [technical reference](technical-reference.md).

Status: design note plus the implemented opt-in painter (sections 3-6), Draw-list ABI 4.
Inventory measured at public commit `ae1327c4`; ABI 2, region layers and the moved sites
measured at `df01243c`; ABI 3, the right band, the 3D viewport group, inline painting
and the startup/recording errors measured at `de201dc0` plus this change. Tags: **MEASURED** (counted in source or run),
**DERIVED** (follows from measured facts), **OURS** (a decision made here).

## 1. What keeps painting in Python today

MEASURED in `narwhal3d/`, `launch/` and `blender_patches/` at `ae1327c4`.

**The window-overlay boundary.** `blender_patches/apply_window_overlay.rs` installs
`Window.draw_handler_add`; its native dispatcher checks `PyCallable_Check` (`:124`) and
calls `PyObject_CallObject` (`:278`) for every registration in every window composition.
`ui.py:25266` registers `_draw_window_chrome` (defined `ui.py:8336`), which paints three
components: `draw_sidebar_tooltip_overlay` (`:8342`), `draw_sidebar_flyout_overlay`
(`:8665`) and `draw_print_dialog` (`:20205`).

**All Python draw-handler registrations** (24 call sites; `ui.py:2136` is a docstring):

| Site | Callback | Space / pass | Paints | Primitives needed |
|---|---|---|---|---|
| `ui.py:25266` | `_draw_window_chrome` | Window / POST_PIXEL | sidebar tooltip, flyout, print dialog | rect, text, lines, clip, icons |
| `ui.py:25268`, `:25271`, `:25276` | tooltip / flyout | View3D, Info / POST_PIXEL | stock-runtime fallback of the row above | as above |
| `shell_popup.py:328` / `:331` | `_draw_window` / `_draw_current` | Window (fallback View3D/Info) | menus and popups | rect, text, icons, clip |
| `ai_settings_popup.py:635` | `_draw` | Window | AI settings dialog | rect, text, clip |
| `rebuild_popup.py:424` | `_draw` | Window | rebuild dialog | rect, text |
| `library_panel.py:827` | `_ghost` | View3D / POST_PIXEL | drag ghost | rect, text, image |
| `ui.py:14474`, `:14483`, `:14489` | `draw_command_bar`, `draw_left_band`, `draw_right_band` | Info / POST_PIXEL | command bar, docks, sidebar, Osnap panel | rect, round rect, text, icons, clip |
| `ui.py:16779` | `draw_snap_marker` | View3D / POST_PIXEL | snap marker | lines, tris |
| `ui.py:19216` | `draw_point_markers` | View3D / POST_PIXEL | point markers | tris |
| `ui.py:25243`, `:25249`, `:25258` | viewport label, tabs, completion | View3D / POST_PIXEL | pane chrome | rect, text, tris |
| `ui.py:19220`, `:20562`, `:20568`, `:20571`, `:20576`, `:20582`, `:25214` | picture ghost, construction grid, pictures, command preview, curves, ground shadow, gumball | View3D / **POST_VIEW** | 3D scene overlays | 3D lines/tris, depth, textures, view matrices |

**Modules importing `gpu` or `blf`** (count of `gpu.`/`blf.` references): `ui.py` 195,
`library_panel.py` 23, `grid_render.py` 19, `extrude_preview.py` 10,
`ai_settings_popup.py` 10, `rebuild_popup.py` 7, `shell_popup.py` 6,
`native_text_layout.py` 2 (the #213 metric callback), plus `launch/bootstrap.py` 1.

**Text metrics (#213).** `ui_core` owns wrap/caret/selection layout and calls a host
`NarwhalTextMeasure(text: *const u32, len, user_data, *mut f64) -> u32` for exact
substring widths. The only implementation was a Python `ctypes` callback over
`blf.dimensions`, so every measurement re-entered Python.

## 2. Target architecture (OURS)

```
 ui_core (Rust)                 runtime (C++, patched)                 GPU
 layout -> Draw-list ABI 1  ->  _narwhal_painter.publish (copy)  ->   WM_narwhal_painter_draw
 (encode + full validation)     memory-safety re-check, per layer       batches + BLF, no Python
 text_metrics  ----------------> WM_narwhal_text_measure (BLF, C ABI) <- direct C call, no Python
```

* **Rust authors and validates.** `native/ui_core/src/draw_list.rs` is the only encoder
  and the full validator. Python never builds bytes and never recomputes a layout.
* **C++ paints.** `blender_patches/native_painter/wm_narwhal_painter.cc` (installed by
  `blender_patches/apply_native_painter.rs`) paints a list with the same GPU batch and
  BLF calls the host-language painter makes, so output is pixel-identical (section 6).
* **Publication, not callbacks.** A list is handed over once when the chrome changes,
  outside the draw pass. The draw pass only reads the latest copy; it never enters Python.
* **One measurement service.** `WM_narwhal_text_measure` has exactly the
  `NarwhalTextMeasure` ABI, so `ui_core` can call BLF directly; Python only passes the
  function address once (`_narwhal_painter.measure_service(font, size)`).

## 3. Draw-list ABI 4 (`ui_core`, `narwhal_ui_draw_list_*`)

Little-endian, 4-byte aligned: a 32-byte header (`"NWDL"`, version 4, record count, arena
bytes, target width and height in native pixels, stage, reserved 0), 48-byte records
(`op`, `font`, `offset`, `count`, eight `f32`), then an arena of UTF-8 text and `f32`
vertex pairs. Ops: 1 CLIP_PUSH (integral x, y, w, h; intersects its parent), 2 CLIP_POP,
3 RECT, 4 TRIS, 5 LINES, 6 TEXT (BLF font id, size, integral baseline rounded
half-to-even exactly like the host `round()`). Colours are straight RGBA.

Bounds: 65,536 records, 8 MiB arena, 4,096-byte text runs, clip depth 16, font id <= 63,
size <= 1000, window extent <= 65,536. Builder errors latch: once any call is invalid,
`finish` fails and nothing partial can be published. `finish` also refuses unbalanced
clips. `narwhal_ui_draw_list_validate` exposes the full validator.

ABI 2 adds two ops (version 1 lists are refused; the producer and the runtime move
together):

* **7 IMAGE** -- a textured quad (`f[0..4]` x0, y0, x1, y1; `f[4..8]` u0, v0, u1, v1),
  drawn as the host's `TRI_FAN` (x0,y0) (x1,y0) (x1,y1) (x0,y1). `count` is an **image
  id** (1..65,535) handed out by the runtime for a live Image datablock
  (`_narwhal_painter.image(pointer)`); `font` holds the flags TONE (1), DARK (2) and
  UNAVAILABLE (4; DARK/UNAVAILABLE only with TONE). Without TONE the stock image shader
  draws it; with TONE the application's icon tone shader does, with those uniforms.
* **8 BLEND** -- `font` 0 = blending off, 1 = alpha. A list starts with alpha blending;
  text leaves blending off in the native painter exactly as in the host painter, so the
  producer records every blend change the immediate painter made (`_alpha_blend`,
  `gpu.state.blend_set`).

ABI 3 (version 3; ABI 2 lists are refused, producer and runtime move together):

* **9 TEXT_RAW** -- as TEXT, but the baseline is not rounded: the producer positioned
  BLF directly (`blf.position` + `blf.draw`) with a fractional pen, which BLF keeps.
* **10 TEXT_CLIP** -- `font` = BLF font id, `count` 1 enables / 0 disables BLF glyph
  clipping for that font, `f[0..4]` = xmin, ymin, xmax, ymax (BLF truncates them to
  integers, as `blf.clipping` does). The recorder emits it lazily, only before a text
  run whose font's clipping state differs from what the list last set; the painter
  disables clipping again on every font a list enabled once the list ends.
* IMAGE flag **SCENE_LINEAR (8)**, only alone: the quad is drawn through the host's
  `IMAGE_SCENE_LINEAR_TO_REC709_SRGB` shader (the library panel's thumbnails).

ABI 4 (version 4; earlier lists are refused):

* **11 PROJECTED** -- world-space triangles (`font` 0) or line segments (`font` 1) drawn
  by the painter through the application's control-point shader: the same GLSL and
  create info `ui._cp_gpu_shader` builds, compiled through the same entry point, so the
  GPU projects them exactly as before. The arena holds `persmat` (16 `f32`,
  column-major, as the uniform receives it) and then 6 `f32` per vertex (x, y, z, pixel
  offset x, y, dash phase); `f[0..4]` = RGBA, `f[4]`/`f[5]` = dash/gap (0 = solid). The
  shader's `viewport` is the list size. Indexed host batches are recorded expanded by
  their index buffer, which rasterises identically.
* **12 LINE_WIDTH** -- `f[0]` = width in pixels (0 < w <= 64) for later lines, as
  `gpu.state.line_width_set`; the painter restores the host's width after each list.

Still not in the draw list (section 7): 3D/POST_VIEW geometry with depth and view
matrices, line width/smoothing, rounded rectangles as a primitive (callers send TRIS).

## 4. The runtime painter (`NARWHAL_NATIVE_PAINTER_V1`)

* **Region layers (ABI 2).** `publish_region(window, region, slot, list)` binds a list
  authored in one region's local pixel space (its size must equal the region's) to that
  region; up to 8 slots per region separate independent producers, 64 region lists in
  all. `wm_draw_window_onscreen` paints them **right after it blits that region**, with
  exactly the viewport and projection the region's own pass used
  (`wmOrtho2_region_pixelspace`, offset to the region's place) and a scissor to the
  region, so screen edges, overlays and window layers stay above them as they did
  above the region's own pixels. A region that is hidden or no longer composited is
  simply not painted; one whose size or region type changed is skipped (`stale`).
* **Inline region painting (ABI 3).** `paint_inline(window, region, list)` validates a
  region-local list and paints it at once, from inside that region's own draw pass (the
  bound viewport must be the region's offscreen pass, exactly (0, 0, winx, winy)), with
  the region's projection and a scissor to it. The 3D viewport's 2D callbacks use it:
  each one is painted in its own place among the region's POST_PIXEL callbacks, so it
  stays layered exactly as before relative to callbacks still painted by the host
  (POST_VIEW passes). Counted as `inline_painted`; a refused list raises. A callback
  that must hand one piece to the host (the extrusion guide's own displacing shader
  inside `draw_point_markers`, during a Gumball extrude drag) does so with
  `_paint_host_segment`: the list so far is painted natively, the host draws that
  piece, and recording resumes in a new list that starts from the same blend, line
  width, scissor and text-clip state, so the order is unchanged.
* **Images (ABI 2).** An image id records the datablock address and session uid; every
  paint re-finds the datablock by session uid and requires the same address, then takes
  its texture with the very call `gpu.texture.from_image` makes
  (`BKE_image_get_gpu_texture` with a default image user). A missing image skips the
  quad and counts `missing_images`. The tone shader is compiled from the same create
  info (names, slots, types, GLSL) through the same entry point the host language uses
  (`GPU_shader_create_from_info_python`), so it is the same program.
* **Where it paints window layers.** `wm_draw_window_onscreen`: stage 0 right after
  `wmWindowViewport_ex(win, 0.0f)` and before `wm_draw_callbacks`; stage 1 right after
  the host overlay callbacks and `wmWindowViewport`, before native floating menus. Both
  anchors are stock text left intact by the overlay, host-core and preclose patches, so
  the patch composes with them in any order (its tests apply it to both a stock and an
  overlay-patched text).
* **GPU state.** Same contract as the overlay pass: matrices pushed, pixel-space ortho
  for the window's native pixel size, no scissor, alpha blend, no depth/cull/stencil,
  colour-only writes; everything (including the bound shader, viewport and scissor)
  restored on exit. The framebuffer is never rebound. BLF's own blend change after a
  text run is deliberately not undone between ops, because the host painter has the
  same side effect.
* **Fail closed.** Publication re-checks header, lengths, op codes, arena references,
  text lengths, font ids and clip balance; a rejected list clears its layer and raises
  `ValueError` with the status. A list authored for another native window size is
  skipped (counted as `stale`), never stretched. Lists are bound to a window by address
  and `winid`, compared only, and dropped when `wm_window_free` frees that window.
* **Threads.** Publication, painting and measurement require the main thread; the
  painter refuses reentry. Measurement rejects surrogates, NUL and code points above
  U+10FFFF and measures with `BLF_width_and_height`, the call `blf.dimensions` makes.
* **Diagnostics.** `_narwhal_painter.stats()` reports published, rejected, cleared,
  painted, stale and painted-record counts.

## 5. Activation (the Linux default)

On Linux the native painter is the **only** painter (`native_painter.NATIVE`); the
`NARWHAL3D_NATIVE_PAINTER` opt-in flag is retired (ledger `native-painter-flag`; revert =
`git revert` of the flip commit). If the runtime lacks the painter or the UI core lacks
Draw-list ABI 4, startup is **refused once, by name** (`native_painter.require()` from
`launch/bootstrap.py`, beside the native startup hook check); there is no per-call
fallback. Windows runtimes are not built with the painter yet, so there the
host painter still draws (section 8). On Linux:

* `_draw_window_chrome` paints nothing: the sidebar tooltip (layer 0, stage 0), the
  sidebar flyout with its icons (layer 2, stage 0) and the print dialog (layer 1,
  stage 1) are native, in the same stacking order;
* the command bar (with its category icon row) and the left dock band (tool grid with
  enabled and unavailable icons, Osnap panel) are **region layers**: their POST_PIXEL
  handlers run as recordings (`_record_region`) -- their layout still runs, but every
  paint call becomes a draw-list record and no GPU call is made -- and the runtime
  paints the list after composing the region. The right dock band (every tab: layers,
  properties, display, bug report, library with its thumbnails, AI assistant) is a
  region layer the same way;
* the 3D viewport's pane labels (with the maximize icon), tab strip, completion list and
  snap marker, and the point markers (point objects, control points and the dashed
  control polygon as PROJECTED records, sub-object and hover highlights, edge handles,
  sweep guides, the selection window with its 2 px stroke) are recorded the same way and
  **painted inline** (section 4), each in its own callback's place;
* a recording that fails is an **error**: the producer and error are kept in
  `ui._REGION_RECORDING_ERRORS`, the region's list is cleared, the draw callback raises,
  and nothing is painted for it -- the host painter is never used as a fallback;
* `_publish_window_chrome` records the window components into Rust draw lists and
  publishes them from `_tag_redraw_viewports` and `_tag_redraw_bands`, the two repaint
  requests every state change of these components already makes. Unchanged lists are
  not re-sent; an empty recording clears the layer.

DERIVED limitation: after a window resize, a list authored for the old size is skipped
until the next repaint request republishes it; the old size is never painted stretched.

## 6. Qualification

* `cargo test` in `native/ui_core`: encoder/validator round trip, latching, clip
  balance, every malformed-buffer class, FFI parity with the Rust builder, and for ABI 2
  the IMAGE/BLEND encoding, bad image ids and flag combinations, and their corruptions.
* `rustc --test blender_patches/apply_native_painter.rs`: anchors around stock and
  overlay-patched text (window stages and the region blit), idempotence, refusal without
  partial writes, `--check`, and that the painter sources contain no Python API.
* `spike/test_native_painter_gui.py --launch` (in `./run_tests.sh`, one GUI process
  under the GUI lock, isolated HOME/XDG, settings, data and logs, a 1600x1000 window).
  There is no host pass on Linux any more: every component is compared with **exact
  pixels recorded from the host painter** (`spike/fixtures/native_painter_expected.json`,
  sha256 of each component's crop of a 1600x1000 window, recorded with
  `NARWHAL_PAINTER_RECORD_HOST=1`, which runs the same states through the host
  painter). `--launch` runs Blender on X11 (Xwayland, `WAYLAND_DISPLAY` emptied), which
  gives the requested pixel size on every output; native Wayland sizes the window in
  the output's logical units (MEASURED 1600x999 on a 1.75-scaled output) and the gate25
  run came up at 2560x1348. The test waits up to 10 s for the requested size, then a
  window of any other size fails by name, and so does an expected value that was not
  compared. Components, both themes: sidebar tooltip, sidebar flyout
  (icons, hover plate, hover card, unavailable tools shown), print dialog (page preview
  partly clipped by its scissor), command bar (category icons, a prompt with option
  buttons and typed input), left band (tool grid, Osnap panel), every right-band tab,
  and the 3D viewport group in all four panes (labels, tab strip, completion list, snap
  marker, point markers with the dashed control polygon and a 2 px selection stroke).
  Natively painted components must issue **no host GPU draw** (every
  `batch_for_shader` and `blf.draw` is counted per region and per inline callback), and
  the native counters must show painting (PROJECTED and LINE_WIDTH records for the point
  markers). It also checks: repaint requests publish and dismissal clears (tooltip,
  print dialog, flyout); malformed lists, wrong-size region lists, unknown regions,
  out-of-range slots and non-image pointers are refused; a region list cannot paint
  outside its region, even through an oversized clip; every recorded image is live;
  native BLF measurement equals `blf.dimensions`; a recording failure injected into
  every producer is an error per producer with **no host draw and no inline paint**; a
  list after `flush` restates blend, line width, scissor and text clip; a runtime whose
  painter or UI core cannot load is refused by name; native frame time with the print
  dialog open.

MEASURED (Linux candidate runtime, 2560x1470, ABI 2): 0 differing pixels for all ten
component/theme pairs. MEASURED (ABI 3, 1920x1006 window, interface scale 0.95): 0
differing pixels for all 22 component/theme pairs. MEASURED (ABI 4, 1600x1000, before
the flip, host and native in one run): 0 differing pixels for all 24 component/theme
pairs, including the point markers; these host captures are the 1600x1000 expected
values.

## 7. What remains, and why

Moved: sidebar tooltip, sidebar flyout, print dialog (window layers); the command bar,
the left dock band and the right dock band with every tab (region layers); the 3D
viewport's labels, tab strip, completion list, snap marker and point markers (inline). Every other site
in section 1 keeps its Python painter:

| Remaining site | Blocker |
|---|---|
| extrusion guide inside `draw_point_markers` (Gumball extrude drag only) | its shader displaces anti-aliased lines along the extrusion axis on the GPU (`extrude_preview`); it is a scene overlay like the POST_VIEW passes, painted by the host in its exact place through `_paint_host_segment` |
| library drag ghost (View3D POST_PIXEL while dragging an asset) | not moved; inline painting keeps the order, so nothing changes for it |
| shell popups, AI settings, rebuild dialog | input-modal popups drawn through the window overlay with their own icons; need publication on every popup model change (B: their layout moves to `ui_core` first) |
| POST_VIEW passes (grid, pictures, command preview, curves, ground shadow, gumball, picture ghost) | 3D geometry with view/projection matrices, depth testing, line width and textures: a separate scene-overlay service, not a 2D draw list |
| overlapping regions (`region.overlap`) | region layers are painted only for non-overlapping regions; an overlapping region is blended later and would need its own hook |
| `native_text_layout.py` BLF callback | the native measurement service exists; switching `ui_core` callers to the function address needs their production activation (B) |
| layout in `ui.py` | Rust layout for these components (B); Python still runs the layout and records the paint calls |
| `apply_window_overlay.rs` callback boundary | removable only after the last Python Window overlay registration moves |

Windows runtimes are not built with this patch yet: the painter is qualified
on the Linux runtime only.

## 8. The default flip (Linux done; Windows not)

What has to be true first:

1. **Every shipped runtime carries the painter** (Linux candidate: done; Windows: not
   built). `linux-release verify` (`native/source_tools/src/linux_release.rs`) already requires the
   `NARWHAL_NATIVE_PAINTER_V1` marker.
2. **The full gate is green with the native painter** (now the Linux default) (`./run_tests.sh`,
   `./uishot.sh`, the owned-GUI host suites), not only the suites in the receipt --
   in particular every GUI suite that reads band or chrome pixels.
3. Done (ABI 3): **an unavailable painter is refused once at startup by name**
   (`native_painter.require`), so a stale runtime cannot run with half the chrome missing.
4. Done (ABI 3): **a failed region recording is an error** (`_record_region_list`
   raises, the list is cleared, nothing is painted), never a host-painted frame.

Done (A4 painter-4, Linux): the opt-in flag (`FLAG`, `requested`, 90 bytes) is
retired. The sites below stay because they are still reached: the host painter is the
only painter on the Windows runtimes (the stock-runtime fallbacks, for a
runtime without the window-overlay patch, are a separate decision). They are deleted
once those runtimes carry the painter:

What is then deleted (bytes of the current `ui.py`, MEASURED with `ast` source
segments):

| Site | Bytes |
|---|---|
| `_draw_window_chrome` (window overlay paints nothing natively) and its registration | 194 + 1 line |
| stock-runtime tooltip/flyout region fallbacks (`without_window_chrome` rows of `native/ui_core/src/draw_handlers.rs`; was `_attach_view_labels`) | 734 |
| `window_level` region-mode guards in the tooltip and flyout painters | 300 |
| `native_painter.requested`/`enabled`, `ui._native_chrome` and the `_native_region_target` mode test (`require` stays, unconditional) | 702 |
| **At the flip** | **1,930** |

What is deleted once the remaining sites (section 7) have moved, because only they
still reach the host GPU branches:

| Site | Bytes |
|---|---|
| host GPU branches of `_draw_rect`, `_draw_text`, `_draw_tri`, `_draw_rects`, `_draw_glyph`, `_draw_round_rect`, `_draw_icon` | 2,089 |
| `_image_shader`, `_disabled_icon_shader` (GLSL), `_uniform_color_shader`, `_alpha_blend`, `_paint_gpu`, `_paint_shader` | 3,670 |
| `blender_patches/apply_window_overlay.rs` (after the last Window overlay moves; ported from Python in #340) | 0 (Rust) |
| its host GUI test (`test_window_overlay_gui.py`) once replaced by painter qualification (`test_window_overlay_patch.py` retired into `apply_window_overlay.rs` in #340) | 16,306 |
