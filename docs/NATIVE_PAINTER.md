# Native draw lists, painter and text measurement (#214 / #217 / #213, blocker A4)

Status: design note plus the implemented opt-in painter (sections 3-6).
Measured at public commit `ae1327c4`. Tags: **MEASURED** (counted in source or run),
**DERIVED** (follows from measured facts), **OURS** (a decision made here).

## 1. What keeps painting in Python today

MEASURED in `narwhal3d/`, `launch/` and `blender_patches/` at `ae1327c4`.

**The window-overlay boundary.** `blender_patches/apply_window_overlay.py` installs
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

## 3. Draw-list ABI 1 (`ui_core`, `narwhal_ui_draw_list_*`)

Little-endian, 4-byte aligned: a 32-byte header (`"NWDL"`, version 1, record count, arena
bytes, target width and height in native pixels, stage, reserved 0), 48-byte records
(`op`, `font`, `offset`, `count`, eight `f32`), then an arena of UTF-8 text and `f32`
vertex pairs. Ops: 1 CLIP_PUSH (integral x, y, w, h; intersects its parent), 2 CLIP_POP,
3 RECT, 4 TRIS, 5 LINES, 6 TEXT (BLF font id, size, integral baseline rounded
half-to-even exactly like the host `round()`). Colours are straight RGBA.

Bounds: 65,536 records, 8 MiB arena, 4,096-byte text runs, clip depth 16, font id <= 63,
size <= 1000, window extent <= 65,536. Builder errors latch: once any call is invalid,
`finish` fails and nothing partial can be published. `finish` also refuses unbalanced
clips. `narwhal_ui_draw_list_validate` exposes the full validator.

Not in ABI 1 (explicit blockers, section 7): images/icon textures with resource
lifetimes, rounded rectangles as a primitive (callers may send TRIS), 3D/POST_VIEW
geometry with depth and view matrices, line width/smoothing, per-op blend changes.

## 4. The runtime painter (`NARWHAL_NATIVE_PAINTER_V1`)

* **Where it paints.** `wm_draw_window_onscreen`: stage 0 right after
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

## 5. Activation (opt-in)

`NARWHAL3D_NATIVE_PAINTER=1`. If requested but the runtime lacks the painter or the UI
core lacks Draw-list ABI 1, the application says so once by name and the host painter
keeps drawing (never a silent switch). When enabled:

* `_draw_window_chrome` no longer paints the sidebar tooltip or the print dialog;
* `_publish_window_chrome` records those two components into Rust draw lists (tooltip
  stage 0, print dialog stage 1, preserving the tooltip / flyout / dialog stacking) and
  publishes them from `_tag_redraw_viewports` and `_tag_redraw_bands`, the two repaint
  requests every state change of these components already makes. Unchanged lists are
  not re-sent; an empty recording clears the layer.

DERIVED limitation: after a window resize, a list authored for the old size is skipped
until the next repaint request republishes it; the old size is never painted stretched.

## 6. Qualification

* `cargo test` in `native/ui_core`: encoder/validator round trip, latching, clip
  balance, every malformed-buffer class, FFI parity with the Rust builder.
* `rustc --test blender_patches/apply_native_painter.rs`: anchors around stock and
  overlay-patched text, idempotence, refusal without partial writes, `--check`, and that
  the painter sources contain no Python API.
* `spike/test_native_painter_gui.py` on a runtime built with the patch (one GUI process):
  for the tooltip and for the print dialog (with a page preview that is partly clipped
  by its scissor), in both themes, the whole window captured with the host painter and
  with the native painter must be identical pixel for pixel; the host painter must not
  run in the draw pass in native mode; the repaint requests must publish and dismissal
  must clear; malformed lists are refused by the runtime; a wrong-size list is skipped;
  native BLF measurement equals `blf.dimensions`. It also records frame time with the
  print dialog open for both painters.

## 7. What remains, and why

Every site in section 1 except the tooltip and print dialog keeps its Python painter:

| Remaining site | Blocker |
|---|---|
| sidebar flyout (`_draw_window_chrome`) | icon textures and the disabled-icon shader: needs an image resource service (typed ids, generations, lifetime) in a Draw-list ABI 2 |
| shell popups, AI settings, rebuild dialog | popups are also input-modal; besides icons they need publication on every popup model change (B: their layout moves to `ui_core` first) |
| command bar, docks, sidebar, Osnap panel, viewport label/tabs/completion | per-area POST_PIXEL passes: needs region-scoped layers (area/region identity, region-local coordinates) and icons |
| snap and point markers | per-region layers; marker shapes can use TRIS |
| POST_VIEW passes (grid, pictures, command preview, curves, ground shadow, gumball, picture ghost) | 3D geometry with view/projection matrices, depth testing, line width and textures: a separate scene-overlay service, not a 2D draw list |
| `native_text_layout.py` BLF callback | the native measurement service exists; switching `ui_core` callers to the function address needs their production activation (B) |
| layout in `ui.py` | Rust layout for these components (B); Python still records their paint calls |
| `apply_window_overlay.py` callback boundary | removable only after the last Python Window overlay registration moves |

Windows and macOS runtimes are not built with this patch yet: the painter is qualified
on the Linux runtime only.
