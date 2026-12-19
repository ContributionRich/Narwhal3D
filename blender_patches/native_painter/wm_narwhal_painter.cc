/* SPDX-FileCopyrightText: 2026 Narwhal 3D contributors
 *
 * SPDX-License-Identifier: GPL-2.0-or-later */

/* NARWHAL_NATIVE_PAINTER_V1: see WM_narwhal_painter.hh. The Rust UI core authors and
 * fully validates draw lists; this file re-checks only what memory safety and GPU
 * state balance need, then paints with the same GPU/BLF calls the host-language
 * immediate painter makes, so the pixels are identical. No Python is called. */

#include <algorithm>
#include <array>
#include <cmath>
#include <cstring>
#include <vector>

#include "BKE_global.hh"
#include "BKE_image.hh"
#include "BKE_lib_id.hh"
#include "BKE_main.hh"
#include "BKE_screen.hh"
#include "BLF_api.hh"
#include "BLI_string_utf8.h"
#include "BLI_threads.h"
#include "DNA_ID_enums.h"
#include "DNA_image_types.h"
#include "DNA_screen_types.h"
#include "DNA_userdef_types.h"
#include "DNA_windowmanager_types.h"
#include "GPU_batch.hh"
#include "GPU_context.hh"
#include "GPU_matrix.hh"
#include "GPU_shader.hh"
#include "GPU_shader_builtin.hh"
#include "GPU_state.hh"
#include "GPU_texture.hh"
#include "GPU_vertex_buffer.hh"
#include "GPU_vertex_format.hh"
#include "WM_api.hh"
#include "WM_narwhal_painter.hh"
#include "intern/gpu_shader_create_info.hh"

