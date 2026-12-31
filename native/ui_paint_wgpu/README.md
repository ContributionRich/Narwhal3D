# ui_paint_wgpu — wgpu painter for ui_core draw lists

> **Note.** References below to a Python or Blender host, tooling or test are historical: that code has been removed, and the application is now the native Rust host only.

GPL-3.0-or-later. Step 2 of the native host UI plan: the same draw lists ui_core encodes
for the current runtime painter (Draw-list ABI 4, `ui_core/src/draw_list.rs`) are
painted by wgpu, so both painters can be diffed on identical input. Tags: MEASURED /
DERIVED / OURS.

## API (for a windowed host)

```rust
let fonts = narwhal_ui_paint_wgpu::FontSet::bundled()?;           // packaged Inter only
let mut painter = Painter::new(&device, &queue, surface_format, fonts);
let list = narwhal_ui_paint_wgpu::decode_v4(&bytes)?;             // or build a PaintList (v5)
painter.paint(&device, &queue, &mut encoder, &frame_view, &list, None)?;  // None = load, paint over
```

* `Painter::paint` records one render pass into the caller's encoder (after the 3D pass);
  the target must be `list.width` x `list.height` physical pixels in the painter's format.
* `Painter::register_image(id, w, h, rgba_top_row_first)` registers images and icon atlases.
* `Painter::shape_run(font, size_px, text) -> run id` shapes once (v5 `TextRun`);
  `run_width(run)` measures; `clear_runs()` on a DPI change.
* `OffscreenGpu::new()` + `render(&mut painter, &list, clear)` -> `RgbaImage`: headless
  render-to-texture and read-back (tests, screenshots, automation). No window, no surface.

`native/narwhal_host` (separate prototype) can depend on this crate by path and call
`Painter::paint` after its viewport pass; it was not edited here.

## Ops

| op | source | notes |
|---|---|---|
| CLIP_PUSH / CLIP_POP | ABI 4 | scissor, intersected with the parent |
| RECT, TRIS | ABI 4 | |
| LINES | ABI 4 | width 1: line list; a line on a pixel boundary lights the row below it, as the host does (MEASURED); wider: quads |
| TEXT, TEXT_RAW | ABI 4 | cosmic-text shaping, swash raster via glyphon's atlas; `font` must be registered (0 = Inter) |
| TEXT_CLIP | ABI 4 | pixel clip to the rectangle (the host drops whole glyphs that cross it: DERIVED, not compared yet) |
| IMAGE | ABI 4 | flags 0 only; TONE / DARK / UNAVAILABLE / SCENE_LINEAR are refused as `Unsupported` (not implemented) |
| BLEND, LINE_WIDTH | ABI 4 | text always blends, like the host |
| PROJECTED | ABI 4 | projected on the CPU with the list's matrix; dashes per fragment. Vertices behind the eye are refused (no clip-space clipping yet). Not compared against the host yet |
| RoundedRect | v5 (OURS) | radius, fill, inner border; SDF with a 1 px anti-aliased edge |
| TextRun | v5 (OURS) | pre-shaped run id, drawn at a baseline |
| Icon | v5 (OURS) | registered atlas + uv + tint |
| scale | v5 (OURS) | `PaintList.scale` maps list units to physical pixels |

The v5 ops exist only in this crate's IR (`ops::PaintOp`); ui_core's encoder and the
runtime painter still speak ABI 4.

## Golden references (MEASURED 2026-12-17)

`tests/golden/*.png` are the runtime painter's own pixels for the lists in
`src/golden.rs`, captured in a private Xvfb inside the build container:

```
cargo run --example golden_lists -- <dir>          # encode the lists (ui_core encoder)
blender --factory-startup --window-geometry 0 0 1600 1000 \
  --python spike/capture_wgpu_golden_reference.py -- <dir> <out>
```

The script publishes each list (window layer 3, stage 0), reads the framebuffer back
from a window overlay callback and writes the list's bottom-left crop. Two captures were
byte-identical. `bpy.ops.screen.screenshot` returns an all-black image on that Xvfb, so it
is not used.

`tests/golden.rs` tolerances:

