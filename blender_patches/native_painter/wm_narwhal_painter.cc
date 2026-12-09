/* SPDX-FileCopyrightText: 2026 Narwhal 3D contributors
 *
 * SPDX-License-Identifier: GPL-2.0-or-later */

/* NARWHAL_NATIVE_PAINTER_V1: see WM_narwhal_painter.hh. The Rust UI core authors and
 * fully validates draw lists; this file re-checks only what memory safety and GPU
 * state balance need, then paints with the same GPU/BLF calls the host-language
 * immediate painter makes, so the pixels are identical. No Python is called. */

#include <algorithm>
#include <array>
#include <cstring>
#include <vector>

#include "BKE_global.hh"
#include "BKE_main.hh"
#include "BLF_api.hh"
#include "BLI_string_utf8.h"
#include "BLI_threads.h"
#include "DNA_windowmanager_types.h"
#include "GPU_batch.hh"
#include "GPU_matrix.hh"
#include "GPU_shader.hh"
#include "GPU_shader_builtin.hh"
#include "GPU_state.hh"
#include "GPU_vertex_buffer.hh"
#include "GPU_vertex_format.hh"
#include "WM_api.hh"
#include "WM_narwhal_painter.hh"

namespace blender {
namespace {

constexpr uint32_t VERSION = 1;
constexpr size_t HEADER_BYTES = 32;
constexpr size_t RECORD_BYTES = 48;
constexpr size_t MAX_RECORDS = 65536;
constexpr size_t MAX_ARENA_BYTES = 8 * 1024 * 1024;
constexpr size_t MAX_TEXT_BYTES = 4096;
constexpr int MAX_CLIP_DEPTH = 16;
constexpr uint32_t MAX_FONT_ID = 63;
enum : uint32_t { OP_CLIP_PUSH = 1, OP_CLIP_POP, OP_RECT, OP_TRIS, OP_LINES, OP_TEXT };

struct Record {
  uint32_t op, font, offset, count;
  float f[8];
};
static_assert(sizeof(Record) == RECORD_BYTES);

struct Layer {
  uintptr_t window_key = 0;
  int winid = 0;
  std::vector<uint8_t> bytes;
};

std::array<Layer, WM_NARWHAL_PAINTER_LAYERS> layers;
WMNarwhalPainterStats stats = {};
bool painting = false;

uint32_t word(const uint8_t *bytes, size_t at)
{
  uint32_t value;
  memcpy(&value, bytes + at, sizeof(value)); /* Little-endian hosts only (all qualified). */
  return value;
}

Record record(const uint8_t *bytes, size_t index)
{
  Record r;
  memcpy(&r, bytes + HEADER_BYTES + index * RECORD_BYTES, sizeof(r));
  return r;
}

/* Memory-safety and balance re-check; semantic validation is the Rust producer's. */
int check_list(const uint8_t *bytes, size_t len)
{
  if (len < HEADER_BYTES || memcmp(bytes, "NWDL", 4) != 0 || word(bytes, 4) != VERSION) {
    return WM_NARWHAL_PAINTER_MALFORMED;
  }
  const size_t count = word(bytes, 8), arena = word(bytes, 12);
  if (count > MAX_RECORDS || arena > MAX_ARENA_BYTES || arena % 4 != 0 || word(bytes, 28) != 0 ||
      word(bytes, 16) == 0 || word(bytes, 20) == 0 || word(bytes, 24) > 1 ||
      len != HEADER_BYTES + count * RECORD_BYTES + arena)
  {
    return WM_NARWHAL_PAINTER_MALFORMED;
  }
  int depth = 0;
  for (size_t i = 0; i < count; i++) {
    const Record r = record(bytes, i);
    size_t need = 0;
    switch (r.op) {
      case OP_CLIP_PUSH:
        if (++depth > MAX_CLIP_DEPTH) {
          return WM_NARWHAL_PAINTER_BOUND;
        }
        break;
      case OP_CLIP_POP:
        if (--depth < 0) {
          return WM_NARWHAL_PAINTER_UNBALANCED;
        }
        break;
      case OP_RECT:
        break;
      case OP_TRIS:
      case OP_LINES:
        if (r.count == 0 || r.count % (r.op == OP_TRIS ? 3 : 2) != 0 || r.count > arena / 8) {
          return WM_NARWHAL_PAINTER_MALFORMED;
        }
        need = size_t(r.count) * 8;
        break;
      case OP_TEXT:
        if (r.count == 0 || r.count > MAX_TEXT_BYTES || r.font > MAX_FONT_ID || !(r.f[2] > 0.0f)) {
          return WM_NARWHAL_PAINTER_MALFORMED;
        }
        need = r.count;
        break;
      default:
        return WM_NARWHAL_PAINTER_MALFORMED;
    }
    if (need != 0 && (r.offset % 4 != 0 || r.offset > arena || need > arena - r.offset)) {
      return WM_NARWHAL_PAINTER_MALFORMED;
    }
  }
  return depth == 0 ? WM_NARWHAL_PAINTER_OK : WM_NARWHAL_PAINTER_UNBALANCED;
}

wmWindow *live_window(uintptr_t key)
{
  wmWindowManager *wm = G_MAIN ? static_cast<wmWindowManager *>(G_MAIN->wm.first) : nullptr;
  if (wm == nullptr || key == 0) {
    return nullptr;
  }
  for (wmWindow &win : wm->windows) {
    if (reinterpret_cast<uintptr_t>(&win) == key) {
      return &win;
    }
  }
  return nullptr;
}

/* Same state contract as the window overlay pass: pixel-space ortho, no scissor,
 * alpha blending; everything is restored on exit, the framebuffer is never rebound. */
class PainterGPUState {
  GPUBlend blend_ = GPU_blend_get();
  GPUDepthTest depth_ = GPU_depth_test_get();
  GPUWriteMask mask_ = GPU_write_mask_get();
  GPUFaceCullTest cull_ = GPU_face_culling_get();
  GPUStencilTest stencil_ = GPU_stencil_test_get();
  gpu::Shader *shader_ = GPU_shader_get_bound();
  int viewport_[4], scissor_[4];