namespace blender {
namespace {

constexpr uint32_t VERSION = 4;
constexpr size_t HEADER_BYTES = 32;
constexpr size_t RECORD_BYTES = 48;
constexpr size_t MAX_RECORDS = 65536;
constexpr size_t MAX_ARENA_BYTES = 8 * 1024 * 1024;
constexpr size_t MAX_TEXT_BYTES = 4096;
constexpr int MAX_CLIP_DEPTH = 16;
constexpr uint32_t MAX_FONT_ID = 63;
constexpr size_t PROJECTED_STRIDE = 6;
constexpr float MAX_LINE_WIDTH = 64.0f;
constexpr uint32_t MAX_IMAGE_ID = 65535;
constexpr size_t MAX_REGION_LAYERS = 64;
enum : uint32_t {
  OP_CLIP_PUSH = 1,
  OP_CLIP_POP,
  OP_RECT,
  OP_TRIS,
  OP_LINES,
  OP_TEXT,
  OP_IMAGE,
  OP_BLEND,
  OP_TEXT_RAW,
  OP_TEXT_CLIP,
  OP_PROJECTED,
  OP_LINE_WIDTH
};
enum : uint32_t { IMAGE_TONE = 1, IMAGE_DARK = 2, IMAGE_UNAVAILABLE = 4, IMAGE_SCENE_LINEAR = 8 };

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

/* A list authored in one region's local pixel space (ABI 2). Painted with that region's
 * own viewport and projection, clipped to it, from the window composition's blit of that
 * very region (so only while it is part of the screen and visible), at the authored size. */
struct RegionLayer : Layer {
  uintptr_t region_key = 0;
  uint32_t slot = 0;
  int regiontype = -1; /* A reused address of another kind of region never matches. */
};

/* Images are registered by datablock address and session uid; a quad whose image is no
 * longer the same live datablock is skipped, never drawn from a dangling pointer. */
struct ImageEntry {
  uintptr_t key = 0;
  uint32_t session_uid = 0;
};

std::array<Layer, WM_NARWHAL_PAINTER_LAYERS> layers;
std::vector<RegionLayer> region_layers;
std::vector<ImageEntry> images; /* Index + 1 is the image id. */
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
      case OP_IMAGE:
        if (r.count == 0 || r.count > MAX_IMAGE_ID ||
            (r.font != IMAGE_SCENE_LINEAR &&
             ((r.font & ~uint32_t(IMAGE_TONE | IMAGE_DARK | IMAGE_UNAVAILABLE)) != 0 ||
              (r.font != 0 && (r.font & IMAGE_TONE) == 0))))
        {
          return WM_NARWHAL_PAINTER_MALFORMED;
        }
        break;
      case OP_BLEND:
        if (r.font > 1) {
          return WM_NARWHAL_PAINTER_MALFORMED;
        }
        break;
      case OP_PROJECTED:
        if (r.font > 1 || r.count == 0 || r.count % (r.font ? 2 : 3) != 0 ||
            r.count > arena / (PROJECTED_STRIDE * 4))
        {
          return WM_NARWHAL_PAINTER_MALFORMED;
        }
        need = (16 + size_t(r.count) * PROJECTED_STRIDE) * 4;
        break;
      case OP_LINE_WIDTH:
        if (r.offset != 0 || r.count != 0 || r.font != 0 ||
            !(r.f[0] > 0.0f && r.f[0] <= MAX_LINE_WIDTH))
        {
          return WM_NARWHAL_PAINTER_MALFORMED;
        }
        break;
      case OP_TEXT_CLIP:
        if (r.offset != 0 || r.count > 1 || r.font > MAX_FONT_ID ||
            !(std::isfinite(r.f[0]) && std::isfinite(r.f[1]) && std::isfinite(r.f[2]) &&
              std::isfinite(r.f[3])) ||
            r.f[4] != 0.0f || r.f[5] != 0.0f || r.f[6] != 0.0f || r.f[7] != 0.0f)
        {
          return WM_NARWHAL_PAINTER_MALFORMED;
        }
        break;
      case OP_TRIS:
      case OP_LINES:
        if (r.count == 0 || r.count % (r.op == OP_TRIS ? 3 : 2) != 0 || r.count > arena / 8) {
          return WM_NARWHAL_PAINTER_MALFORMED;
        }
        need = size_t(r.count) * 8;
        break;
      case OP_TEXT:
      case OP_TEXT_RAW:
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

/* Where a list paints: the whole window, or one region's rectangle in window pixels. */
struct Target {
  int x = 0, y = 0, w = 0, h = 0;
  const ARegion *region = nullptr;
  /* Painting inside the region's own draw pass, into its offscreen buffer (x = y = 0):
   * the window viewport is not touched. */
  bool inline_pass = false;
};

/* The logical width that GPU_line_width() turns back into `physical` at `pixelsize`. */
static float painter_logical_line_width(const float physical, const float pixelsize)
{
  return (pixelsize > 0.0f) ? physical / pixelsize : physical;
}

/* Same state contract as the window overlay pass: pixel-space ortho, no scissor,
 * alpha blending; everything is restored on exit, the framebuffer is never rebound.
 * A region target gets exactly the viewport and projection its own draw pass uses
 * (`wmOrtho2_region_pixelspace`), offset to the region's place in the window, plus a
 * scissor to its rectangle: what the region's offscreen buffer bounded before. */
class PainterGPUState {
  GPUBlend blend_ = GPU_blend_get();
  float line_width_ = GPU_line_width_get();
  GPUDepthTest depth_ = GPU_depth_test_get();
  GPUWriteMask mask_ = GPU_write_mask_get();
  GPUFaceCullTest cull_ = GPU_face_culling_get();
  GPUStencilTest stencil_ = GPU_stencil_test_get();
  gpu::Shader *shader_ = GPU_shader_get_bound();
  int viewport_[4], scissor_[4];

