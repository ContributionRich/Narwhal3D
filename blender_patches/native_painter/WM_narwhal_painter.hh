/* SPDX-FileCopyrightText: 2026 Narwhal 3D contributors
 *
 * SPDX-License-Identifier: GPL-2.0-or-later */
#pragma once

/* NARWHAL_NATIVE_PAINTER_V1: thin native painter for versioned draw lists
 * (Draw-list ABI 4, authored and validated by the Rust UI core) plus a BLF text
 * measurement service. Painting never calls into Python. See
 * docs/NATIVE_PAINTER.md in the application repository. */

#include <cstddef>
#include <cstdint>

namespace blender {
struct ARegion;
struct wmWindow;

enum {
  WM_NARWHAL_PAINTER_LAYERS = 4,
  WM_NARWHAL_PAINTER_REGION_SLOTS = 8,
  WM_NARWHAL_PAINTER_ABI = 4,
  /* Status codes, deliberately equal to the Rust draw-list error codes. */
  WM_NARWHAL_PAINTER_OK = 0,
  WM_NARWHAL_PAINTER_BAD_ARG = 1,
  WM_NARWHAL_PAINTER_NO_WINDOW = 2,
  WM_NARWHAL_PAINTER_BOUND = 3,
  WM_NARWHAL_PAINTER_THREAD = 4,
  WM_NARWHAL_PAINTER_UNBALANCED = 6,
  WM_NARWHAL_PAINTER_MALFORMED = 7,
};

struct WMNarwhalPainterStats {
  uint64_t published;
  uint64_t rejected;
  uint64_t cleared;
  uint64_t painted;
  uint64_t stale;
  uint64_t records;
  uint64_t missing_images;
  uint64_t region_painted;
  uint64_t inline_painted;
  uint32_t last_status;
};

/* Main thread only. Validates memory safety and clip balance, then copies the list
 * into `layer` for the live window identified by `window_key` (its address, compared
 * only, never dereferenced unless it is found in the window manager's list).
 * `bytes == nullptr` clears the layer. A rejected list also clears the layer: a
 * stale list is never painted as if it were current. */
int WM_narwhal_painter_publish(uintptr_t window_key, uint32_t layer, const uint8_t *bytes, size_t len);
/* ABI 2: like WM_narwhal_painter_publish, for a list authored in the local pixel space
 * of one region of `win` (its address, compared only). `slot` separates independent
 * producers of one region. The list's size must equal the region's; it is painted with
 * the region's own projection, clipped to it, right after the region's own pixels are
 * composited (WM_narwhal_painter_draw_region); skipped whenever it no longer matches. */
int WM_narwhal_painter_publish_region(
    uintptr_t window_key, uintptr_t region_key, uint32_t slot, const uint8_t *bytes, size_t len);
/* ABI 2: the image id (nonzero) that IMAGE records use for the live Image datablock at
 * `image_key`, or 0. Painting re-checks the datablock by session uid every time. */
uint32_t WM_narwhal_painter_image(uintptr_t image_key);
/* Drop the lists published for `win` (called while the window is freed). */
void WM_narwhal_painter_forget_window(const wmWindow *win);
/* Paint every layer of `stage` (0 before host overlay callbacks, 1 after them) that was
 * published for `win` and authored for its current native pixel size. Draw pass only. */
void WM_narwhal_painter_draw(wmWindow *win, uint32_t stage);
/* Paint the region lists published for `region` of `win`, right after the window
 * composition blits that region (so later screen edges and overlays stay above it).
 * Only the window's own composition calls this, with a region it is drawing. */
void WM_narwhal_painter_draw_region(wmWindow *win, const ARegion *region);
/* ABI 3: validate and paint a region-local list NOW, inside the draw pass of `region`
 * of `win` (both addresses, compared only), in the place of a host draw callback: the
 * list's size must equal the region's and the bound viewport must be the region's own
 * offscreen pass. Keeps the host's callback order, so a moved callback stays layered
 * exactly where it was among callbacks that still paint through the host. */
int WM_narwhal_painter_paint_inline(uintptr_t window_key,
                                    uintptr_t region_key,
                                    const uint8_t *bytes,
                                    size_t len);
/* R4 (OURS): a paint-time list source. For every region the window composes, after its
 * published region lists, the painter asks `source` for a region-local list built NOW
 * (`*r_bytes`/`*r_len` stay owned by the source until its next call). The list is
 * validated and must match the region's size, else nothing paints. One source per
 * process; nullptr unregisters. Main thread only. */
using WMNarwhalRegionSource = int (*)(void *data,
                                      const wmWindow *win,
                                      const ARegion *region,
                                      const uint8_t **r_bytes,
                                      size_t *r_len);
void WM_narwhal_painter_set_region_source(WMNarwhalRegionSource source, void *data);
/* How many source lists were painted (qualification counter). */
uint64_t WM_narwhal_painter_source_painted();
/* Native pixel size of a live window, or false. Main thread only. */
bool WM_narwhal_painter_window_size(uintptr_t window_key, int r_size[2]);
void WM_narwhal_painter_stats(WMNarwhalPainterStats *r_stats);
/* Pointer-free measurement context for `WM_narwhal_text_measure`. */
uintptr_t WM_narwhal_text_measure_context(uint32_t font_id, float size);
}  // namespace blender

/* #213 text measurement service. Exactly the Rust UI core `NarwhalTextMeasure` ABI:
 * width of the UTF-32 code points `text[0..len)` under the context encoded in
 * `user_data` (see WM_narwhal_text_measure_context), measured with the same BLF call
 * the host language binding uses. Returns 0 on success, nonzero on a bad argument,
 * invalid code point or off-main-thread call (BLF is not thread safe). */
extern "C" uint32_t WM_narwhal_text_measure(const uint32_t *text,
                                            size_t len,
                                            void *user_data,
                                            double *out_width);