 public:
  explicit PainterGPUState(wmWindow *win)
  {
    GPU_viewport_size_get_i(viewport_);
    GPU_scissor_get(scissor_);
    GPU_matrix_push();
    GPU_matrix_push_projection();
    wmWindowViewport_ex(win, 0.0f);
    GPU_scissor_test(false);
    GPU_shader_unbind();
    GPU_blend(GPU_BLEND_ALPHA);
    GPU_depth_test(GPU_DEPTH_NONE);
    GPU_write_mask(GPU_WRITE_COLOR);
    GPU_face_culling(GPU_CULL_NONE);
    GPU_stencil_test(GPU_STENCIL_NONE);
  }
  ~PainterGPUState()
  {
    GPU_shader_unbind();
    GPU_matrix_pop_projection();
    GPU_matrix_pop();
    GPU_viewport(viewport_[0], viewport_[1], viewport_[2], viewport_[3]);
    GPU_scissor(scissor_[0], scissor_[1], scissor_[2], scissor_[3]);
    GPU_scissor_test(false);
    GPU_blend(blend_);
    GPU_depth_test(depth_);
    GPU_write_mask(mask_);
    GPU_face_culling(cull_);
    GPU_stencil_test(stencil_);
    if (shader_ != nullptr) {
      GPU_shader_bind(shader_);
    }
  }
};

/* Mirrors the host binding's batch_for_shader(UNIFORM_COLOR, ...) + uniform + draw. */
void draw_flat(gpu::Shader *shader, GPUPrimType prim, const float *xy, uint count, const float c[4])
{
  static GPUVertFormat format = {0};
  static uint pos = 0;
  if (format.attr_len == 0) {
    pos = GPU_vertformat_attr_add_legacy(&format, "pos", GPU_COMP_F32, 2, GPU_FETCH_FLOAT);
  }
  gpu::VertBuf *vbo = GPU_vertbuf_create_with_format(format);
  GPU_vertbuf_data_alloc(*vbo, count);
  GPU_vertbuf_attr_fill(vbo, pos, xy);
  gpu::Batch *batch = GPU_batch_create_ex(prim, vbo, nullptr, GPU_BATCH_OWNS_VBO);
  GPU_shader_bind(shader);
  GPU_shader_uniform_4fv(shader, "color", c);
  GPU_batch_set_shader(batch, shader);
  GPU_batch_draw(batch);
  GPU_batch_discard(batch);
}

void paint(wmWindow *win, const std::vector<uint8_t> &list)
{
  const uint8_t *bytes = list.data();
  const size_t count = word(bytes, 8);
  const uint8_t *arena = bytes + HEADER_BYTES + count * RECORD_BYTES;
  PainterGPUState state(win);
  gpu::Shader *shader = GPU_shader_get_builtin_shader(GPU_SHADER_3D_UNIFORM_COLOR);
  int clips[MAX_CLIP_DEPTH][4];
  int depth = 0;
  std::vector<float> xy;
  for (size_t i = 0; i < count; i++) {
    const Record r = record(bytes, i);
    const float *color = r.f + 4;
    switch (r.op) {
      case OP_CLIP_PUSH: {
        int x0 = int(r.f[0]), y0 = int(r.f[1]), x1 = x0 + int(r.f[2]), y1 = y0 + int(r.f[3]);
        if (depth > 0) {
          const int *p = clips[depth - 1];
          x0 = std::max(x0, p[0]);
          y0 = std::max(y0, p[1]);
          x1 = std::min(x1, p[0] + p[2]);
          y1 = std::min(y1, p[1] + p[3]);
        }
        int *c = clips[depth++];
        c[0] = x0, c[1] = y0, c[2] = std::max(0, x1 - x0), c[3] = std::max(0, y1 - y0);
        GPU_scissor_test(true);
        GPU_scissor(c[0], c[1], c[2], c[3]);
        break;
      }
      case OP_CLIP_POP:
        if (--depth == 0) {
          GPU_scissor_test(false);
        }
        else {
          const int *c = clips[depth - 1];
          GPU_scissor(c[0], c[1], c[2], c[3]);
        }
        break;
      case OP_RECT: {
        const float x0 = r.f[0], y0 = r.f[1], x1 = r.f[2], y1 = r.f[3];
        const float quad[12] = {x0, y0, x1, y0, x0, y1, x1, y0, x1, y1, x0, y1};
        draw_flat(shader, GPU_PRIM_TRIS, quad, 6, color);
        break;
      }
      case OP_TRIS:
      case OP_LINES:
        xy.resize(size_t(r.count) * 2);
        memcpy(xy.data(), arena + r.offset, xy.size() * sizeof(float));
        draw_flat(shader, r.op == OP_TRIS ? GPU_PRIM_TRIS : GPU_PRIM_LINES, xy.data(), r.count, color);
        break;
      case OP_TEXT: {
        const int font = int(r.font);
        BLF_size(font, r.f[2]);
        BLF_color4fv(font, color);
        BLF_position(font, r.f[0], r.f[1], 0.0f);
        BLF_draw(font, reinterpret_cast<const char *>(arena + r.offset), r.count);
        break;
      }
    }
  }
  if (depth != 0) {
    GPU_scissor_test(false); /* Unreachable for checked lists; never leak a scissor. */
  }
  stats.records += count;
}

}  // namespace

int WM_narwhal_painter_publish(uintptr_t window_key, uint32_t layer, const uint8_t *bytes, size_t len)
{
  if (!BLI_thread_is_main() || painting) {
    return WM_NARWHAL_PAINTER_THREAD;
  }
  if (layer >= WM_NARWHAL_PAINTER_LAYERS) {
    return WM_NARWHAL_PAINTER_BAD_ARG;
  }
  Layer &slot = layers[layer];
  if (bytes == nullptr) {
    slot = Layer();
    stats.cleared++;
    return WM_NARWHAL_PAINTER_OK;
  }
  wmWindow *win = live_window(window_key);
  int status = win ? check_list(bytes, len) : WM_NARWHAL_PAINTER_NO_WINDOW;
  stats.last_status = uint32_t(status);
  if (status != WM_NARWHAL_PAINTER_OK) {
    slot = Layer();
    stats.rejected++;
    return status;
  }
  slot.window_key = window_key;
  slot.winid = win->winid;
  slot.bytes.assign(bytes, bytes + len);
  stats.published++;
  return WM_NARWHAL_PAINTER_OK;
}

void WM_narwhal_painter_forget_window(const wmWindow *win)
{
  for (Layer &slot : layers) {
    if (slot.window_key == reinterpret_cast<uintptr_t>(win)) {
      slot = Layer();
    }
  }
}

void WM_narwhal_painter_draw(wmWindow *win, uint32_t stage)
{
  if (!BLI_thread_is_main() || painting || win == nullptr) {
    return;
  }
  painting = true;
  const int2 size = WM_window_native_pixel_size(win);
  for (const Layer &slot : layers) {
    if (slot.bytes.empty() || slot.window_key != reinterpret_cast<uintptr_t>(win) ||
        slot.winid != win->winid || word(slot.bytes.data(), 24) != stage)
    {
      continue;
    }
    if (int(word(slot.bytes.data(), 16)) != size[0] || int(word(slot.bytes.data(), 20)) != size[1]) {
      stats.stale++; /* Authored for another window size: paint nothing, never stretch. */
      continue;
    }
    paint(win, slot.bytes);
    stats.painted++;
  }
  painting = false;
}

bool WM_narwhal_painter_window_size(uintptr_t window_key, int r_size[2])
{
  wmWindow *win = BLI_thread_is_main() ? live_window(window_key) : nullptr;
  if (win == nullptr) {
    return false;
  }
  const int2 size = WM_window_native_pixel_size(win);
  r_size[0] = size[0];
  r_size[1] = size[1];
  return true;
}

void WM_narwhal_painter_stats(WMNarwhalPainterStats *r_stats)
{
  *r_stats = stats;
}

uintptr_t WM_narwhal_text_measure_context(uint32_t font_id, float size)
{
  uint32_t bits;
  memcpy(&bits, &size, sizeof(bits));
  return (uintptr_t(font_id) << 32) | bits;
}

}  // namespace blender