 public:
  PainterGPUState(wmWindow *win, const Target &target)
  {
    GPU_viewport_size_get_i(viewport_);
    GPU_scissor_get(scissor_);
    GPU_matrix_push();
    GPU_matrix_push_projection();
    if (!target.inline_pass) {
      wmWindowViewport_ex(win, 0.0f);
    }
    GPU_scissor_test(false);
    if (target.region != nullptr) {
      GPU_viewport(target.x, target.y, target.w, target.h);
      wmOrtho2_region_pixelspace(target.region);
      GPU_matrix_identity_set();
      GPU_scissor_test(true);
      GPU_scissor(target.x, target.y, target.w, target.h);
    }
    GPU_shader_unbind();
    GPU_blend(GPU_BLEND_ALPHA);
    GPU_depth_test(GPU_DEPTH_NONE);
    GPU_write_mask(GPU_WRITE_COLOR);
    GPU_face_culling(GPU_CULL_NONE);
    GPU_stencil_test(GPU_STENCIL_NONE);
    /* A list starts at line width 1 (the recorder's `_line_width = 1.0`; it records
     * LINE_WIDTH only on a change). Without this a list inherited whatever width the
     * last paint left, and markers and dashes drew 2x, 4x... too thick (bug #161). */
    GPU_line_width(1.0f);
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
    /* GPU_line_width_get() is PHYSICAL (width x U.pixelsize) but GPU_line_width() takes
     * LOGICAL pixels and multiplies again: restoring get() as-is doubled the width on
     * every paint at pixel size 2 (bug #161). Undo the factor so the restore is exact. */
    GPU_line_width(painter_logical_line_width(line_width_, U.pixelsize));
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

/* The application's icon tone shader, built from exactly the create-info the host
 * language declares (same names, slots, types and GLSL) and compiled through the same
 * entry point, so it is the same program. */
const char *const TONE_VERTEX =
    "void main(){uv=texCoord;gl_Position=ModelViewProjectionMatrix*vec4(pos,0.0,1.0);}";
const char *const TONE_FRAGMENT = R"GLSL(void main(){
          vec4 c=texture(image,uv);
          if(darkTheme) c.rgb=clamp((c.rgb*1.08-0.5)*1.08+0.5,0.0,1.0);
          else if(unavailable) c.rgb=vec3(dot(c.rgb,vec3(0.2126,0.7152,0.0722)));
          if(srgbTarget){
            vec3 rgb=max(c.rgb,vec3(0));
            c.rgb=mix(rgb/12.92,pow((rgb+0.055)/1.055,vec3(2.4)),step(vec3(0.04045),rgb));
          }
          color=vec4(c.rgb,c.a*(unavailable?0.35:1.0));
        })GLSL";

gpu::Shader *tone_shader()
{
  using namespace gpu::shader;
  static gpu::Shader *shader = nullptr;
  if (shader == nullptr) {
    static StageInterfaceInfo iface("narwhal_disabled_icon", "");
    iface.smooth(Type::float2_t, "uv");
    static ShaderCreateInfo info("pyGPU_Shader");
    info.push_constant(Type::float4x4_t, "ModelViewProjectionMatrix");
    info.sampler(0, ImageType::Float2D, "image");
    info.push_constant(Type::bool_t, "darkTheme");
    info.push_constant(Type::bool_t, "unavailable");
    info.push_constant(Type::bool_t, "srgbTarget");
    info.vertex_in(0, Type::float2_t, "pos");
    info.vertex_in(1, Type::float2_t, "texCoord");
    info.vertex_out(iface);
    info.fragment_out(0, Type::float4_t, "color");
    info.vertex_source("draw_colormanagement_lib.glsl");
    info.vertex_source_generated = TONE_VERTEX;
    info.fragment_source("draw_colormanagement_lib.glsl");
    info.fragment_source_generated = TONE_FRAGMENT;
    shader = GPU_shader_create_from_info_python(reinterpret_cast<const GPUShaderCreateInfo *>(&info));
  }
  return shader;
}

/* The application's control-point / control-polygon shader, byte for byte the GLSL and
 * create info the host language builds (`ui._cp_gpu_shader`), through the same entry
 * point, so it is the same program. */
const char *PROJECTED_VERTEX = R"GLSL(
void main()
{
  vec4 p = persmat * vec4(pos, 1.0);
  v_arc = arc;
  if (p.w <= 0.0) {
    /* behind the eye: `location_3d_to_region_2d` gives None, so draw nothing */
    gl_Position = vec4(0.0, 0.0, 2.0, 1.0);
  }
  else {
    /* + 0.01 px: the POST_PIXEL ortho the per-point path draws in, exactly --
     * `ED_region_pixelspace` -> `wmOrtho2_region_pixelspace` -> offset -0.01
     * (wm_subwindow.cc). Without any offset, outlines on whole pixels fell on pixel
     * edges and came out broken. It was + 0.375 (GLA_PIXEL_OFS, the WINDOW ortho's):
     * 0.365 px off, so any marker or dash edge mid-pixel landed a pixel away from the
     * per-point drawing -- MEASURED by uishot's A/B at interface scale 0.95. */
    gl_Position = vec4(p.xy / p.w + (ofs + 0.01) * 2.0 / viewport, 0.0, 1.0);
  }
}
)GLSL";
const char *PROJECTED_FRAGMENT = R"GLSL(
void main()
{
  if (dash > 0.0 && mod(v_arc, dash + gap) >= dash) {
    discard;
  }
  /* Blender's `blender_srgb_to_framebuffer_space`, which the builtin UNIFORM_COLOR
   * shader applies and a Python shader cannot include: our colours are sRGB, and the
   * viewport's overlay target is an sRGB buffer that expects LINEAR writes. Blender
   * sets the builtin `srgbTarget` uniform on bind. MEASURED without it: the navy
   * control-point outline came out visibly lighter than the per-point drawing. */
  vec4 c = color;
  if (srgbTarget) {
    vec3 s = max(c.rgb, vec3(0.0));
    c.rgb = mix(s * (1.0 / 12.92), pow((s + 0.055) * (1.0 / 1.055), vec3(2.4)),
                step(vec3(0.04045), s));
  }
  fragColor = c;
}
)GLSL";