| list | rule | measured |
|---|---|---|
| shapes (rects, alpha / no blend, tris, 1 px and 3 px lines, nested clips) | every pixel within 1 level per channel, except <= 48 pixels | 35 pixels over, all on the edges of the 3 px diagonal line (host polyline shader) |
| statusbar (ui_core statusbar model, dark palette, 11 px) | non-text rows as geometry; text band: ink box left/top/bottom within 1 px, ink width within 2.5 %, ink weight 0.80-1.20, full-ink colour within 6 levels | width 0.00 %, weight 0.918 |
| text_light / text_dark (11/12/13 px) | as statusbar, per size band | width 1.20 % / 0.00 % / 0.53 %, weight 0.86-0.88, ink 1 px higher at 11 and 13 px |

Mutations seen RED: text baseline +2 px, blending forced on, no line row rule, clips
ignored, text colour changed (golden); no rounded corners, uv not flipped, scale ignored,
dashes ignored, IMAGE flags accepted (tests/ops.rs).

## Text-quality spike (MEASURED, `cargo run --example text_spike -- <out>`)

Inter (the font the runtime uses), same sizes, against the runtime's BLF output.
Advances: pen position after each of the 60 characters vs BLF `dimensions` of every
prefix (`tests/golden/blf_prefix_widths.json`); BLF advances are whole pixels.

| size | variant | mean pen error | max | total width |
|---|---|---|---|---|
| 11 | cosmic-text + swash | 3.25 px | 5.35 | -5.33 |
| 11 | cosmic-text + swash, metrics hinting | 2.59 | 4.00 | -4.00 |
| 11 | ab_glyph (egui/epaint) | 3.44 | 5.61 | -5.56 |
| 12 | cosmic-text + swash | 0.80 | 1.96 | +0.55 |
| 12 | cosmic-text + swash, metrics hinting | **0.07** | 1.00 | **0.00** |
| 12 | ab_glyph | 0.70 | 1.71 | +0.29 |
| 13 | cosmic-text + swash | 2.93 | 7.43 | +7.43 |
| 13 | cosmic-text + swash, metrics hinting | 1.25 | 2.00 | -2.00 |
| 13 | ab_glyph | 2.71 | 7.15 | +7.15 |

Raster (per size band, light theme; dark is within 0.01):

| size | variant | SSIM | mean abs diff | ink weight vs host |
|---|---|---|---|---|
| 11 | cosmic hinted / unhinted / ab_glyph | 0.49 / 0.47 / 0.58 | 16.9 / 17.8 / 15.5 | 0.86 / 0.86 / 0.87 |
| 12 | cosmic hinted / unhinted / ab_glyph | **0.994** / 0.73 / 0.76 | **2.1** / 13.0 / 11.6 | 0.88 / 0.88 / 0.84 |
| 13 | cosmic hinted / unhinted / ab_glyph | 0.31 / 0.33 / 0.45 | 24.0 / 22.6 / 20.7 | 0.88 / 0.88 / 0.91 |

Reading: where advances agree (12 px) cosmic-text + swash with metrics hinting is
near-identical to the runtime (SSIM 0.994), so placement, baseline, colour and blending
are right. At 11 and 13 px the runtime's hinter rounds each advance differently, the
string drifts by 2-4 px over 60 characters, and whole-image SSIM collapses although each
glyph looks the same; our stems are ~12 % lighter (hinted stems are darker). ab_glyph has
no hinting and no shaping, so it never matches better on spacing. Decision (OURS):
cosmic-text + swash with metrics hinting on (the painter default). Closing the remaining
11/13 px drift needs FreeType-equivalent hinted advances; that is open.