extern "C" uint32_t WM_narwhal_text_measure(const uint32_t *text,
                                            size_t len,
                                            void *user_data,
                                            double *out_width)
{
  using namespace blender;
  static_assert(sizeof(uintptr_t) == 8, "measure context needs 64-bit pointers");
  if (out_width == nullptr || (text == nullptr && len != 0) || len > MAX_TEXT_BYTES ||
      !BLI_thread_is_main())
  {
    return 1;
  }
  const uintptr_t context = reinterpret_cast<uintptr_t>(user_data);
  const uint32_t font = uint32_t(context >> 32), bits = uint32_t(context);
  float size;
  memcpy(&size, &bits, sizeof(size));
  if (font > MAX_FONT_ID || !(size > 0.0f) || !(size <= 1000.0f)) {
    return 1;
  }
  std::vector<char> utf8(len * 4 + 1);
  size_t used = 0;
  for (size_t i = 0; i < len; i++) {
    const uint32_t c = text[i];
    if (c == 0 || c > 0x10FFFF || (c >= 0xD800 && c <= 0xDFFF)) {
      return 1;
    }
    used += BLI_str_utf8_from_unicode(c, utf8.data() + used, utf8.size() - used);
  }
  utf8[used] = '\0';
  float width = 0.0f, height = 0.0f;
  BLF_size(int(font), size);
  BLF_width_and_height(int(font), utf8.data(), used, &width, &height);
  *out_width = double(width);
  return 0;
}