gpu::Shader *projected_shader()
{
  using namespace gpu::shader;
  static gpu::Shader *shader = nullptr;
  if (shader == nullptr) {
    static StageInterfaceInfo iface("narwhal_cp_iface", "");
    iface.no_perspective(Type::float_t, "v_arc");
    static ShaderCreateInfo info("pyGPU_Shader");
    info.push_constant(Type::float4x4_t, "persmat");
    info.push_constant(Type::float4_t, "color");
    info.push_constant(Type::float2_t, "viewport");
    info.push_constant(Type::float_t, "dash");
    info.push_constant(Type::float_t, "gap");
    info.push_constant(Type::bool_t, "srgbTarget");
    info.vertex_in(0, Type::float3_t, "pos");
    info.vertex_in(1, Type::float2_t, "ofs");
    info.vertex_in(2, Type::float_t, "arc");
    info.vertex_out(iface);
    info.fragment_out(0, Type::float4_t, "fragColor");
    info.vertex_source("draw_colormanagement_lib.glsl");
    info.vertex_source_generated = PROJECTED_VERTEX;
    info.fragment_source("draw_colormanagement_lib.glsl");
    info.fragment_source_generated = PROJECTED_FRAGMENT;
    shader = GPU_shader_create_from_info_python(reinterpret_cast<const GPUShaderCreateInfo *>(&info));
  }
  return shader;
}

/* Mirrors `_draw_point_batches`: shader.bind(); persmat, viewport, dash, gap, color
 * uniforms; one TRIS or LINES batch of (pos, ofs, arc) vertices. */
void draw_projected(const Record &r, const uint8_t *arena, const Target &target)
{
  gpu::Shader *shader = projected_shader();
  if (shader == nullptr) {
    return;
  }
  static GPUVertFormat format = {0};
  static uint pos = 0, ofs = 0, arc = 0;
  if (format.attr_len == 0) {
    pos = GPU_vertformat_attr_add_legacy(&format, "pos", GPU_COMP_F32, 3, GPU_FETCH_FLOAT);
    ofs = GPU_vertformat_attr_add_legacy(&format, "ofs", GPU_COMP_F32, 2, GPU_FETCH_FLOAT);
    arc = GPU_vertformat_attr_add_legacy(&format, "arc", GPU_COMP_F32, 1, GPU_FETCH_FLOAT);
  }
  float persmat[16];
  memcpy(persmat, arena + r.offset, sizeof(persmat));
  const uint8_t *data = arena + r.offset + sizeof(persmat);
  std::vector<float> p(size_t(r.count) * 3), o(size_t(r.count) * 2), a(r.count);
  for (uint32_t v = 0; v < r.count; v++) {
    float vertex[PROJECTED_STRIDE];
    memcpy(vertex, data + size_t(v) * sizeof(vertex), sizeof(vertex));
    p[v * 3] = vertex[0], p[v * 3 + 1] = vertex[1], p[v * 3 + 2] = vertex[2];
    o[v * 2] = vertex[3], o[v * 2 + 1] = vertex[4];
    a[v] = vertex[5];
  }
  gpu::VertBuf *vbo = GPU_vertbuf_create_with_format(format);
  GPU_vertbuf_data_alloc(*vbo, r.count);
  GPU_vertbuf_attr_fill(vbo, pos, p.data());
  GPU_vertbuf_attr_fill(vbo, ofs, o.data());
  GPU_vertbuf_attr_fill(vbo, arc, a.data());
  gpu::Batch *batch = GPU_batch_create_ex(
      r.font ? GPU_PRIM_LINES : GPU_PRIM_TRIS, vbo, nullptr, GPU_BATCH_OWNS_VBO);
  GPU_shader_bind(shader);
  const float viewport[2] = {float(target.w), float(target.h)};
  GPU_shader_uniform_float_ex(shader, GPU_shader_get_uniform(shader, "persmat"), 16, 1, persmat);
  GPU_shader_uniform_float_ex(shader, GPU_shader_get_uniform(shader, "viewport"), 2, 1, viewport);
  GPU_shader_uniform_float_ex(shader, GPU_shader_get_uniform(shader, "dash"), 1, 1, &r.f[4]);
  GPU_shader_uniform_float_ex(shader, GPU_shader_get_uniform(shader, "gap"), 1, 1, &r.f[5]);
  GPU_shader_uniform_float_ex(shader, GPU_shader_get_uniform(shader, "color"), 4, 1, r.f);
  GPU_batch_set_shader(batch, shader);
  GPU_batch_draw(batch);
  GPU_batch_discard(batch);
}