Missing glyphs: only Inter is bundled, so characters Inter lacks (e.g. U+25BE in the
status bar's units menu) render as Inter's missing glyph where the runtime falls back to
its Noto fonts. Fallback fonts are not implemented yet.

## Fonts and dependencies

Fonts come only from `FontSet::register` (WOFF2 decoded by `wuff`); no system font scan
is ever called (fontdb's fontconfig parser is compiled in by glyphon's default features
but unused). Inter: `scripts/ui_bundle/fonts/Inter.woff2`, OFL-1.1 (notice beside it).

`outlines::outlines` gives the exact outlines of a line of text (lines and Bezier curves in
font units) for `TextObject`, from font data the caller passes in. Its built-in font is
Ubuntu Light: `scripts/ui_bundle/fonts/Ubuntu-Light.ttf`, Ubuntu Font Licence 1.0 (notice
beside it); it is not used for painting.

All crates are vendored by Cargo.lock and build offline. Licences of the 125 locked
crates for Linux (normal + build dependencies, `cargo metadata`), all GPL-3.0-compatible;
where a crate offers a choice the permissive option applies (self_cell: Apache-2.0):

Key crates: wgpu 30.0.1 (MIT OR Apache-2.0), glyphon 0.12.0 (MIT OR Apache-2.0 OR Zlib),
cosmic-text 0.19.0 (MIT OR Apache-2.0), swash 0.2.11 (Apache-2.0 OR MIT), skrifa /
read-fonts (MIT OR Apache-2.0), harfrust 0.5.2 (MIT), fontdb 0.23.0 (MIT), etagere 0.3.1
(MIT OR Apache-2.0), wuff 0.2.10 (MIT), ttf-parser 0.25.1 (MIT OR
Apache-2.0), brotli-decompressor 6.4.2 (BSD-3-Clause/MIT),
png 0.18.1 (MIT OR Apache-2.0). Dev only: ab_glyph 0.2.32 (Apache-2.0), for the spike.

<details><summary>All locked crates</summary>

```
adler2 2.0.1 — 0BSD OR MIT OR Apache-2.0
alloc-no-stdlib 3.0.0 — BSD-3-Clause
allocator-api2 0.2.22 — MIT OR Apache-2.0
arrayvec 0.7.9 — MIT OR Apache-2.0
ash 0.38.0+1.3.281 — MIT OR Apache-2.0
autocfg 1.5.2 — Apache-2.0 OR MIT
bit-set 0.10.0 — Apache-2.0 OR MIT
bit-vec 0.9.1 — Apache-2.0 OR MIT
bitflags 2.13.2 — MIT OR Apache-2.0
brotli-decompressor 6.4.2 — BSD-3-Clause/MIT
bytemuck 1.25.2 — Zlib OR Apache-2.0 OR MIT
bytemuck_derive 1.12.1 — Zlib OR Apache-2.0 OR MIT
bytes 1.12.2 — MIT
cfg-if 1.0.5 — MIT OR Apache-2.0
cfg_aliases 0.2.2 — MIT
codespan-reporting 0.13.1 — Apache-2.0
core_maths 0.1.1 — MIT
cosmic-text 0.19.0 — MIT OR Apache-2.0
crc32fast 1.5.6 — MIT OR Apache-2.0
dlib 0.5.3 — MIT
document-features 0.2.12 — MIT OR Apache-2.0
equivalent 1.0.3 — Apache-2.0 OR MIT
etagere 0.3.1 — MIT OR Apache-2.0
euclid 0.22.14 — MIT OR Apache-2.0
fdeflate 0.3.7 — MIT OR Apache-2.0
flate2 1.1.11 — MIT OR Apache-2.0
foldhash 0.2.0 — Zlib
font-types 0.11.3 — MIT OR Apache-2.0
font-types 0.12.7 — MIT OR Apache-2.0
fontconfig-parser 0.5.9 — MIT
fontdb 0.23.0 — MIT
glow 0.17.0 — MIT OR Apache-2.0 OR Zlib
glyphon 0.12.0 — MIT OR Apache-2.0 OR Zlib
gpu-allocator 0.28.0 — MIT OR Apache-2.0
half 2.7.1 — MIT OR Apache-2.0
harfrust 0.5.2 — MIT
hashbrown 0.16.1 — MIT OR Apache-2.0
hashbrown 0.17.2 — MIT OR Apache-2.0
indexmap 2.15.0 — Apache-2.0 OR MIT
itoa 1.0.19 — MIT OR Apache-2.0
khronos-egl 6.0.0 — MIT/Apache-2.0
libc 0.2.191 — MIT OR Apache-2.0
libloading 0.8.9 — ISC
libm 0.2.16 — MIT
linebender_resource_handle 0.1.1 — Apache-2.0 OR MIT
litrs 1.1.0 — MIT OR Apache-2.0
lock_api 0.4.14 — MIT OR Apache-2.0
log 0.4.35 — MIT OR Apache-2.0
lru 0.16.4 — MIT
memchr 2.8.4 — Unlicense OR MIT
memmap2 0.9.12 — MIT OR Apache-2.0
miniz_oxide 0.8.9 — MIT OR Zlib OR Apache-2.0
miniz_oxide 0.9.1 — MIT OR Zlib OR Apache-2.0
naga 30.0.2 — MIT OR Apache-2.0
naga-types 30.0.2 — MIT OR Apache-2.0
num-traits 0.2.19 — MIT OR Apache-2.0
once_cell 1.21.4 — MIT OR Apache-2.0
ordered-float 5.5.1 — MIT
parking_lot 0.12.5 — MIT OR Apache-2.0
parking_lot_core 0.9.12 — MIT OR Apache-2.0
pkg-config 0.3.34 — MIT OR Apache-2.0
png 0.18.1 — MIT OR Apache-2.0
pollster 0.4.0 — Apache-2.0/MIT
presser 0.3.1 — MIT OR Apache-2.0
proc-macro2 1.0.107 — MIT OR Apache-2.0
profiling 1.0.18 — MIT OR Apache-2.0
quote 1.0.47 — MIT OR Apache-2.0
rangemap 1.9.0 — MIT/Apache-2.0
raw-window-handle 0.6.2 — MIT OR Apache-2.0 OR Zlib
read-fonts 0.37.0 — MIT OR Apache-2.0
read-fonts 0.47.0 — MIT OR Apache-2.0
renderdoc-sys 1.1.0 — MIT OR Apache-2.0
roxmltree 0.21.3 — MIT OR Apache-2.0
rustc-hash 1.1.0 — Apache-2.0/MIT
rustc-hash 2.1.5 — Apache-2.0 OR MIT
scopeguard 1.2.0 — MIT OR Apache-2.0
self_cell 1.3.0 — Apache-2.0 OR GPL-2.0-only
serde 1.0.230 — MIT OR Apache-2.0
serde_core 1.0.230 — MIT OR Apache-2.0
serde_derive 1.0.230 — MIT OR Apache-2.0
serde_json 1.0.154 — MIT OR Apache-2.0
simd-adler32 0.3.10 — MIT
skrifa 0.40.0 — MIT OR Apache-2.0
skrifa 0.50.0 — MIT OR Apache-2.0
slotmap 1.1.1 — Zlib
smallvec 1.16.6 — MIT OR Apache-2.0
smol_str 0.3.7 — MIT OR Apache-2.0
spirv 0.4.0+sdk-1.4.341.0 — Apache-2.0
stable_deref_trait 1.2.1 — MIT OR Apache-2.0
static_assertions 1.1.0 — MIT OR Apache-2.0
swash 0.2.11 — Apache-2.0 OR MIT
syn 2.0.119 — MIT OR Apache-2.0
syn 3.0.10 — MIT OR Apache-2.0
synstructure 0.14.0 — MIT
sys-locale 0.3.2 — MIT OR Apache-2.0
termcolor 1.4.1 — Unlicense OR MIT
thiserror 2.0.21 — MIT OR Apache-2.0
thiserror-impl 2.0.21 — MIT OR Apache-2.0
tinyvec 1.13.3 — Zlib OR Apache-2.0 OR MIT
ttf-parser 0.25.1 — MIT OR Apache-2.0
unicode-bidi 0.3.18 — MIT OR Apache-2.0
unicode-ident 1.0.27 — (MIT OR Apache-2.0) AND Unicode-3.0
unicode-linebreak 0.1.5 — Apache-2.0
unicode-script 0.5.9 — MIT OR Apache-2.0
unicode-segmentation 1.14.0 — MIT OR Apache-2.0
unicode-width 0.2.3 — MIT OR Apache-2.0
version_check 0.9.5 — MIT/Apache-2.0
wayland-sys 0.31.11 — MIT
wgpu 30.0.1 — MIT OR Apache-2.0
wgpu-core 30.0.2 — MIT OR Apache-2.0
wgpu-core-deps-windows-linux-android 30.0.2 — MIT OR Apache-2.0
wgpu-hal 30.0.2 — MIT OR Apache-2.0
wgpu-naga-bridge 30.0.2 — MIT OR Apache-2.0
wgpu-types 30.0.2 — MIT OR Apache-2.0
wuff 0.2.10 — MIT
yazi 0.2.2 — Apache-2.0 OR MIT
yoke 0.8.4 — Unicode-3.0
yoke-derive 0.8.4 — Unicode-3.0
zeno 0.3.3 — Apache-2.0 OR MIT
zerocopy 0.8.66 — BSD-2-Clause OR Apache-2.0 OR MIT
zerocopy-derive 0.8.66 — BSD-2-Clause OR Apache-2.0 OR MIT
zerofrom 0.1.8 — Unicode-3.0
zerofrom-derive 0.1.8 — Unicode-3.0
zlib-rs 0.6.10 — Zlib
zmij 1.0.23 — MIT
```

</details>