void uniform_bool(gpu::Shader *shader, const char *name, bool value)
{
  const int location = GPU_shader_get_uniform(shader, name);
  const int v = value ? 1 : 0;
  GPU_shader_uniform_int_ex(shader, location, 1, 1, &v);
}

Image *live_image(uint32_t id)
{
  if (id == 0 || id > images.size() || G_MAIN == nullptr) {
    return nullptr;
  }
  const ImageEntry &entry = images[id - 1];
  ID *found = BKE_libblock_find_session_uid(G_MAIN, ID_IM, entry.session_uid);
  return reinterpret_cast<uintptr_t>(found) == entry.key ? reinterpret_cast<Image *>(found) : nullptr;
}

/* Mirrors: shader.bind(); shader.uniform_sampler("image", gpu.texture.from_image(img));
 * batch_for_shader(shader, "TRI_FAN", {"pos": quad, "texCoord": uv}).draw(shader). */
void draw_image(const Record &r)
{
  Image *image = live_image(r.count);
  gpu::Shader *shader = (r.font & IMAGE_TONE) ?
                            tone_shader() :
                            GPU_shader_get_builtin_shader(
                                r.font == IMAGE_SCENE_LINEAR ?
                                    GPU_SHADER_3D_IMAGE_SCENE_LINEAR_TO_REC709_SRGB :
                                    GPU_SHADER_3D_IMAGE);
  if (image == nullptr || shader == nullptr) {
    stats.missing_images++;
    return;
  }
  ImageUser iuser;
  BKE_imageuser_default(&iuser);
  gpu::Texture *texture = BKE_image_get_gpu_texture(image, &iuser);
  if (texture == nullptr) {
    stats.missing_images++;
    return;
  }
  static GPUVertFormat format = {0};
  static uint pos = 0, uv = 0;
  if (format.attr_len == 0) {
    pos = GPU_vertformat_attr_add_legacy(&format, "pos", GPU_COMP_F32, 2, GPU_FETCH_FLOAT);
    uv = GPU_vertformat_attr_add_legacy(&format, "texCoord", GPU_COMP_F32, 2, GPU_FETCH_FLOAT);
  }
  const float x0 = r.f[0], y0 = r.f[1], x1 = r.f[2], y1 = r.f[3];
  const float u0 = r.f[4], v0 = r.f[5], u1 = r.f[6], v1 = r.f[7];
  const float quad[8] = {x0, y0, x1, y0, x1, y1, x0, y1};
  const float coords[8] = {u0, v0, u1, v0, u1, v1, u0, v1};
  gpu::VertBuf *vbo = GPU_vertbuf_create_with_format(format);
  GPU_vertbuf_data_alloc(*vbo, 4);
  GPU_vertbuf_attr_fill(vbo, pos, quad);
  GPU_vertbuf_attr_fill(vbo, uv, coords);
  gpu::Batch *batch = GPU_batch_create_ex(GPU_PRIM_TRI_FAN, vbo, nullptr, GPU_BATCH_OWNS_VBO);
  GPU_shader_bind(shader);
  if (r.font & IMAGE_TONE) {
    uniform_bool(shader, "darkTheme", (r.font & IMAGE_DARK) != 0);
    uniform_bool(shader, "unavailable", (r.font & IMAGE_UNAVAILABLE) != 0);
  }
  const int slot = GPU_shader_get_sampler_binding(shader, "image");
  GPU_texture_bind(texture, slot);
  GPU_shader_uniform_1i(shader, "image", slot);
  GPU_batch_set_shader(batch, shader);
  GPU_batch_draw(batch);
  GPU_batch_discard(batch);
}

void paint(wmWindow *win, const std::vector<uint8_t> &list, const Target &target)
{
  const uint8_t *bytes = list.data();
  const size_t count = word(bytes, 8);
  const uint8_t *arena = bytes + HEADER_BYTES + count * RECORD_BYTES;
  PainterGPUState state(win, target);
  gpu::Shader *shader = GPU_shader_get_builtin_shader(GPU_SHADER_3D_UNIFORM_COLOR);
  /* Clip rectangles in window pixels; a region target's own rectangle is the root. */
  int clips[MAX_CLIP_DEPTH + 1][4];
  int top = 0;
  if (target.region != nullptr) {
    clips[top][0] = target.x, clips[top][1] = target.y;
    clips[top][2] = target.w, clips[top][3] = target.h;
    top++;
  }
  const int root = top;
  std::vector<float> xy;
  uint64_t clipped_fonts = 0; /* BLF clipping this list enabled; disabled again below. */
  for (size_t i = 0; i < count; i++) {
    const Record r = record(bytes, i);
    const float *color = r.f + 4;
    switch (r.op) {
      case OP_CLIP_PUSH: {
        int x0 = int(r.f[0]) + target.x, y0 = int(r.f[1]) + target.y;
        int x1 = x0 + int(r.f[2]), y1 = y0 + int(r.f[3]);
        if (top > 0) {
          const int *p = clips[top - 1];
          x0 = std::max(x0, p[0]);
          y0 = std::max(y0, p[1]);
          x1 = std::min(x1, p[0] + p[2]);
          y1 = std::min(y1, p[1] + p[3]);
        }
        int *c = clips[top++];
        c[0] = x0, c[1] = y0, c[2] = std::max(0, x1 - x0), c[3] = std::max(0, y1 - y0);
        GPU_scissor_test(true);
        GPU_scissor(c[0], c[1], c[2], c[3]);
        break;
      }
      case OP_CLIP_POP:
        if (--top == 0) {
          GPU_scissor_test(false);
        }
        else {
          const int *c = clips[top - 1];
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
      case OP_TEXT:
      case OP_TEXT_RAW: {
        const int font = int(r.font);
        BLF_size(font, r.f[2]);
        BLF_color4fv(font, color);
        BLF_position(font, r.f[0], r.f[1], 0.0f);
        BLF_draw(font, reinterpret_cast<const char *>(arena + r.offset), r.count);
        break;
      }
      case OP_IMAGE:
        draw_image(r);
        break;
      case OP_BLEND:
        GPU_blend(r.font ? GPU_BLEND_ALPHA : GPU_BLEND_NONE);
        break;
      case OP_PROJECTED:
        draw_projected(r, arena, target);
        break;
      case OP_LINE_WIDTH:
        GPU_line_width(r.f[0]); /* gpu.state.line_width_set; restored on exit. */
        break;
      case OP_TEXT_CLIP: {
        /* Mirrors blf.clipping(font, *rect) (float args truncated to int) and
         * blf.enable/disable(font, CLIPPING). */
        const int font = int(r.font);
        BLF_clipping(font, int(r.f[0]), int(r.f[1]), int(r.f[2]), int(r.f[3]));
        if (r.count) {
          BLF_enable(font, BLF_CLIPPING);
          clipped_fonts |= uint64_t(1) << r.font;
        }
        else {
          BLF_disable(font, BLF_CLIPPING);
        }
        break;
      }
    }
  }
  for (uint32_t font = 0; font <= MAX_FONT_ID; font++) {
    if (clipped_fonts & (uint64_t(1) << font)) {
      BLF_disable(int(font), BLF_CLIPPING);
    }
  }
  if (top != root) {
    GPU_scissor_test(false); /* Unreachable for checked lists; never leak a scissor. */
  }
  stats.records += count;
}

/* The region `key` if it is still part of `win`'s screen (or its global areas). */
WMNarwhalRegionSource region_source = nullptr;
void *region_source_data = nullptr;
uint64_t source_painted = 0;

ARegion *live_region(wmWindow *win, uintptr_t key)
{
  if (key == 0) {
    return nullptr;
  }
  auto search = [key](ListBaseT<ScrArea> &areas) -> ARegion * {
    for (ScrArea &area : areas) {
      for (ARegion &region : area.regionbase) {
        if (reinterpret_cast<uintptr_t>(&region) == key) {
          return &region;
        }
      }
    }
    return nullptr;
  };
  bScreen *screen = WM_window_get_active_screen(win);
  ARegion *region = screen ? search(screen->areabase) : nullptr;
  return region ? region : search(win->global_areas.areabase);
}

}  // namespace

void WM_narwhal_painter_set_region_source(WMNarwhalRegionSource source, void *data)
{
  if (!BLI_thread_is_main()) {
    return;
  }
  region_source = source;
  region_source_data = data;
}

uint64_t WM_narwhal_painter_source_painted()
{
  return source_painted;
}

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

int WM_narwhal_painter_publish_region(
    uintptr_t window_key, uintptr_t region_key, uint32_t slot, const uint8_t *bytes, size_t len)
{
  if (!BLI_thread_is_main() || painting) {
    return WM_NARWHAL_PAINTER_THREAD;
  }
  if (slot >= WM_NARWHAL_PAINTER_REGION_SLOTS || region_key == 0) {
    return WM_NARWHAL_PAINTER_BAD_ARG;
  }
  auto found = std::find_if(region_layers.begin(), region_layers.end(), [&](const RegionLayer &l) {
    return l.window_key == window_key && l.region_key == region_key && l.slot == slot;
  });
  if (bytes == nullptr) {
    if (found != region_layers.end()) {
      region_layers.erase(found);
    }
    stats.cleared++;
    return WM_NARWHAL_PAINTER_OK;
  }
  wmWindow *win = live_window(window_key);
  ARegion *region = win ? live_region(win, region_key) : nullptr;
  int status = win == nullptr ? WM_NARWHAL_PAINTER_NO_WINDOW :
               region == nullptr ? WM_NARWHAL_PAINTER_BAD_ARG :
                                   check_list(bytes, len);
  if (status == WM_NARWHAL_PAINTER_OK &&
      (int(word(bytes, 16)) != region->winx || int(word(bytes, 20)) != region->winy))
  {
    status = WM_NARWHAL_PAINTER_BAD_ARG; /* Authored for another region size. */
  }
  if (status == WM_NARWHAL_PAINTER_OK && found == region_layers.end() &&
      region_layers.size() >= MAX_REGION_LAYERS)
  {
    status = WM_NARWHAL_PAINTER_BOUND;
  }
  stats.last_status = uint32_t(status);
  if (status != WM_NARWHAL_PAINTER_OK) {
    if (found != region_layers.end()) {
      region_layers.erase(found);
    }
    stats.rejected++;
    return status;
  }
  if (found == region_layers.end()) {
    found = region_layers.insert(region_layers.end(), RegionLayer());
  }
  found->window_key = window_key;
  found->winid = win->winid;
  found->region_key = region_key;
  found->slot = slot;
  found->regiontype = int(region->regiontype);
  found->bytes.assign(bytes, bytes + len);
  stats.published++;
  return WM_NARWHAL_PAINTER_OK;
}

uint32_t WM_narwhal_painter_image(uintptr_t image_key)
{
  if (!BLI_thread_is_main() || painting || image_key == 0 || G_MAIN == nullptr) {
    return 0;
  }
  for (Image &image : G_MAIN->images) {
    if (reinterpret_cast<uintptr_t>(&image) != image_key) {
      continue;
    }
    const uint32_t uid = image.id.session_uid;
    for (size_t i = 0; i < images.size(); i++) {
      if (images[i].key == image_key && images[i].session_uid == uid) {
        return uint32_t(i + 1);
      }
    }
    if (images.size() >= MAX_IMAGE_ID) {
      return 0;
    }
    images.push_back({image_key, uid});
    return uint32_t(images.size());
  }
  return 0;
}

void WM_narwhal_painter_forget_window(const wmWindow *win)
{
  for (Layer &slot : layers) {
    if (slot.window_key == reinterpret_cast<uintptr_t>(win)) {
      slot = Layer();
    }
  }
  std::erase_if(region_layers, [win](const RegionLayer &l) {
    return l.window_key == reinterpret_cast<uintptr_t>(win);
  });
}

void WM_narwhal_painter_draw(wmWindow *win, uint32_t stage)
{
  if (!BLI_thread_is_main() || painting || win == nullptr) {
    return;
  }
  painting = true;
  const uintptr_t key = reinterpret_cast<uintptr_t>(win);
  const int2 size = WM_window_native_pixel_size(win);
  for (const Layer &slot : layers) {
    if (slot.bytes.empty() || slot.window_key != key || slot.winid != win->winid ||
        word(slot.bytes.data(), 24) != stage)
    {
      continue;
    }
    if (int(word(slot.bytes.data(), 16)) != size[0] || int(word(slot.bytes.data(), 20)) != size[1]) {
      stats.stale++; /* Authored for another window size: paint nothing, never stretch. */
      continue;
    }
    paint(win, slot.bytes, Target());
    stats.painted++;
  }
  painting = false;
}

void WM_narwhal_painter_draw_region(wmWindow *win, const ARegion *region)
{
  if (!BLI_thread_is_main() || painting || win == nullptr || region == nullptr ||
      (region_layers.empty() && region_source == nullptr))
  {
    return;
  }
  painting = true;
  const uintptr_t key = reinterpret_cast<uintptr_t>(win);
  /* R4: a list the native UI core builds NOW, at paint time, from its own state. */
  if (region_source != nullptr) {
    const uint8_t *bytes = nullptr;
    size_t len = 0;
    if (region_source(region_source_data, win, region, &bytes, &len) == WM_NARWHAL_PAINTER_OK &&
        bytes != nullptr && len != 0)
    {
      const int status = check_list(bytes, len);
      if (status != WM_NARWHAL_PAINTER_OK || int(word(bytes, 16)) != region->winx ||
          int(word(bytes, 20)) != region->winy)
      {
        stats.rejected++; /* Malformed or authored for another size: paint nothing. */
        stats.last_status = uint32_t(status != WM_NARWHAL_PAINTER_OK ? status :
                                                                       WM_NARWHAL_PAINTER_BAD_ARG);
      }
      else {
        Target target;
        target.x = region->winrct.xmin;
        target.y = region->winrct.ymin;
        target.w = region->winx;
        target.h = region->winy;
        target.region = region;
        const std::vector<uint8_t> list(bytes, bytes + len);
        paint(win, list, target);
        stats.region_painted++;
        source_painted++;
      }
    }
  }
  for (const RegionLayer &slot : region_layers) {
    if (slot.window_key != key || slot.winid != win->winid ||
        slot.region_key != reinterpret_cast<uintptr_t>(region) ||
        slot.regiontype != int(region->regiontype))
    {
      continue;
    }
    if (int(word(slot.bytes.data(), 16)) != region->winx ||
        int(word(slot.bytes.data(), 20)) != region->winy)
    {
      stats.stale++; /* Resized since it was recorded: paint nothing until republished. */
      continue;
    }
    Target target;
    target.x = region->winrct.xmin;
    target.y = region->winrct.ymin;
    target.w = region->winx;
    target.h = region->winy;
    target.region = region;
    paint(win, slot.bytes, target);
    stats.region_painted++;
  }
  painting = false;
}

int WM_narwhal_painter_paint_inline(uintptr_t window_key,
                                    uintptr_t region_key,
                                    const uint8_t *bytes,
                                    size_t len)
{
  if (!BLI_thread_is_main() || painting || GPU_context_active_get() == nullptr) {
    return WM_NARWHAL_PAINTER_THREAD;
  }
  wmWindow *win = live_window(window_key);
  ARegion *region = win ? live_region(win, region_key) : nullptr;
  int status = win == nullptr ? WM_NARWHAL_PAINTER_NO_WINDOW :
               region == nullptr || bytes == nullptr ? WM_NARWHAL_PAINTER_BAD_ARG :
                                                       check_list(bytes, len);
  if (status == WM_NARWHAL_PAINTER_OK) {
    /* Authored for this region, and called while its own pass is bound: the viewport
     * of a region's offscreen pass is exactly (0, 0, winx, winy). */
    int viewport[4];
    GPU_viewport_size_get_i(viewport);
    if (int(word(bytes, 16)) != region->winx || int(word(bytes, 20)) != region->winy ||
        viewport[0] != 0 || viewport[1] != 0 || viewport[2] != region->winx ||
        viewport[3] != region->winy)
    {
      status = WM_NARWHAL_PAINTER_BAD_ARG;
    }
  }
  stats.last_status = uint32_t(status);
  if (status != WM_NARWHAL_PAINTER_OK) {
    stats.rejected++;
    return status;
  }
  Target target;
  target.w = region->winx;
  target.h = region->winy;
  target.region = region;
  target.inline_pass = true;
  painting = true;
  const std::vector<uint8_t> list(bytes, bytes + len);
  paint(win, list, target);
  painting = false;
  stats.inline_painted++;
  return WM_NARWHAL_PAINTER_OK;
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
