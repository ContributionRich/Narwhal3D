/* GPL-3.0-or-later. Development ABI 1; see README.md for safety/lifetime rules. */
#ifndef NARWHAL_UI_CORE_H
#define NARWHAL_UI_CORE_H
#include <stdint.h>
#include <stddef.h>
#ifdef __cplusplus
extern "C" {
#endif

typedef struct NarwhalEditorState {
    uint64_t handle, revision, text_revision, length, caret;
    int64_t anchor, max_chars;
    uint64_t flags, change_start, change_end, inserted;
} NarwhalEditorState;

uint32_t narwhal_editor_abi(void);
uint32_t narwhal_editor_edit(uint64_t handle, uint32_t op, int64_t value,
    uint32_t flags, const uint32_t *input, size_t length,
    NarwhalEditorState *output, size_t output_bytes);
uint32_t narwhal_editor_read(uint64_t handle, uint64_t text_revision,
    size_t start, uint32_t *output, size_t count);
uint32_t narwhal_editor_close(uint64_t handle);

/* Independent, additive popup ABI 1. The editor ABI/State88 above is unchanged.
 * Buffers are caller-owned, valid/aligned and nonaliasing. See POPUP.md. */
typedef struct NarwhalPopupRow {
    uint64_t child_start, child_count, separator;
} NarwhalPopupRow;
typedef struct NarwhalPopupRequest {
    uint32_t op, value;
    int64_t index;
    double x, y, scale;
    uint64_t source, root_count, title;
} NarwhalPopupRequest;
typedef struct NarwhalPopupReply {
    uint64_t handle, revision, layout_revision, panels;
    int64_t action;
    uint64_t consumed;
} NarwhalPopupReply;
typedef struct NarwhalPopupPanel {
    uint64_t start, count;
    int64_t parent, selected;
    double rect[4], body[4], up[4], down[4];
    double offset, max_scroll, width;
    uint64_t scrolling;
} NarwhalPopupPanel;
/* ids -1/-2 request root/empty-submenu title. Nonnegative ids identify rows;
 * kind 0=label, 1=shortcut. Return 0 and a finite whole-string width, else error.
 * Called synchronously, exactly once per request, outside the registry lock. */
typedef uint32_t (*NarwhalPopupMeasure)(int64_t id, uint32_t kind,
    double size, double *width);
uint32_t narwhal_popup_abi(void);
uint32_t narwhal_popup_apply(uint64_t handle, const NarwhalPopupRequest *request,
    size_t request_bytes, const uint8_t *key, size_t key_len,
    const NarwhalPopupRow *rows, size_t row_count, NarwhalPopupMeasure measure,
    NarwhalPopupReply *output, size_t output_bytes);
uint32_t narwhal_popup_destroy(uint64_t handle);
uint32_t narwhal_popup_panel(uint64_t handle, uint64_t revision, size_t depth,
    NarwhalPopupPanel *output, size_t output_bytes);
uint32_t narwhal_popup_rows(uint64_t handle, uint64_t revision, size_t depth,
    size_t start, double (*output)[4], size_t count);
/* hit depth -1=outside; part -1=border, -2=up, -3=down, otherwise row index. */
uint32_t narwhal_popup_hit(uint64_t handle, uint64_t revision, double x, double y,
    int64_t *depth, int64_t *part);
/* Pure read of sorted NUL-terminated key names; capacity 512*65 always suffices. */
uint32_t narwhal_popup_guards(uint64_t handle, uint64_t revision, uint8_t *output,
    size_t capacity, size_t *written);

/* Additive transcript ABI 1; independent from editor and popup registries.
 * Request=40 bytes, Reply=56 bytes on supported 64-bit targets. See TRANSCRIPT.md. */
typedef struct NarwhalTranscriptRequest {
    uint32_t op, flags;
    uint64_t revision;
    int64_t a, b, c;
} NarwhalTranscriptRequest;
typedef struct NarwhalTranscriptReply {
    uint64_t handle, revision, len, token, count, bytes, kind;
} NarwhalTranscriptReply;
uint32_t narwhal_transcript_abi(void);
uint64_t narwhal_transcript_capabilities(void);
uint32_t narwhal_transcript_apply(uint64_t handle,
    const NarwhalTranscriptRequest *request, size_t request_bytes,
    const uint8_t *input, size_t input_bytes,
    NarwhalTranscriptReply *output, size_t output_bytes);
uint32_t narwhal_transcript_read(uint64_t handle, uint64_t token, uint64_t revision,
    uint8_t *output, size_t capacity, size_t *needed);
uint32_t narwhal_transcript_release(uint64_t handle, uint64_t token);
uint32_t narwhal_transcript_close(uint64_t handle);
/* owners, snapshot tokens, live code points, retained snapshot bytes */
uint32_t narwhal_transcript_stats(uint64_t *output, size_t count);

/* Content ABI 1: stateless typed UTF-8 JSON reads. Independent of editor ABI.
 * op 0 resource {name}; 1 toolbar groups {registered,tabs?};
 * 2 expanded menus {registered,tabs?}; 3 counts {menus}; 4 commands {rows}.
 * Tagged tuple/list/frozenset/dict trees preserve Python types and dict order.
 * Buffers valid/nonaliasing, caller-owned; input UTF-8 JSON, maximum 8 MiB each.
 * required is mandatory and set to 0 before validation (except bad descriptors).
 * output=NULL,capacity=0 queries size. No partial writes. Status 0 OK,
 * 1 descriptor/op, 2 schema, 3 budget/capacity, 4 embedded-content failure.
 */
uint32_t narwhal_ui_content_abi(void);
uint32_t narwhal_ui_content_read(uint32_t op, const uint8_t *input,
    size_t input_len, uint8_t *output, size_t capacity, size_t *required);

/* Route ABI 1 (ROUTING.md): stateless command-line modal routing (#211).
 * key/value: Blender event.type/event.value ASCII (key 1..64 bytes, value <= 64).
 * unicode/ascii: event payload code points (<= 64 each, <= U+10FFFF).
 * flags: 1 Ctrl, 2 Shift, 4 Alt, 8 OS key, 16 is_repeat, 32 Unicode 16 table.
 * snapshot: 1 focused, 2 has text, 4 nonblank, 8 active command,
 * 16 last command, 32 modal tail stage. Status 0 OK, 1 argument (no write).
 * reply.action: ConsoleAction 0..21; reply.flags: 1 select, 2 text from
 * unicode, 4 text from ascii, 8 Shift on Submit. */
typedef struct NarwhalRouteReply {
    uint32_t action;
    uint32_t flags;
} NarwhalRouteReply;
uint32_t narwhal_ui_route_abi(void);
uint32_t narwhal_ui_route_console(const uint8_t *key, size_t key_len,
    const uint8_t *value, size_t value_len, const uint32_t *unicode,
    size_t unicode_len, const uint32_t *ascii, size_t ascii_len, uint32_t flags,
    uint32_t snapshot, NarwhalRouteReply *output, size_t output_bytes);

/* Modal ABI 1 (ROUTING.md): owner plan and release guards, independent of route ABI 1.
 * plan: event as above; owners bits 0..14 (exit confirm .. pending menu); console
 * as the route snapshot. Writes count (<= 12) stages {kind, detail}; capacity >= 12.
 * guard: op 0 create (handle 0) -> out handle; 1 destroy; 2 filter(key,value) ->
 * out 1 swallow; 3 adopt(names NUL-separated, in-flight key/value, flags bit0 =
 * was open) -> out count; 4 clear; 5 count. Status 0 OK, 1 argument, 2 handle,
 * 3 capacity (no change), 4 poisoned. */
typedef struct NarwhalModalStage {
    uint32_t kind;
    uint32_t detail;
} NarwhalModalStage;
uint32_t narwhal_ui_modal_abi(void);
uint32_t narwhal_ui_modal_plan(const uint8_t *key, size_t key_len,
    const uint8_t *value, size_t value_len, const uint32_t *unicode,
    size_t unicode_len, const uint32_t *ascii, size_t ascii_len, uint32_t flags,
    uint32_t owners, uint32_t console, NarwhalModalStage *output, size_t capacity,
    size_t *count);
uint32_t narwhal_ui_modal_guard(uint64_t handle, uint32_t op, const uint8_t *key,
    size_t key_len, const uint8_t *value, size_t value_len, const uint8_t *names,
    size_t names_len, uint32_t flags, uint64_t *out);

/* Pointer plan ABI 1 (#365): stateless ordered pointer-claim plan for title
 * double-click (phase 0), shell chrome (phase 1), modal pointer cascade (phase 2),
 * and tool scroll (phase 3). hits is a 37-bit PTR_* mask. Writes count (1..=12)
 * NarwhalModalStage entries; capacity >= 12. Status: 0 OK, 1 argument/aliasing,
 * 3 capacity < 12 (nothing written). */
uint32_t narwhal_ui_pointer_abi(void);
uint32_t narwhal_ui_pointer_plan(uint32_t phase, const uint8_t *key, size_t key_len,
    const uint8_t *value, size_t value_len, const uint32_t *unicode,
    size_t unicode_len, const uint32_t *ascii, size_t ascii_len, uint32_t flags,
    uint64_t hits, NarwhalModalStage *output, size_t capacity, size_t *count);

/* Glyph ABI 1: stateless bounded batch panel glyph triangle construction.
 * Limits: <= 4096 specs, <= 65536 points, <= 1024 segments, <= 262144 vertices,
 * finite coordinates with |v| <= 1e12, nonnegative r/size/width.
 * NarwhalGlyphSpec fields (reserved must be 0; unused fields must be 0):
 *   kind 0 disc:      a=cx, b=cy, c=r, segments
 *   kind 1 segment:   a=x0, b=y0, c=x1, d=y1, e=width
 *   kind 2 polyline:  point_start/point_count = element slice in `points`, e=width, flags bit0=closed
 *   kind 3 arc:       a=cx, b=cy, c=r, d=a0, e=a1, f=width, segments
 *   kind 4 rect:      a=x0, b=y0, c=x1, d=y1
 *   kind 5 eye:       a=cx, b=cy, c=size, flags bit0=open, bit1=has_width -> e=width
 *   kind 6 lock:      a=cx, b=cy, c=size, flags bit0=locked, bit1=has_width -> e=width
 *   kind 7 plus:      a=cx, b=cy, c=size, flags bit1=has_width -> e=width
 *   kind 8 ellipsis:  a=cx, b=cy, c=size
 *   kind 9 tick:      a=cx, b=cy, c=size, flags bit1=has_width -> e=width
 *   kind 10 magnifier: a=cx, b=cy, c=size, flags bit1=has_width -> e=width
 * Sizing query: spans=NULL, span_capacity=0, vertices=NULL, vertex_capacity=0.
 * Status: 0 OK, 1 bad descriptor/pointer/alignment/aliasing/argument, 3 bound. */
typedef struct NarwhalGlyphPoint {
    double x, y;
} NarwhalGlyphPoint;
typedef struct NarwhalGlyphSpec {
    uint32_t kind, flags, segments, point_start, point_count, reserved;
    double a, b, c, d, e, f;
} NarwhalGlyphSpec;
typedef struct NarwhalGlyphSpan {
    uint32_t vertex_start, vertex_count;
} NarwhalGlyphSpan;
uint32_t narwhal_ui_glyph_abi(void);
uint32_t narwhal_ui_glyph_batch(const NarwhalGlyphSpec *specs, size_t spec_count,
    const NarwhalGlyphPoint *points, size_t point_count,
    NarwhalGlyphSpan *spans, size_t span_capacity,
    NarwhalGlyphPoint *vertices, size_t vertex_capacity, size_t *vertex_needed);
uint32_t narwhal_ui_glyph_bounds(const NarwhalGlyphPoint *vertices,
    size_t vertex_count, double *out_bounds, size_t out_len,
    uint32_t *out_nonempty);

/* Command-bar layout ABI 1 (#212): bounded command-bar layout and immutable
 * revisioned draw/hit-test snapshots. Host text measurements remain explicit
 * caller-supplied widths until font-metric qualification (#213 / S11).
 * Request=128 bytes, Reply=120 bytes, Segment=24 bytes, Item=80 bytes, Hit=56 bytes.
 * apply op: 0=create+publish (handle==0), 1=publish (handle!=0), 2=destroy.
 * Status: 0 OK, 1 bad descriptor/pointer/size/argument, 2 stale handle/revision,
 * 3 bound/range, 4 poisoned registry. */
typedef struct NarwhalCmdbarRequest {
    uint32_t op, flags;
    double width, height, scale, line_h, pad_x, pad_y, top_inset;
    uint64_t history_count, scroll_offset, max_completions;
    double prompt_x_offset, input_x, selection_x0, selection_x1, caret_x;
} NarwhalCmdbarRequest;
typedef struct NarwhalCmdbarSegment {
    double width;
    int64_t option_index;
    uint32_t flags, reserved;
} NarwhalCmdbarSegment;
typedef struct NarwhalCmdbarReply {
    uint64_t handle, revision, item_count, max_history, visible_history;
    uint64_t scroll_offset, max_scroll, visible_completions;
    double prompt_y, clip_rect[4], effective_line_h, effective_scale;
} NarwhalCmdbarReply;
typedef struct NarwhalCmdbarItem {
    uint32_t kind, flags;
    int64_t index;
    double rect[4], unclipped_rect[4];
} NarwhalCmdbarItem;
typedef struct NarwhalCmdbarHit {
    uint32_t kind, flags;
    int64_t index;
    uint64_t item_index;
    double rect[4];
} NarwhalCmdbarHit;
uint32_t narwhal_ui_cmdbar_abi(void);
uint32_t narwhal_ui_cmdbar_apply(uint64_t handle,
    const NarwhalCmdbarRequest *request, size_t request_bytes,
    const NarwhalCmdbarSegment *segments, size_t segment_count,
    const uint32_t *completion_flags, size_t completion_count,
    NarwhalCmdbarReply *output, size_t output_bytes);
uint32_t narwhal_ui_cmdbar_read(uint64_t handle, uint64_t revision,
    size_t start, NarwhalCmdbarItem *output, size_t capacity, size_t *total);
uint32_t narwhal_ui_cmdbar_hit(uint64_t handle, uint64_t revision,
    double x, double y, NarwhalCmdbarHit *output, size_t output_bytes);

/* Command-bar text selection ABI 1 (#1028): host-owned 64-byte state, zeroed = none.
 * Text is UTF-32 code points; columns are code-point indices. Status 0 OK, 1 bad pointer.
 * press: click count 1 char / 2 word / 3 line within 400 ms & slop px, 4th restarts.
 * Rows outside [0, rows) clamp to the start of row 0 / end of the last row. */
typedef struct NarwhalCmdbarSelect {
    int64_t anchor_row, anchor_lo, anchor_hi, caret_row, caret_col;
    uint32_t unit, dragging;
    double last_press_ms;
    float last_x, last_y;
} NarwhalCmdbarSelect;
uint32_t narwhal_ui_cmdbar_select_abi(void);
uint32_t narwhal_ui_cmdbar_select_press(NarwhalCmdbarSelect *state, const uint32_t *text,
    size_t len, int64_t row, int64_t col, int64_t rows, double time_ms, float x, float y,
    double multi_ms, float slop, uint32_t *out_clicks);
uint32_t narwhal_ui_cmdbar_select_drag(NarwhalCmdbarSelect *state, const uint32_t *text,
    size_t len, int64_t row, int64_t col, int64_t rows);
uint32_t narwhal_ui_cmdbar_select_release(NarwhalCmdbarSelect *state);
uint32_t narwhal_ui_cmdbar_select_clear(NarwhalCmdbarSelect *state);
/* out: row0, col0, row1, col1 (ordered); out_has 0 when empty. */
uint32_t narwhal_ui_cmdbar_select_range(const NarwhalCmdbarSelect *state, int64_t *out,
    uint32_t *out_has);
uint32_t narwhal_ui_cmdbar_select_row_span(const NarwhalCmdbarSelect *state, int64_t row,
    size_t len, uint64_t *out, uint32_t *out_has);
/* Double-click word unit at caret `index`: word chars (alphanumeric, '_') or a
 * whitespace run; any other character is a unit of its own. out: lo, hi. */
uint32_t narwhal_ui_text_word_bounds(const uint32_t *text, size_t len, int64_t index,
    uint64_t *out);
/* Runtime attach (R2): the patched runtime loads this library itself and hands it its
 * services table (native/host_core/include/host_core.h NhHostApi); 0 = attached. */
int32_t narwhal_ui_core_host_attach(const void *api);
uint32_t narwhal_ui_core_host_attached(void);
/* Command-bar paint ABI 2 (native hooks R4, OURS): the UI core paints the command bar at
 * the runtime's request from state the application publishes as JSON when it changes.
 * Status 0 ok, 1 malformed, 2 nothing painted / not ready, 5 buffer too small (*needed).
 * ABI 2 adds text selection (#1028) over the painted rows; region-local points;
 * which: 0 none, 1 history, 2 input line. */
uint32_t narwhal_ui_cmdbar_paint_abi(void);
uint32_t narwhal_ui_cmdbar_paint_publish(const uint8_t *json, size_t len);
uint32_t narwhal_ui_cmdbar_paint_info(uint8_t *out, size_t capacity, size_t *needed);
uint32_t narwhal_ui_cmdbar_paint_hit(double x, double y, uint32_t *kind, int64_t *index);
uint32_t narwhal_ui_cmdbar_paint_preview(uint32_t width, uint32_t height, uint8_t *out,
    size_t capacity, size_t *needed);
uint32_t narwhal_ui_cmdbar_paint_select_press(double x, double y, double time_ms,
    uint32_t *which, uint32_t *clicks);
uint32_t narwhal_ui_cmdbar_paint_select_drag(double x, double y, uint32_t *which);
uint32_t narwhal_ui_cmdbar_paint_select_release(uint32_t *which);
uint32_t narwhal_ui_cmdbar_paint_select_clear(uint32_t keep, uint32_t *changed);
uint32_t narwhal_ui_cmdbar_paint_select_state(uint32_t *drag, uint32_t *has, int64_t *lo,
    int64_t *hi, int64_t *caret);
uint32_t narwhal_ui_cmdbar_paint_select_copy(uint8_t *out, size_t capacity, size_t *needed);
uint32_t narwhal_ui_cmdbar_paint_select_column_x(int64_t row, int64_t col, double *x);
/* Text Layout ABI 1 (#213): exact host-substring metric cache & text layout.
 * Carries complete font/revision/size/dpi_scale/style/shaping/text/wrap_width epoch.
 * Never sums per-character widths. Stale/mismatched epoch fails closed (status 2).
 * Host measure callback runs outside any Rust mutex; non-zero return or non-finite
 * width latches failure (status 5) for the active epoch until set_epoch advances it.
 * Struct sizes on 64-bit targets: Epoch=64, Stats=48, Span=16, SelectionRect=24.
 * Status: 0 OK, 1 bad arg/descriptor/epoch, 2 stale handle or stale epoch,
 * 3 capacity/bound, 4 busy/poisoned, 5 metric failure, 6 NoSpans,
 * 7 IndexOutOfRange, 8 NoProgress. */
typedef struct NarwhalTextMetricEpoch {
    uint64_t font_instance, font_revision, size_bits, dpi_scale_bits;
    uint64_t style_revision, shaping_epoch, text_revision, wrap_width_bits;
} NarwhalTextMetricEpoch;
typedef struct NarwhalTextMetricStats {
    uint64_t cached_entries, callback_count, cache_hits;
    uint64_t epoch_resets, stale_rejections, failed;
} NarwhalTextMetricStats;
typedef struct NarwhalTextSpan {
    int64_t start, end;
} NarwhalTextSpan;
typedef struct NarwhalTextSelectionRect {
    uint64_t line;
    double x0, x1;
} NarwhalTextSelectionRect;
typedef uint32_t (*NarwhalTextMeasure)(const uint32_t *text, size_t len,
    void *user_data, double *out_width);
uint32_t narwhal_ui_text_layout_abi(void);
uint32_t narwhal_ui_text_metrics_create(const NarwhalTextMetricEpoch *epoch,
    size_t epoch_bytes, uint64_t *out_handle);
uint32_t narwhal_ui_text_metrics_set_epoch(uint64_t handle,
    const NarwhalTextMetricEpoch *epoch, size_t epoch_bytes);
uint32_t narwhal_ui_text_metrics_stats(uint64_t handle,
    NarwhalTextMetricStats *out_stats, size_t stats_bytes);
uint32_t narwhal_ui_text_metrics_destroy(uint64_t handle);
uint32_t narwhal_ui_text_wrap_spans(uint64_t handle,
    const NarwhalTextMetricEpoch *epoch, size_t epoch_bytes,
    const uint32_t *text, size_t text_len, double width,
    NarwhalTextMeasure measure, void *user_data,
    NarwhalTextSpan *out_spans, size_t span_capacity, size_t *out_count);
uint32_t narwhal_ui_text_caret_xy(uint64_t handle,
    const NarwhalTextMetricEpoch *epoch, size_t epoch_bytes,
    const NarwhalTextSpan *spans, size_t span_count,
    const uint32_t *text, size_t text_len, int64_t index,
    NarwhalTextMeasure measure, void *user_data,
    double *out_x, size_t *out_line);
uint32_t narwhal_ui_text_index_at(uint64_t handle,
    const NarwhalTextMetricEpoch *epoch, size_t epoch_bytes,
    const NarwhalTextSpan *spans, size_t span_count,
    const uint32_t *text, size_t text_len, double x, int64_t line,
    NarwhalTextMeasure measure, void *user_data, int64_t *out_index);
uint32_t narwhal_ui_text_selection_rects(uint64_t handle,
    const NarwhalTextMetricEpoch *epoch, size_t epoch_bytes,
    const NarwhalTextSpan *spans, size_t span_count,
    const uint32_t *text, size_t text_len,
    uint32_t has_sel, int64_t sel_lo, int64_t sel_hi,
    NarwhalTextMeasure measure, void *user_data,
    NarwhalTextSelectionRect *out_rects, size_t rect_capacity,
    size_t *out_count);
uint32_t narwhal_ui_text_ellipsize(uint64_t handle,
    const NarwhalTextMetricEpoch *epoch, size_t epoch_bytes,
    const uint32_t *text, size_t text_len,
    const uint32_t *ellipsis, size_t ellipsis_len,
    double width, uint32_t flags,
    NarwhalTextMeasure measure, void *user_data,
    size_t *out_prefix_len, uint32_t *out_append_ellipsis);
uint32_t narwhal_ui_text_wrap_words(uint64_t handle,
    const NarwhalTextMetricEpoch *epoch, size_t epoch_bytes,
    const uint32_t *text, size_t text_len,
    double width, uint32_t mode,
    NarwhalTextMeasure measure, void *user_data,
    NarwhalTextSpan *out_spans, size_t span_capacity, size_t *out_line_count,
    uint32_t *out_codepoints, size_t cp_capacity, size_t *out_cp_len);

/* Draw-list ABI 3 (#214): versioned native draw lists painted by the runtime's
 * thin native painter without calling Python (docs/NATIVE_PAINTER.md). Rust encodes
 * and fully validates; any invalid call latches and finish then fails. finish with a
 * too-small or NULL buffer returns 5 with the needed length and keeps the builder.
 * Status: 0 OK, 1 bad argument, 2 unknown handle, 3 bound, 4 poisoned registry,
 * 5 buffer too small, 6 unbalanced clip, 7 malformed buffer. */
uint32_t narwhal_ui_draw_list_abi(void);
uint32_t narwhal_ui_draw_list_begin(uint32_t width, uint32_t height, uint32_t stage,
    uint64_t *out_handle);
uint32_t narwhal_ui_draw_list_clip_push(uint64_t handle, int32_t x, int32_t y,
    int32_t w, int32_t h);
uint32_t narwhal_ui_draw_list_clip_pop(uint64_t handle);
uint32_t narwhal_ui_draw_list_rect(uint64_t handle, double x0, double y0, double x1,
    double y1, double r, double g, double b, double a);
uint32_t narwhal_ui_draw_list_tris(uint64_t handle, const float *xy, size_t vertex_count,
    double r, double g, double b, double a);
uint32_t narwhal_ui_draw_list_lines(uint64_t handle, const float *xy, size_t vertex_count,
    double r, double g, double b, double a);
uint32_t narwhal_ui_draw_list_text(uint64_t handle, double x, double y, double size,
    uint32_t font, double r, double g, double b, double a, const uint8_t *utf8, size_t len);
/* ABI 2: a textured quad of a painter-registered image, and a blend-state change. */
uint32_t narwhal_ui_draw_list_image(uint64_t handle, double x0, double y0, double x1, double y1,
                                    double u0, double v0, double u1, double v1,
                                    uint32_t image, uint32_t flags);
uint32_t narwhal_ui_draw_list_blend(uint64_t handle, uint32_t mode);
/* ABI 3: text at an unrounded baseline (a direct BLF pen position). */
uint32_t narwhal_ui_draw_list_text_raw(uint64_t handle, double x, double y, double size,
                                       uint32_t font, double r, double g, double b, double a,
                                       const char *utf8, size_t len);
/* ABI 3: enable (`enabled` 1, with rectangle xmin, ymin, xmax, ymax) or disable (0) BLF
 * glyph clipping for `font` from here on; scene-linear images use IMAGE flag 8 alone. */
uint32_t narwhal_ui_draw_list_text_clip(uint64_t handle, uint32_t font, uint32_t enabled,
                                        double x0, double y0, double x1, double y1);
/* ABI 4: world-space TRIS (lines 0) or LINES (1) projected like the application's
 * control-point shader: `persmat` 16 floats column-major, `count` vertices of 6 floats
 * (x, y, z, pixel offset x, y, dash phase); dash/gap 0 draws solid. */
uint32_t narwhal_ui_draw_list_projected(uint64_t handle, uint32_t lines, const float *persmat,
                                        const float *vertices, size_t count, double r,
                                        double g, double b, double a, double dash, double gap);
/* ABI 4: line width in pixels (0 < width <= 64) for the lines that follow. */
uint32_t narwhal_ui_draw_list_line_width(uint64_t handle, double width);
uint32_t narwhal_ui_draw_list_finish(uint64_t handle, uint8_t *out, size_t capacity,
    size_t *out_len);
uint32_t narwhal_ui_draw_list_discard(uint64_t handle);
uint32_t narwhal_ui_draw_list_validate(const uint8_t *bytes, size_t len);

/* Completion popup layout ABI 1 (#212): bounded completion popup layout and
 * immutable revisioned draw/hit-test snapshots. Host text measurements remain
 * explicit caller-supplied label widths until font-metric qualification (#213 / S11).
 * EntryInput=16 bytes, Request=128 bytes, Reply=168 bytes, Item=80 bytes, Hit=56 bytes.
 * apply op: 0=create+publish (handle==0), 1=publish (handle!=0), 2=destroy.
 * Status: 0 OK, 1 bad descriptor/pointer/size/aliasing/argument, 2 stale handle/revision,
 * 3 bound/range, 4 poisoned registry. */
typedef struct NarwhalCompletionEntryInput {
    double label_width;
    uint32_t flags, reserved;
} NarwhalCompletionEntryInput;
typedef struct NarwhalCompletionRequest {
    uint32_t op, flags;
    double anchor_x, anchor_y, bounds_x, bounds_y, bounds_width, bounds_height;
    double scale, line_h, pad_x, pad_y, min_width, max_width;
    uint64_t max_rows, scroll_offset;
    int64_t highlighted_index;
} NarwhalCompletionRequest;
typedef struct NarwhalCompletionReply {
    uint64_t handle, revision, item_count, max_rows_fit, visible_rows;
    uint64_t scroll_offset, max_scroll;
    int64_t highlighted_index;
    double popup_rect[4], clip_rect[4];
    double effective_width, effective_line_h, effective_scale;
    double effective_pad_x, effective_pad_y;
} NarwhalCompletionReply;
typedef struct NarwhalCompletionDrawItem {
    uint32_t kind, flags;
    int64_t index;
    double rect[4], unclipped_rect[4];
} NarwhalCompletionDrawItem;
typedef struct NarwhalCompletionHitResult {
    uint32_t kind, flags;
    int64_t index;
    uint64_t item_index;
    double rect[4];
} NarwhalCompletionHitResult;
uint32_t narwhal_ui_completion_abi(void);
uint32_t narwhal_ui_completion_apply(uint64_t handle,
    const NarwhalCompletionRequest *request, size_t request_bytes,
    const NarwhalCompletionEntryInput *entries, size_t entry_count,
    NarwhalCompletionReply *output, size_t output_bytes);
uint32_t narwhal_ui_completion_read(uint64_t handle, uint64_t revision,
    size_t start, NarwhalCompletionDrawItem *output, size_t capacity, size_t *total);
uint32_t narwhal_ui_completion_hit(uint64_t handle, uint64_t revision,
    double x, double y, NarwhalCompletionHitResult *output, size_t output_bytes);
/* One arrow-key highlight step of `delta` rows from entry `from_index` over the drawn
 * rows of that snapshot revision: dividers are skipped, either end stops (no wrap). */
uint32_t narwhal_ui_completion_step(uint64_t handle, uint64_t revision,
    int64_t from_index, int64_t delta, int64_t *output);

/* Theme / scale / DPI / colour ABI 1 (#386): interface scale, DPI view scale,
 * IEC 61966-2-1 sRGB/linear colour conversion, design token palettes, and
 * Blender widget/space theme field maps.
 * Status: 0 OK, 1 bad argument/pointer/alignment/overlap, 3 buffer too short or bound. */
uint32_t narwhal_ui_theme_abi(void);
uint32_t narwhal_ui_scale_compute(uint32_t op, double a, double b, double c,
    int64_t i_arg, double *out_value, uint32_t *out_flag);
uint32_t narwhal_ui_color_convert(uint32_t op, double r, double g, double b,
    double alpha, double *out_rgba, size_t out_len);
uint32_t narwhal_ui_theme_query(uint32_t op, const uint8_t *input, size_t input_len,
    uint8_t *output, size_t output_capacity, size_t *output_needed);

/* Keymap & shortcut-competition policy ABI 1 (#366).
 * ItemDesc=48 bytes (string fields are (offset, len) byte spans into `strings`),
 * SuppressMatch=8 bytes. Status: 0 OK, 1 invalid/overlap/UTF-8/flags, 3 short buffer. */
typedef struct NarwhalKeymapItemDesc {
    uint32_t keymap_off, keymap_len;
    uint32_t idname_off, idname_len;
    uint32_t map_type_off, map_type_len;
    uint32_t key_type_off, key_type_len;
    uint32_t value_off, value_len;
    uint32_t mods, reserved;
} NarwhalKeymapItemDesc;
typedef struct NarwhalKeymapSuppressMatch {
    uint32_t index, reason;
} NarwhalKeymapSuppressMatch;
uint32_t narwhal_ui_keymap_policy_abi(void);
uint32_t narwhal_ui_keymap_policy_eval_v1(
    const NarwhalKeymapItemDesc *items, size_t item_count,
    const uint8_t *strings, size_t strings_len,
    NarwhalKeymapSuppressMatch *out_matches, size_t out_capacity,
    size_t *out_count);
uint32_t narwhal_ui_keymap_policy_tables_v1(
    uint8_t *out_json, size_t out_capacity, size_t *out_len);

/* Curve Pass ABI 1 (#387): viewport curve-pass fold/dirty policy and zoom
 * re-tessellation scheduler with injected clock. Buffers are caller-owned,
 * valid, aligned, and pairwise non-overlapping. Status 0 OK, 1 ERR_ARG,
 * 2 ERR_HANDLE, 3 ERR_SHORT (writes needed bytes to *required, no mutation),
 * 4 ERR_POISON. */
uint32_t narwhal_ui_curve_pass_abi(void);
uint32_t narwhal_ui_curve_pass_create(uint64_t *handle_out);
uint32_t narwhal_ui_curve_pass_destroy(uint64_t handle);
uint32_t narwhal_ui_curve_pass_call(uint64_t handle, uint32_t op,
    const uint8_t *input, size_t input_len, uint8_t *output, size_t capacity,
    size_t *required);

/* Library Panel ABI 1 (#388): Library dock panel event routing, hover animation,
 * drag-to-insert ghost geometry, menu construction, form flow, and draw layout.
 * Buffers are caller-owned, valid, aligned, and pairwise non-overlapping.
 * Status 0 OK, 1 ERR_ARG, 2 ERR_HANDLE, 3 ERR_SHORT (writes needed bytes to
 * *required, no mutation), 4 ERR_POISON. */
uint32_t narwhal_ui_library_panel_abi(void);
uint32_t narwhal_ui_library_panel_create(uint64_t *handle_out);
uint32_t narwhal_ui_library_panel_destroy(uint64_t handle);
uint32_t narwhal_ui_library_panel_call(uint64_t handle, uint32_t op,
    const uint8_t *input, size_t input_len, uint8_t *output, size_t capacity,
    size_t *required);
/* AI Panel ABI 1 (#378): review-keyboard reachability, transcript scroll/focus,
 * click routing, panel chrome/anchor geometry, and transcript bubble layout.
 * Buffers are caller-owned, aligned, and pairwise non-overlapping.
 * Status 0 OK, 1 invalid/size/overlap/non-finite/bound, 3 output too short. */
typedef struct NarwhalAiReviewEventReq {
    uint32_t has_pending, drawn_matches_pending, review_fits, current_focus;
    uint32_t drawn_focus, composer_focused, event_key, event_value;
    uint32_t is_repeat, inside_transcript;
} NarwhalAiReviewEventReq;
typedef struct NarwhalAiReviewEventReply {
    uint32_t handled, redraw, next_focus, clear_composer_focus;
    uint32_t clear_chat_focus, decision;
} NarwhalAiReviewEventReply;
typedef struct NarwhalAiTranscriptEventReq {
    uint32_t op, panel_open, has_layout, inside_transcript;
    uint32_t chat_focus, event_key, event_value, reserved;
    double chat_offset, content_height, viewport_height, scale;
} NarwhalAiTranscriptEventReq;
typedef struct NarwhalAiTranscriptEventReply {
    uint32_t handled, redraw, next_chat_focus, composer_focus_op;
    double next_chat_offset;
} NarwhalAiTranscriptEventReply;
typedef struct NarwhalAiPanelClickReq {
    double x, y;
    double transcript_rect[4], approve_rect[4], reject_rect[4], input_rect[4];
    double send_rect[4], new_rect[4], settings_rect[4], mode_toggle_rect[4];
    uint32_t has_action_pending, has_approve_rect, has_reject_rect, is_sending;
    uint32_t composer_focused, has_external_hit, external_hit_action, reserved;
} NarwhalAiPanelClickReq;
typedef struct NarwhalAiPanelClickReply {
    uint32_t action, next_chat_focus, update_chat_focus;
    uint32_t clear_composer_focus, redraw, reserved;
} NarwhalAiPanelClickReply;
typedef struct NarwhalAiPanelChromeReq {
    double scale;
    double title_rect[4], mode_rect[4], connection_rect[4], input_rect[4], status_rect[4];
    double transcript_width, region_x, region_y;
    double settings_rect[4];
    double window_w, window_h, fallback_dx, fallback_dy;
    uint32_t has_settings_rect, building, has_error, ai_status, has_action_pending, reserved;
} NarwhalAiPanelChromeReq;
typedef struct NarwhalAiPanelChromeReply {
    double heading_width, switch_left, switch_cy, thumb_x;
    double connection_dot_x, connection_dot_y, connection_text_x, connection_text_w;
    double settings_anchor_x, settings_anchor_y;
    double chat_text_width_normal, chat_text_width_status;
    uint32_t title_visible, mode_visible, connection_visible, input_visible;
    uint32_t send_is_cancel, status_text_key, status_max_lines, reserved;
} NarwhalAiPanelChromeReply;
typedef struct NarwhalAiTranscriptItemInDesc {
    uint32_t role, line_count;
    double max_line_width;
} NarwhalAiTranscriptItemInDesc;
typedef struct NarwhalAiTranscriptItemOutDesc {
    uint32_t role, reserved;
    double left, top, width, bubble[4], padding, line_h;
} NarwhalAiTranscriptItemOutDesc;
typedef struct NarwhalAiTranscriptBoxItemDesc {
    uint64_t msg_id;
    double top, bubble[4];
} NarwhalAiTranscriptBoxItemDesc;
typedef struct NarwhalAiTranscriptViewReq {
    double content_height, rect[4], offset, scale;
} NarwhalAiTranscriptViewReq;
typedef struct NarwhalAiVisibleItemDesc {
    uint32_t index, reserved;
    double screen_bubble[4], screen_top;
} NarwhalAiVisibleItemDesc;
typedef struct NarwhalAiScrollbarThumbDesc {
    uint32_t visible, reserved;
    double rect[4];
} NarwhalAiScrollbarThumbDesc;
typedef struct NarwhalAiAnchoredOffsetReq {
    double old_height, old_rect[4], new_height, new_rect[4], offset;
} NarwhalAiAnchoredOffsetReq;
uint32_t narwhal_ui_ai_panel_abi(void);
uint32_t narwhal_ui_ai_panel_tables_v1(
    uint8_t *out_json, size_t out_capacity, size_t *out_len);
uint32_t narwhal_ui_ai_panel_review_event_v1(
    const NarwhalAiReviewEventReq *req, size_t req_size,
    NarwhalAiReviewEventReply *out, size_t out_size);
uint32_t narwhal_ui_ai_panel_transcript_event_v1(
    const NarwhalAiTranscriptEventReq *req, size_t req_size,
    NarwhalAiTranscriptEventReply *out, size_t out_size);
uint32_t narwhal_ui_ai_panel_click_v1(
    const NarwhalAiPanelClickReq *req, size_t req_size,
    NarwhalAiPanelClickReply *out, size_t out_size);
uint32_t narwhal_ui_ai_panel_chrome_v1(
    const NarwhalAiPanelChromeReq *req, size_t req_size,
    NarwhalAiPanelChromeReply *out, size_t out_size);
uint32_t narwhal_ui_ai_panel_transcript_layout_v1(
    double width, double scale,
    const NarwhalAiTranscriptItemInDesc *items, size_t item_count,
    NarwhalAiTranscriptItemOutDesc *out_items, size_t out_capacity,
    size_t *out_count, double *out_height);
uint32_t narwhal_ui_ai_panel_transcript_view_v1(
    const NarwhalAiTranscriptViewReq *req, size_t req_size,
    const NarwhalAiTranscriptBoxItemDesc *items, size_t item_count,
    NarwhalAiVisibleItemDesc *out_visible, size_t out_capacity,
    size_t *out_count, double *out_offset, NarwhalAiScrollbarThumbDesc *out_thumb);
uint32_t narwhal_ui_ai_panel_anchored_offset_v1(
    const NarwhalAiAnchoredOffsetReq *req, size_t req_size,
    const NarwhalAiTranscriptBoxItemDesc *old_items, size_t old_count,
    const NarwhalAiTranscriptBoxItemDesc *new_items, size_t new_count,
    double *out_offset);
/* Grid Render ABI 1 (#477): CPlane analytic grid parameter validation and
 * uniform computation. Input=40 bytes, Params=32 bytes on 64-bit targets.
 * flags: bit 0=show_grid, bit 1=show_axes; other bits and reserved must be 0.
 * Buffers must be non-null, aligned, and pairwise non-overlapping.
 * Status: 0 OK (*out_visible=1 drawable, 0 hidden/non-positive spacing),
 * 1 ERR_ARG, 2 ERR_LINE_WIDTH, 3 ERR_RANGE. Zero writes on error. */
typedef struct NarwhalGridRenderInput {
    double spacing;
    int64_t line_count;
    int64_t major_every;
    double line_width;
    uint32_t flags, reserved;
} NarwhalGridRenderInput;
typedef struct NarwhalGridRenderParams {
    double spacing, line_count, major_every, line_width;
} NarwhalGridRenderParams;
uint32_t narwhal_ui_grid_render_abi(void);
uint32_t narwhal_ui_grid_render_parameters(
    const NarwhalGridRenderInput *input, size_t input_bytes,
    NarwhalGridRenderParams *output, size_t output_bytes,
    uint32_t *out_visible);

/* Left tool palette layout (sidebar-layout ABI 1): JSON request -> JSON reply,
 * two-call sizing like narwhal_ui_content_read. Status 0 ok, 1 bad pointer,
 * 2 malformed request, 3 size limit. */
uint32_t narwhal_ui_sidebar_layout_abi(void);
uint32_t narwhal_ui_sidebar_layout_query(
    uint32_t op, const uint8_t *input, size_t input_len,
    uint8_t *output, size_t capacity, size_t *required);
/* Status-bar ABI 1 (#370): stateless UTF-8 JSON evaluation for pane model,
 * coordinate/compact formatting, cell layout, layer resolution, and click/
 * right-click/context-menu/unit/tolerance decisions. Buffers are caller-owned,
 * valid, and non-overlapping (overlap rejected with status 1 before any read/write).
 * Status: 0 OK, 1 bad descriptor/pointer/alignment/overlap/op, 2 schema, 3 short/bound. */
uint32_t narwhal_ui_statusbar_abi(void);
uint32_t narwhal_ui_statusbar_eval(uint32_t op, const uint8_t *input,
    size_t input_len, uint8_t *output, size_t capacity, size_t *required);
/* Viewport navigation & view math ABI 1 (#367):
 * NavActionReply=16 bytes, RmbStepRequest=64 bytes, RmbStepReply=24 bytes,
 * ViewMathRequest=88 bytes, ViewMathReply=24 bytes.
 * Status: 0 OK, 1 bad descriptor/pointer/alignment/size/aliasing/argument, 3 short/bound. */
typedef struct NarwhalNavActionReply {
    uint32_t action, blender_op, implemented, reserved;
} NarwhalNavActionReply;
typedef struct NarwhalRmbStepRequest {
    uint32_t op, flags;
    int64_t delay_ms_int;
    double a, b, c, d, e, f;
} NarwhalRmbStepRequest;
typedef struct NarwhalRmbStepReply {
    uint32_t outcome, valid;
    int64_t delay_ms_int;
    double moved_px;
} NarwhalRmbStepReply;
typedef struct NarwhalViewMathRequest {
    uint32_t op, flags;
    double v[10];
} NarwhalViewMathRequest;
typedef struct NarwhalViewMathReply {
    uint32_t code, flag;
    double out0, out1;
} NarwhalViewMathReply;
uint32_t narwhal_ui_nav_abi(void);
uint32_t narwhal_ui_nav_map(uint32_t op, uint32_t arg0, uint32_t mods,
    NarwhalNavActionReply *output, size_t output_bytes);
uint32_t narwhal_ui_nav_rmb_step(const NarwhalRmbStepRequest *request, size_t request_bytes,
    NarwhalRmbStepReply *output, size_t output_bytes);
uint32_t narwhal_ui_nav_is_competitor(const uint8_t *keymap, size_t keymap_len,
    const uint8_t *idname, size_t idname_len, uint32_t *output);
uint32_t narwhal_ui_nav_mmb_message(const uint8_t *mode, size_t mode_len,
    uint8_t *out_buf, size_t out_cap, size_t *out_len);
uint32_t narwhal_ui_nav_tables(uint8_t *out_buf, size_t out_cap, size_t *out_len);
uint32_t narwhal_ui_view_math(const NarwhalViewMathRequest *request, size_t request_bytes,
    NarwhalViewMathReply *output, size_t output_bytes);
uint32_t narwhal_ui_view_scene_extent(double grid_extent, const double *mins,
    const double *maxs, size_t box_count, double *out_center, double *out_radius);
/* Toolbar tab-row, scroll-layout & button presentation ABI 1 (#371).
 * CellInput=40 bytes, Cell=72 bytes, Hit=80 bytes, Request=128 bytes, Reply=136 bytes.
 * apply op: 0=create category scroll, 1=publish category scroll,
 * 2=create context scroll, 3=publish context scroll, 4=create tab row,
 * 5=create category boxes, 6=create scroll cells, 7=destroy.
 * hit flags: 1=tab-row vertical strip hit, 2=check flyout corner on full cell.
 * query op: 0=bounded_scroll_offset, 1=context_grid, 2=scroll_indicator,
 * 3=category_icon, 4=macro_lines_from_steps, 5=button_hover_text,
 * 6=activation_plan, 7=tab_meta, 8=coverage.
 * Status: 0 OK, 1 bad descriptor/pointer/size/aliasing/argument,
 * 2 stale handle/revision/schema, 3 bound/short capacity, 4 poisoned/content error. */
typedef struct NarwhalToolbarCellInput {
    uint64_t index;
    double rect[4];
} NarwhalToolbarCellInput;
typedef struct NarwhalToolbarCell {
    uint64_t index;
    double rect[4], hit_rect[4];
} NarwhalToolbarCell;
typedef struct NarwhalToolbarHit {
    uint32_t kind, reserved;
    int64_t index;
    double rect[4], hit_rect[4];
} NarwhalToolbarHit;
typedef struct NarwhalToolbarRequest {
    uint32_t op, flags;
    uint64_t count, columns;
    double viewport[4];
    double offset, x_offset, item_size, gap, pad, width, x0, row_top, row_h;
} NarwhalToolbarRequest;
typedef struct NarwhalToolbarReply {
    uint64_t handle, revision, cell_count, total, hidden;
    double offset, max_offset, content_extent;
    double x_offset, max_x_offset, content_width;
    double viewport[4];
    double row_top, row_h;
} NarwhalToolbarReply;
uint32_t narwhal_ui_toolbar_abi(void);
uint32_t narwhal_ui_toolbar_apply(uint64_t handle,
    const NarwhalToolbarRequest *request, size_t request_bytes,
    const double *widths, size_t width_count,
    const NarwhalToolbarCellInput *cells, size_t cell_count,
    NarwhalToolbarReply *output, size_t output_bytes);
uint32_t narwhal_ui_toolbar_read(uint64_t handle, uint64_t revision,
    size_t start, NarwhalToolbarCell *output, size_t capacity, size_t *total);
uint32_t narwhal_ui_toolbar_hit(uint64_t handle, uint64_t revision,
    double x, double y, uint32_t flags, double pad, double mark, double hot,
    NarwhalToolbarHit *output, size_t output_bytes);
uint32_t narwhal_ui_toolbar_query(uint32_t op, const uint8_t *input,
    size_t input_len, uint8_t *output, size_t capacity, size_t *required);
/* View Cube ABI 1 (#1097): projected navigation-cube face polygons, 3x3 cell
 * hit testing, the target view quaternion and the panel's complete draw list.
 * `quat` is (w, x, y, z); `box` is (x0, y0, size) in region pixels. The pure
 * projection/hit calls allocate nothing; `draw` returns NWDL bytes authored in
 * Rust (see narwhal_ui_draw_list_*). Face=88, Hit=112, Colors=128,
 * DrawInput=224 bytes. Status: 0 OK, 1 invalid argument/pointer, 3 output too
 * short (writes the required count/bytes, no output). A hit miss is status 0
 * with hit->face = 0xFFFFFFFF. The View-options switch defaults to off: when
 * off, draw still returns a valid but empty list. */
typedef struct NarwhalViewCubeFace {
    uint32_t face, visible, reserved[2];
    double polygon[4][2], depth;
} NarwhalViewCubeFace;
typedef struct NarwhalViewCubeHit {
    uint32_t face, cell_u, cell_v, axis;
    double quat[4], polygon[4][2];
} NarwhalViewCubeHit;
typedef struct NarwhalViewCubeColors {
    double face_fill[4], edge[4], text[4], hover[4];
} NarwhalViewCubeColors;
typedef struct NarwhalViewCubeDrawInput {
    double quat[4], box_[3];
    uint32_t region[2], hover[3], font_id;
    double font_size;
    NarwhalViewCubeColors colors;
    uint32_t reserved[2];
} NarwhalViewCubeDrawInput;
uint32_t narwhal_ui_view_cube_abi(void);
uint32_t narwhal_ui_view_cube_layout(const double quat[4], const double box[3],
    NarwhalViewCubeFace *faces, size_t capacity, size_t *count);
uint32_t narwhal_ui_view_cube_hit(const double quat[4], const double box[3],
    double x, double y, NarwhalViewCubeHit *output, size_t output_bytes);
uint32_t narwhal_ui_view_cube_draw(const NarwhalViewCubeDrawInput *input,
    size_t input_bytes, uint8_t *out, size_t out_bytes, size_t *needed);
uint32_t narwhal_ui_view_cube_enabled(void);
uint32_t narwhal_ui_view_cube_set_enabled(uint32_t value);
/* View Gizmo ABI 1 (#1307): additive alongside View Cube ABI 1. Axis orientation
 * gizmo endpoint projection, depth-resolved endpoint hit testing, target view
 * quaternion and complete draw list. `quat` is (w, x, y, z); `box` is
 * (x0, y0, size) in region pixels. Endpoint axis codes 0..5 are
 * +X,-X,+Y,-Y,+Z,-Z, back to front by depth. Hit output includes the
 * hover-inside flag and target quaternion. The pure projection/hit calls
 * allocate nothing; `draw` returns NWDL bytes authored in Rust (see
 * narwhal_ui_draw_list_*). Endpoint=40, Hit=80, Colors=192, DrawInput=280 bytes.
 * Status: 0 OK, 1 invalid argument/pointer, 3 output too short (writes the
 * required count/bytes, no output). A hit miss is status 0 with axis=0xFFFFFFFF.
 * The gizmo's independent View-options switch defaults to off: while off layout
 * writes count=0, hit fails closed (axis=0xFFFFFFFF, inside=0) and draw returns
 * a valid empty list. */
typedef struct NarwhalViewGizmoEndpoint {
    uint32_t axis, reserved;
    double center[2], radius, depth;
} NarwhalViewGizmoEndpoint;
typedef struct NarwhalViewGizmoHit {
    uint32_t axis, inside, reserved[2];
    double quat[4], center[2], radius, depth;
} NarwhalViewGizmoHit;
typedef struct NarwhalViewGizmoColors {
    double axis_x[4], axis_y[4], axis_z[4], backdrop[4], text[4], hover[4];
} NarwhalViewGizmoColors;
typedef struct NarwhalViewGizmoDrawInput {
    double quat[4], box_[3];
    uint32_t region[2], hover_axis, pointer_inside, font_id, reserved;
    double font_size;
    NarwhalViewGizmoColors colors;
} NarwhalViewGizmoDrawInput;
uint32_t narwhal_ui_view_gizmo_abi(void);
uint32_t narwhal_ui_view_gizmo_layout(const double quat[4], const double box[3],
    NarwhalViewGizmoEndpoint *endpoints, size_t capacity, size_t *count);
uint32_t narwhal_ui_view_gizmo_hit(const double quat[4], const double box[3],
    double x, double y, NarwhalViewGizmoHit *output, size_t output_bytes);
uint32_t narwhal_ui_view_gizmo_draw(const NarwhalViewGizmoDrawInput *input,
    size_t input_bytes, uint8_t *out, size_t out_bytes, size_t *needed);
uint32_t narwhal_ui_view_gizmo_enabled(void);
uint32_t narwhal_ui_view_gizmo_set_enabled(uint32_t value);
/* Viewport chrome geometry ABI 1 (#369, #212): immutable revisioned draw/hit
 * snapshots for title chip, title arrow, corner button, tab strip & wheel
 * cycling, and Osnap panel rows.
 * TabInput=32, OsnapInput=40, Request=272, Reply=496, Item=80, Hit=56 bytes.
 * apply op: 0=create+publish (handle==0), 1=publish (handle!=0), 2=destroy.
 * Status: 0 OK, 1 bad descriptor/pointer/alignment/size/aliasing/argument,
 * 2 stale handle/revision, 3 bound/range, 4 poisoned registry. */
typedef struct NarwhalViewportChromeTabInput {
    double text_width, explicit_x0, explicit_x1;
    uint32_t flags, reserved;
} NarwhalViewportChromeTabInput;
typedef struct NarwhalViewportChromeOsnapInput {
    double explicit_rect[4];
    uint32_t flags, reserved;
} NarwhalViewportChromeOsnapInput;
typedef struct NarwhalViewportChromeRequest {
    uint32_t op, flags;
    double region_w, region_h, text_w, text_h, label_pad, chip_pad_x, chip_pad_y;
    double arrow_w, arrow_half, arrow_h, corner_size, corner_inset;
    double explicit_title_rect[4], explicit_corner_rect[4];
    double tab_strip_x0, tab_strip_y, tab_h, tab_pad_x, tab_gap;
    double osnap_x0, osnap_y_bottom, osnap_width, osnap_row_h, osnap_title_h;
    double osnap_pad, osnap_box;
    uint64_t osnap_row_count_override;
} NarwhalViewportChromeRequest;
typedef struct NarwhalViewportChromeReply {
    uint64_t handle, revision, item_count, tab_count, osnap_row_count;
    uint32_t corner_glyph_count, present_mask;
    double baseline_y, title_rect[4], arrow_rect[4], menu_rect[4];
    double arrow_triangle[3][2], corner_rect[4], corner_glyph_segments[6][4];
    double osnap_panel_rect[4], osnap_header_rect[4], osnap_total_height;
} NarwhalViewportChromeReply;
typedef struct NarwhalViewportChromeItem {
    uint32_t kind, flags;
    int64_t index;
    double rect[4], aux_rect[4];
} NarwhalViewportChromeItem;
typedef struct NarwhalViewportChromeHit {
    uint32_t kind, flags;
    int64_t index;
    uint64_t item_index;
    double rect[4];
} NarwhalViewportChromeHit;
uint32_t narwhal_ui_viewport_chrome_abi(void);
uint32_t narwhal_ui_viewport_chrome_apply(uint64_t handle,
    const NarwhalViewportChromeRequest *request, size_t request_bytes,
    const NarwhalViewportChromeTabInput *tabs, size_t tab_count,
    const NarwhalViewportChromeOsnapInput *osnap_rows, size_t osnap_count,
    NarwhalViewportChromeReply *output, size_t output_bytes);
uint32_t narwhal_ui_viewport_chrome_read(uint64_t handle, uint64_t revision,
    size_t start, NarwhalViewportChromeItem *output, size_t capacity, size_t *total);
uint32_t narwhal_ui_viewport_chrome_hit(uint64_t handle, uint64_t revision,
    uint32_t target_mask, double x, double y,
    NarwhalViewportChromeHit *output, size_t output_bytes);
uint32_t narwhal_ui_viewport_chrome_cycle_tab(uint64_t handle, uint64_t revision,
    int64_t current_index, int64_t delta, int64_t *out_index);
/* Object Properties ABI 1 (#524): stateless validation, capability lookup,
 * and multi-selection aggregation over UTF-8 JSON buffers. Buffers are
 * caller-owned, valid, aligned, and pairwise non-overlapping. Status 0 OK,
 * 1 invalid argument/pointer/overlap/UTF-8/JSON/op, 3 output too short
 * (writes required byte count to *out_len). */
uint32_t narwhal_ui_object_properties_abi(void);
uint32_t narwhal_ui_object_properties_call(uint32_t op,
    const uint8_t *input, size_t input_len, uint8_t *out_json,
    size_t out_capacity, size_t *out_len);
/* Grid Settings ABI 1 (#521): Document Properties > Grid validation,
 * serialization, application planning, and per-viewport settings store.
 * Buffers are caller-owned, valid, aligned, and pairwise non-overlapping.
 * Status 0 OK, 1 ERR_ARG, 2 ERR_HANDLE, 3 ERR_SHORT (writes needed bytes to
 * *required, no mutation), 4 ERR_POISON. */
uint32_t narwhal_ui_grid_settings_abi(void);
uint32_t narwhal_ui_grid_settings_create(uint64_t *handle_out);
uint32_t narwhal_ui_grid_settings_destroy(uint64_t handle);
uint32_t narwhal_ui_grid_settings_call(uint64_t handle, uint32_t op,
    const uint8_t *input, size_t input_len, uint8_t *output, size_t capacity,
    size_t *required);
/* Orbit Pivot ABI 1 (#512): Gumball orbit-pivot selection policy and turntable
 * orbit step math. Pure: no registry or allocation. Status 0 OK, 1 ERR_ARG
 * (nothing written). */
typedef struct {
    uint8_t rotate_around_gumball;
    uint8_t gumball_visible;
    uint8_t _pad[6];
    double gumball_origin[3];
    double view_location[3];
} NarwhalOrbitPivotResolveInput;

typedef struct {
    uint8_t use_gumball_pivot;
    uint8_t _pad[7];
    double pivot[3];
} NarwhalOrbitPivotResolveOutput;

typedef struct {
    double view_location[3];
    double view_rotation_wxyz[4];
    double pivot[3];
    double dx_px;
    double dy_px;
    double sensitivity;
} NarwhalOrbitPivotStepInput;

typedef struct {
    double view_location[3];
    double view_rotation_wxyz[4];
} NarwhalOrbitPivotStepOutput;

uint32_t narwhal_ui_orbit_pivot_abi(void);
uint32_t narwhal_ui_orbit_pivot_resolve(
    const NarwhalOrbitPivotResolveInput *input, size_t input_bytes,
    NarwhalOrbitPivotResolveOutput *output, size_t output_bytes);
uint32_t narwhal_ui_orbit_pivot_step(
    const NarwhalOrbitPivotStepInput *input, size_t input_bytes,
    NarwhalOrbitPivotStepOutput *output, size_t output_bytes);
/* Curve Rebuild Popup ABI 1 (#376): curve Rebuild popup model, layout, hit-testing,
 * focus ring, and input state machine. Buffers are caller-owned, valid, aligned, and
 * pairwise non-overlapping. Status: 0 OK, 1 ERR_ARG, 2 ERR_HANDLE, 3 ERR_SHORT
 * (writes needed bytes to *required_out, no mutation), 4 ERR_POISON. */
typedef uint32_t (*NarwhalRebuildPopupMeasureFn)(
    const uint8_t *text_ptr, size_t text_len, double size_px, void *ctx, double *width_out);
uint32_t narwhal_ui_rebuild_popup_abi(void);
uint32_t narwhal_ui_rebuild_popup_create(
    const uint8_t *input, size_t input_len, uint64_t *handle_out);
uint32_t narwhal_ui_rebuild_popup_destroy(uint64_t handle);
uint32_t narwhal_ui_rebuild_popup_call(uint64_t handle, uint32_t op,
    const uint8_t *input, size_t input_len,
    NarwhalRebuildPopupMeasureFn measure_cb, void *measure_ctx,
    uint8_t *output, size_t capacity, size_t *required_out);
/* Bug Report Panel ABI 1 (#363): panel layout, hit testing, chip packing,
 * interaction transitions, report numbering, Markdown formatting, and GitHub URLs.
 * Struct sizes on 64-bit targets: Layout=320, State=32, Action=64, ChipPlacement=24.
 * Status: 0 OK, 1 invalid/null/unaligned/overlap/UTF-8/flags/bound,
 * 3 short output buffer (*out_count / *out_len receives required size; no writes). */
typedef struct NarwhalReportPanelLayout {
    double title[4], category[4], box_rect[4];
    double checks[5][4];
    double submit[4], status[4];
} NarwhalReportPanelLayout;
typedef struct NarwhalReportPanelState {
    uint32_t focus, flags;
    int64_t scroll;
    double goal_x;
    uint64_t reserved;
} NarwhalReportPanelState;
typedef struct NarwhalReportPanelAction {
    uint32_t code, detail, editor_op, flags;
    int64_t result_i64, view_rows;
    double view_line_h, view_x0, view_top, view_width;
} NarwhalReportPanelAction;
typedef struct NarwhalReportChipPlacement {
    uint32_t row, index;
    double x, width;
} NarwhalReportChipPlacement;
uint32_t narwhal_ui_report_panel_abi(void);
uint32_t narwhal_ui_report_panel_layout_v1(double x0, double y0, double x1,
    double y1, double scale, NarwhalReportPanelLayout *out_layout,
    size_t layout_bytes);
uint32_t narwhal_ui_report_panel_interact_v1(uint32_t op,
    const NarwhalReportPanelLayout *layout, size_t layout_bytes,
    NarwhalReportPanelState *state, size_t state_bytes,
    double x, double y, uint32_t flags, int64_t arg0, int64_t arg1,
    NarwhalReportPanelAction *out_action, size_t action_bytes);
uint32_t narwhal_ui_report_panel_chip_rows_v1(double width, double gap,
    double label_pad, const double *label_widths, size_t label_count,
    NarwhalReportChipPlacement *out_chips, size_t out_capacity,
    size_t *out_count);
uint32_t narwhal_ui_report_panel_text_op_v1(uint32_t op,
    const uint8_t *input_utf8, size_t input_len,
    uint8_t *out_utf8, size_t out_capacity, size_t *out_len);
/* Snap Marker ABI 1 (#822): pane-local physical-pixel cursor snap marker outline
 * (4 open-box segments / 8 ordered endpoints, zero filled triangles) and label
 * placement (x + h + 4, y + h - 2). Input=152 bytes, Output=248 bytes on 64-bit.
 * flags: bit 0=has_snap_pane, bit 1=has_projected_xy; other bits and reserved must be 0.
 * Writable outputs must not overlap each other or any input buffer.
 * Status: 0 OK (visible=0 for pane mismatch or projection miss, not an error),
 * 1 ERR_ARG (zero writes), 3 ERR_SHORT (writes *out_label_needed only; output and
 * out_label untouched), 4 ERR_OVERFLOW (zero writes). */
typedef struct NarwhalSnapMarkerInput {
    int64_t pane_x, pane_y;
    int64_t snap_pane_x, snap_pane_y;
    double projected_x, projected_y;
    double half_size;
    double outline_color[4];
    double label_color[4];
    double label_font_size;
    uint64_t revision;
    uint32_t label_font_id;
    uint32_t flags;
    uint32_t reserved[2];
} NarwhalSnapMarkerInput;
typedef struct NarwhalSnapMarkerOutput {
    uint64_t revision;
    uint32_t visible;
    uint32_t endpoint_count;
    uint32_t has_label;
    uint32_t label_font_id;
    double endpoints[16];
    double label_baseline[2];
    double outline_color[4];
    double label_color[4];
    double label_font_size;
    uint64_t label_len;
} NarwhalSnapMarkerOutput;
uint32_t narwhal_ui_snap_marker_abi(void);
uint32_t narwhal_ui_snap_marker_build(
    const NarwhalSnapMarkerInput *input, size_t input_bytes,
    const uint8_t *label_utf8, size_t label_len,
    NarwhalSnapMarkerOutput *output, size_t output_bytes,
    uint8_t *out_label, size_t out_label_capacity,
    size_t *out_label_needed);
/* Picture Ghost Placement ABI 1 (#823): world-space Picture preview quad
 * corners, two-triangle indices/vertices/UVs, and 8-endpoint outline.
 * Input=88 bytes, Snapshot=584 bytes on 64-bit targets.
 * flags: bit 0=has_preview, bit 1=texture_available; other bits & reserved=0.
 * texture_status: 0=not_applicable (empty), 1=available, 2=unavailable.
 * Buffers must be non-null, aligned, and non-overlapping.
 * Status: 0 OK, 1 ERR_ARG, 2 ERR_NONFINITE, 3 ERR_CAPACITY (output too short).
 * Zero writes to output on any error. */
typedef struct NarwhalPictureGhostInput {
    double origin[3];
    double u[3];
    double v[3];
    uint64_t revision;
    uint32_t flags, reserved;
} NarwhalPictureGhostInput;
typedef struct NarwhalPictureGhostSnapshot {
    uint64_t revision;
    uint32_t has_preview, texture_status;
    uint32_t corner_count, triangle_index_count;
    uint32_t triangle_vertex_count, outline_endpoint_count;
    uint32_t triangle_indices[6];
    double corners[4][3];
    double triangle_vertices[6][3];
    double triangle_uvs[6][2];
    double outline_endpoints[8][3];
} NarwhalPictureGhostSnapshot;
uint32_t narwhal_ui_picture_ghost_abi(void);
uint32_t narwhal_ui_picture_ghost_layout(
    const NarwhalPictureGhostInput *input, size_t input_bytes,
    NarwhalPictureGhostSnapshot *output, size_t output_bytes);
/* Preview Pass ABI 1 (#824): ordered world-space stroke geometry (E, D, S) and
 * layer-colour decision. ColorInput=64 bytes, PolylineSpan=16 bytes,
 * StrokeOut=56 bytes on 64-bit targets. All buffers are caller-owned, aligned,
 * and pairwise non-overlapping.
 * Status: 0 OK, 1 ERR_ARG (zero writes), 3 ERR_SHORT (when output capacity is
 * too small, writes needed counts to *out_stroke_count and *out_endpoint_count,
 * and leaves out_strokes/out_endpoints untouched). */
typedef struct NarwhalPreviewColorInput {
    double theme_wire[3];
    double operation_color[4];
    uint8_t layer_rgb[3];
    uint8_t has_layer_rgb;
    uint32_t reserved;
} NarwhalPreviewColorInput;
typedef struct NarwhalPreviewPolylineSpan {
    uint32_t kind, point_start, point_count, reserved;
} NarwhalPreviewPolylineSpan;
typedef struct NarwhalPreviewStrokeOut {
    uint32_t kind, endpoint_start, endpoint_count, reserved;
    double color[4];
    uint64_t revision;
} NarwhalPreviewStrokeOut;
uint32_t narwhal_ui_preview_pass_abi(void);
uint32_t narwhal_ui_preview_pass_color(
    const uint8_t *command_kind, size_t command_kind_len,
    const NarwhalPreviewColorInput *input, size_t input_bytes,
    double *out_rgba, size_t out_len);
uint32_t narwhal_ui_preview_pass_build(
    const uint8_t *command_kind, size_t command_kind_len,
    const NarwhalPreviewColorInput *color_input, size_t color_input_bytes,
    uint64_t revision,
    const NarwhalPreviewPolylineSpan *spans, size_t span_count,
    const double *points, size_t point_count,
    NarwhalPreviewStrokeOut *out_strokes, size_t stroke_capacity,
    size_t *out_stroke_count,
    double *out_endpoints, size_t endpoint_capacity,
    size_t *out_endpoint_count);
/* Grip Visibility ABI 1 (#825): automatic single-selection control-point display,
 * PointsOff suppression reset, visible-grip pruning, print-pane suppression, and
 * per-row marker classification. Object/pane IDs are opaque u64 values independent
 * of display labels. Buffers must be caller-owned, aligned, and output buffers
 * pairwise non-overlapping with every other buffer.
 * flags: bit 0=has_pane, bit 1=has_print_pane, bit 2=seed_prev_selection.
 * row kind: 0=DocumentPoint (DefaultPoint), 1=ControlPoint.
 * out_row_classes bytes: 0=DefaultPoint (RoundControlPoint), 1=ControlPoint,
 * 2=ActiveControlPoint (ActivePoint).
 * Status: 0 OK, 1 ERR_ARG, 2 ERR_STALE (handle/revision), 3 ERR_SHORT (writes
 * required lengths to *output, leaves all output arrays untouched and state
 * unmutated), 4 ERR_BOUND, 5 ERR_POISON. */
typedef struct NarwhalGripKey {
    uint64_t object_id;
    uint32_t grip_index;
    uint32_t reserved;
} NarwhalGripKey;
typedef struct NarwhalPointRowInput {
    uint32_t kind;
    uint32_t grip_index;
    uint64_t object_id;
} NarwhalPointRowInput;
typedef struct NarwhalGripVisibilityRequest {
    uint64_t revision;
    uint64_t pane;
    uint64_t print_pane;
    uint32_t flags;
    uint32_t reserved;
    const uint64_t *prev_selection_ptr;
    size_t prev_selection_len;
    const uint64_t *selection_ptr;
    size_t selection_len;
    const uint64_t *explicit_ptr;
    size_t explicit_len;
    const uint64_t *suppressed_ptr;
    size_t suppressed_len;
    const NarwhalGripKey *selected_grips_ptr;
    size_t selected_grips_len;
    const NarwhalPointRowInput *rows_ptr;
    size_t rows_len;
    uint64_t *out_shown_ptr;
    size_t out_shown_cap;
    uint64_t *out_suppressed_ptr;
    size_t out_suppressed_cap;
    NarwhalGripKey *out_retained_grips_ptr;
    size_t out_retained_grips_cap;
    uint8_t *out_row_classes_ptr;
    size_t out_row_classes_cap;
} NarwhalGripVisibilityRequest;
typedef struct NarwhalGripVisibilityReply {
    uint64_t revision;
    size_t shown_len;
    size_t suppressed_len;
    size_t retained_grips_len;
    size_t row_classes_len;
    uint32_t print_pane_suppressed;
    uint32_t reserved;
} NarwhalGripVisibilityReply;
uint32_t narwhal_ui_grip_visibility_abi(void);
uint32_t narwhal_ui_grip_visibility_create(uint64_t *out_handle);
uint32_t narwhal_ui_grip_visibility_destroy(uint64_t handle);
uint32_t narwhal_ui_grip_visibility_update(uint64_t handle,
    const NarwhalGripVisibilityRequest *request, size_t request_bytes,
    NarwhalGripVisibilityReply *output, size_t output_bytes);
/* Hover Highlight Snapshot ABI 1 (#826): viewport hover highlight choice
 * precedence, validity masks, and geometry assembly.
 * ProjectedPoint=24, Span=8, TargetDesc=24, Request=112, PointSquare=32,
 * Point2D=16, SnapshotMeta=128 bytes on 64-bit targets.
 * flags: bit 0=HAS_CHOICE, bit 1=GUIDE_PRESENT; other bits/reserved must be 0.
 * Buffers must be aligned and pairwise non-overlapping with every output.
 * Status: 0 OK, 1 ERR_ARG, 2 ERR_STALE, 3 ERR_SHORT (writes required counts
 * to *out_meta with zero writes to geometry buffers), 4 ERR_BOUND. */
typedef struct NarwhalHoverProjectedPoint {
    double x, y;
    uint32_t valid, reserved;
} NarwhalHoverProjectedPoint;
typedef struct NarwhalHoverSpan {
    uint32_t start, len;
} NarwhalHoverSpan;
typedef struct NarwhalHoverTargetDesc {
    uint32_t point_start, point_count;
    uint32_t polyline_start, polyline_count;
    uint32_t triangle_start, triangle_count;
} NarwhalHoverTargetDesc;
typedef struct NarwhalHoverRequest {
    uint64_t revision, min_revision;
    double color[4];
    NarwhalHoverTargetDesc choice;
    NarwhalHoverTargetDesc base;
    uint32_t ext_ghost_polyline_start, ext_ghost_polyline_count;
    uint32_t flags, reserved;
} NarwhalHoverRequest;
typedef struct NarwhalHoverPointSquare {
    double x0, y0, x1, y1;
} NarwhalHoverPointSquare;
typedef struct NarwhalHoverPoint2D {
    double x, y;
} NarwhalHoverPoint2D;
typedef struct NarwhalHoverSnapshotMeta {
    uint64_t revision, point_square_count, line_vertex_count, tri_vertex_count;
    double point_color[4], line_color[4], face_color[4];
} NarwhalHoverSnapshotMeta;
uint32_t narwhal_ui_hover_highlight_abi(void);
uint32_t narwhal_ui_hover_highlight_snapshot(
    const NarwhalHoverRequest *request, size_t request_bytes,
    const NarwhalHoverProjectedPoint *projected_points, size_t projected_point_count,
    const NarwhalHoverSpan *polylines, size_t polyline_count,
    NarwhalHoverPointSquare *out_point_squares, size_t point_square_capacity,
    NarwhalHoverPoint2D *out_line_vertices, size_t line_vertex_capacity,
    NarwhalHoverPoint2D *out_tri_vertices, size_t tri_vertex_capacity,
    NarwhalHoverSnapshotMeta *out_meta, size_t meta_bytes);
/* Sweep Marker Draw & Hit ABI 1 (#828): revisioned projected orientation marker
 * geometry and closed-circle click hit classification.
 * Request=40 bytes, GuideInput=48 bytes, Reply=32 bytes, DrawItem=120 bytes,
 * HitRequest=64 bytes, HitReply=16 bytes on 64-bit targets.
 * GuideInput flags: bit 0=anchor_valid, bit 1=tip_valid; other bits and reserved must be 0.
 * HitRequest modifiers: bit 0=shift, bit 1=ctrl; other bits and reserved must be 0.
 * HitReply kind: 0=None, 1=One(index), 2=Overlap, 3=ModifierRefusal.
 * Status: 0 OK, 1 ERR_ARG, 2 ERR_STALE (unknown handle / stale revision / context mismatch),
 * 3 ERR_BOUND, 4 ERR_POISON, 5 ERR_SHORT (writes required counts to *out_reply with
 * revision=0, leaves output arrays untouched, does not mutate handle). */
typedef struct NarwhalSweepMarkerRequest {
    double scale;
    uint64_t pane_id, command_id, guides_revision, view_revision;
} NarwhalSweepMarkerRequest;
typedef struct NarwhalSweepMarkerGuideInput {
    double anchor_x, anchor_y, tip_x, tip_y;
    uint32_t label_off, label_len, flags, reserved;
} NarwhalSweepMarkerGuideInput;
typedef struct NarwhalSweepMarkerReply {
    uint64_t revision, marker_count, line_vertex_count, labels_byte_len;
} NarwhalSweepMarkerReply;
typedef struct NarwhalSweepMarkerDrawItem {
    uint64_t index;
    double x, y, dx, dy;
    double rect[4];
    double text_x, text_y, text_size, hit_radius;
    uint32_t label_off, label_len, flags, reserved;
} NarwhalSweepMarkerDrawItem;
typedef struct NarwhalSweepMarkerHitRequest {
    uint64_t snapshot_revision, pane_id, command_id, guides_revision, view_revision;
    double pointer_x, pointer_y;
    uint32_t modifiers, reserved;
} NarwhalSweepMarkerHitRequest;
typedef struct NarwhalSweepMarkerHitReply {
    uint32_t kind, reserved;
    uint64_t index;
} NarwhalSweepMarkerHitReply;
uint32_t narwhal_ui_sweep_marker_abi(void);
uint32_t narwhal_ui_sweep_marker_create(uint64_t *out_handle);
uint32_t narwhal_ui_sweep_marker_destroy(uint64_t handle);
uint32_t narwhal_ui_sweep_marker_snapshot(
    uint64_t handle,
    const NarwhalSweepMarkerRequest *request, size_t request_bytes,
    const NarwhalSweepMarkerGuideInput *guides, size_t guide_count,
    const uint8_t *labels_utf8, size_t labels_len,
    NarwhalSweepMarkerReply *out_reply, size_t reply_bytes,
    NarwhalSweepMarkerDrawItem *out_markers, size_t marker_capacity,
    double *out_lines, size_t line_vertex_capacity,
    uint8_t *out_labels_utf8, size_t out_labels_capacity);
uint32_t narwhal_ui_sweep_marker_hit(
    uint64_t handle,
    const NarwhalSweepMarkerHitRequest *request, size_t request_bytes,
    NarwhalSweepMarkerHitReply *out_reply, size_t reply_bytes);
/* Gumball Widget ABI 1 (A4 #1): widget handle geometry, solid shading and handle
 * picking. Status: 0 OK, 1 ERR_ARG (null/non-finite/invalid input, no output
 * written), 3 ERR_SHORT (build only: writes the needed counts, nothing else).
 * Kinds: 0 move, 1 rotate, 2 scale, 3 origin, 4 plane, 5 extrude, 6 menu. */
typedef struct NarwhalGumballProportions {
    double arrow_tip, arc_radius, head_len, head_half, scale_half, plane_at,
        plane_size, menu_at, menu_radius, extrude_radius, scale_at, extrude_at,
        arc_span, arc_segments, origin_half, menu_segments, leader_dash;
} NarwhalGumballProportions;
typedef struct NarwhalGumballBuildInput {
    double origin[3], axes[3][3], size, view_dir[3];
    uint32_t has_view_dir, extrude;
    double plane_angle_deg;
    NarwhalGumballProportions proportions;
} NarwhalGumballBuildInput;
typedef struct NarwhalGumballHandle {
    uint32_t kind;
    int32_t axis;
    double color[4];
    uint8_t label[16];
    uint32_t label_len, draw_first, draw_count, hot_first, hot_count,
        solid_first, solid_count, reserved;
} NarwhalGumballHandle;
typedef struct NarwhalGumballCounts {
    uint64_t handles, polylines, points, solids;
} NarwhalGumballCounts;
typedef struct NarwhalGumballBuildOutput {
    NarwhalGumballHandle *handles; uint64_t handle_capacity;
    uint32_t *polyline_ends; uint64_t polyline_capacity;
    double *points; uint64_t point_capacity;
    double *solids; uint64_t solid_capacity;
} NarwhalGumballBuildOutput;
typedef struct NarwhalGumballShadeView {
    uint32_t perspective, has_view_dir;
    double eye[3], view_dir[3], shade_min;
} NarwhalGumballShadeView;
uint32_t narwhal_ui_gumball_widget_abi(void);
uint32_t narwhal_ui_gumball_build(
    const NarwhalGumballBuildInput *input, const NarwhalGumballBuildOutput *output,
    NarwhalGumballCounts *counts);
uint32_t narwhal_ui_gumball_pick(
    const uint32_t *kinds, const double *distances, uint64_t count,
    double tolerance_px, double size_px, double menu_radius, double menu_margin_px,
    double general_px, int64_t *out_index);
uint32_t narwhal_ui_gumball_shade(
    const double *tris, const double *colors, uint64_t count,
    const NarwhalGumballShadeView *view, double *out_positions, double *out_colors,
    uint64_t *out_count);
uint32_t narwhal_ui_gumball_scale_axis_direction(
    const double *axis_dir, double *out_dir);
uint32_t narwhal_ui_gumball_rotate_frame_axes(
    const double *xaxis, const double *yaxis, const double *axis_dir,
    double angle, double *out_xaxis, double *out_yaxis, uint32_t *out_rotated);
uint32_t narwhal_ui_gumball_plane_delta(
    const double *normal, uint32_t has_normal, const double *start_world,
    const double *cursor_world, double *out_delta);
uint32_t narwhal_ui_gumball_move_distance(
    const double *axis_start_2d, const double *axis_end_2d,
    double axis_world_length, const double *mouse_start, const double *mouse_now,
    double *out_distance);
uint32_t narwhal_ui_gumball_translation(
    const double *axis_dir, double distance, double *out_delta);
uint32_t narwhal_ui_gumball_snapped_origin_delta(
    const double *widget_origin, const double *snap_point, double *out_delta);
uint32_t narwhal_ui_gumball_free_translation(
    const double *start_world, const double *cursor_world, double *out_delta);
uint32_t narwhal_ui_gumball_rotate_angle(
    const double *origin, const double *axis_dir, const double *start_world,
    const double *cursor_world, double *out_angle);
uint32_t narwhal_ui_gumball_scale_factor(
    const double *origin, const double *axis_dir, const double *start_world,
    const double *cursor_world, double minimum, double *out_factor);
uint32_t narwhal_ui_gumball_scale_from_distance(
    double start_distance, double travelled, double minimum, double *out_factor);
uint32_t narwhal_ui_gumball_clamp_drag_strength(
    double percent, uint32_t has_percent, double *out_clamped,
    uint32_t *out_valid);
uint32_t narwhal_ui_gumball_apply_drag_strength(
    const double *values, uint64_t count, double percent, uint32_t has_percent,
    double *out_values);
uint32_t narwhal_ui_gumball_relocated_origin(
    const double *default_origin, const double *offset, uint32_t has_offset,
    double *out_origin);
uint32_t narwhal_ui_gumball_relocate_offset(
    const double *current_offset, uint32_t has_current, const double *delta,
    double *out_offset);
uint32_t narwhal_ui_gumball_is_relocated(
    const double *offset, uint32_t has_offset, uint32_t *out_relocated);
uint32_t narwhal_ui_gumball_shift_rotate_angle(
    double total_rad, double step_deg, double *out_angle);
uint32_t narwhal_ui_gumball_project_onto_axis(
    const double *origin, const double *axis_dir, const double *point,
    double *out_distance, uint32_t *out_valid);
uint32_t narwhal_ui_gumball_relocate_drag_delta(
    uint32_t kind, const double *axis_dir, uint32_t has_axis_dir,
    const double *start_world, const double *cursor_world, double *out_delta,
    uint32_t *out_valid);
/* Right Dock ABI 1 (A4 #2): band/tab boxes, Display panel boxes and first-box hit
 * tests (half-open, or closed for the Properties Details button). Status: 0 OK,
 * 1 ERR_ARG (null/non-finite/invalid input, no output written). */
typedef struct NarwhalRightDockLayoutInput {
    double width, height, title_h, strip_w, pitch;
    uint32_t tab_count, reserved;
} NarwhalRightDockLayoutInput;
typedef struct NarwhalRightDockLayout {
    double title[4], strip[4], body[4];
    uint32_t tab_count, reserved;
    double tabs[16][4];
} NarwhalRightDockLayout;
typedef struct NarwhalDisplayLayoutInput {
    double body[4], pad, label_h, row_h, gap;
    uint32_t viewport_count, mode_count;
} NarwhalDisplayLayoutInput;
typedef struct NarwhalDisplayLayout {
    double labels[3][4], scope[2][4];
    uint32_t scope_count, mode_count, viewport_count, reserved;
} NarwhalDisplayLayout;
uint32_t narwhal_ui_right_dock_abi(void);
uint32_t narwhal_ui_right_dock_layout(
    const NarwhalRightDockLayoutInput *input, NarwhalRightDockLayout *out);
uint32_t narwhal_ui_right_dock_hit(
    double x, double y, const double *boxes, uint64_t count, uint32_t closed,
    int64_t *out_index);
uint32_t narwhal_ui_display_panel_layout(
    const NarwhalDisplayLayoutInput *input, NarwhalDisplayLayout *out,
    double *modes, double *viewports);
/* Print Dialog ABI 1 (A4 #3): Print dialog column/row/button/preview layout, open-list
 * placement, hit test, notes box, page sheet and preview polylines. `op` 0 text width,
 * 1 layout, 2 dropdown, 3 hit, 4 notes, 5 page rect, 6 preview lines; UTF-8 JSON in and
 * out. Status: 0 OK, 1 ERR_ARG (bad op/pointer/JSON/schema or non-finite number; nothing
 * written), 3 ERR_SHORT (needed bytes written to *required_out only). */
uint32_t narwhal_ui_print_dialog_abi(void);
uint32_t narwhal_ui_print_dialog_call(
    uint32_t op, const uint8_t *input, size_t input_len, uint8_t *out, size_t out_cap,
    size_t *required_out);
/* AI Settings Popup ABI 1 (A4 #4): AI settings popup layout, open-list placement, hit
 * test, list keys, Tab order, field scroll offset and ensure-visible scroll. `op` 0
 * layout, 1 dropdown, 2 hit, 3 menu move, 4 tab, 5 field offset, 6 ensure visible;
 * UTF-8 JSON in and out. `measure` (op 0 only) returns the width of UTF-32 text at the
 * popup's small-text size. Status: 0 OK, 1 ERR_ARG (bad op/pointer/JSON/schema,
 * number out of range or failed measure; nothing written), 3 ERR_SHORT (needed bytes
 * written to *required_out only). */
uint32_t narwhal_ui_ai_settings_popup_abi(void);
uint32_t narwhal_ui_ai_settings_popup_call(
    uint32_t op, const uint8_t *input, size_t input_len, NarwhalTextMeasure measure,
    void *user_data, uint8_t *out, size_t out_cap, size_t *required_out);
/* BRep Preview ABI 1 (#827): the display-only prospective wireframe of one BRep
 * part whose subobject (kind 0 vertex, 1 edge, 2 face; `index`) is dragged by
 * `delta`. Edges and faces are grouped by `count + 1` offsets (faces: nine values
 * per triangle). One output polyline per non-empty edge. Status: 0 OK, 1 ERR_ARG,
 * 2 ERR_MISSING (subobject not in the part), 3 ERR_SHORT (writes
 * *out_line_count only), 4 ERR_GEOMETRY, 5 ERR_LIMIT. */
uint32_t narwhal_ui_brep_preview_abi(void);
uint32_t narwhal_ui_brep_preview_wireframe(
    const uint64_t *vertex_ids, const double *vertex_xyz, size_t vertex_count,
    const uint64_t *edge_ids, const uint64_t *edge_offsets, size_t edge_count,
    const double *edge_xyz, size_t edge_point_count,
    const uint64_t *face_ids, const uint64_t *face_offsets, size_t face_count,
    const double *face_xyz, size_t face_triangle_count,
    uint32_t kind, uint64_t index, const double *delta,
    double *out_xyz, size_t out_point_capacity,
    uint64_t *out_offsets, size_t out_offset_capacity, size_t *out_line_count);
/* Popup Paint & Workspace Bounds ABI 1 (#829): region-local clipped popup
 * decoration snapshots, rectangle intersection/translation, and read-only
 * workspace WINDOW region union. Buffers must be valid, aligned, and pairwise
 * non-overlapping. Status: 0 OK, 1 ERR_ARG, 2 ERR_STALE, 3 ERR_SHORT (writes
 * needed counts only, leaving item/text buffers untouched), 4 ERR_BOUND. */
typedef struct NarwhalWorkspaceRegion {
    double x, y, width, height;
    uint32_t is_window, reserved;
} NarwhalWorkspaceRegion;
typedef struct NarwhalPopupPaintRequest {
    uint64_t layout_revision, expected_layout_revision, window_id;
    double region_bounds[4];
    double scale, chip_radius;
    double menu_bg[4], border_strong[4], border[4], accent[4];
    double text[4], text_muted[4], text_disabled[4], bar_text_strong[4];
    double danger_normal[4], danger_selected[4];
} NarwhalPopupPaintRequest;
typedef struct NarwhalPopupPaintPanel {
    uint64_t row_start, row_count;
    int64_t selected;
    double rect[4], body[4], up[4], down[4];
    double offset, max_scroll;
    uint32_t title_off, title_len, flags, reserved;
} NarwhalPopupPaintPanel;
typedef struct NarwhalPopupPaintRow {
    double rect[4];
    double shortcut_width;
    uint32_t label_off, label_len, shortcut_off, shortcut_len, flags, reserved;
} NarwhalPopupPaintRow;
typedef struct NarwhalPopupPaintItem {
    uint32_t kind, panel_index;
    int64_t row_index;
    double rect[4];
    double origin[2];
    double font_size, radius;
    double color[4], border_color[4];
    uint32_t text_off, text_len;
} NarwhalPopupPaintItem;
uint32_t narwhal_ui_popup_paint_abi(void);
uint32_t narwhal_ui_popup_rect_intersect(const double *a, const double *b,
    double *out_rect, uint32_t *out_nonempty);
uint32_t narwhal_ui_popup_region_rect(const double *rect, const double *origin,
    double *out_rect);
uint32_t narwhal_ui_workspace_bounds(const NarwhalWorkspaceRegion *regions,
    size_t region_count, double *out_rect, uint32_t *out_nonempty);
uint32_t narwhal_ui_popup_paint_snapshot(
    const NarwhalPopupPaintRequest *request, size_t request_bytes,
    const NarwhalPopupPaintPanel *panels, size_t panel_count,
    const NarwhalPopupPaintRow *rows, size_t row_count,
    const uint8_t *strings, size_t strings_len,
    NarwhalPopupPaintItem *out_items, size_t item_capacity,
    size_t *out_item_count,
    uint8_t *out_text, size_t text_capacity,
    size_t *out_text_bytes);
/* Popup paint from the popup handle (popup ABI 1 additions). The host hands over
 * the open rows' labels once per open (row `rect` ignored; a reopen forgets them),
 * then asks for the whole window as one Draw-list ABI 4 list, or for region-local
 * items. Status 0 OK (a closed popup: *needed 0), 1 argument, 2 stale/unpresented,
 * 3 short (buffers untouched), 4 busy/bound. */
typedef struct NarwhalPopupTheme {
    double chip_radius;
    double menu_bg[4], border_strong[4], border[4], accent[4];
    double text[4], text_muted[4], text_disabled[4], bar_text_strong[4];
    double danger_normal[4], danger_selected[4];
} NarwhalPopupTheme;
uint32_t narwhal_popup_present(uint64_t handle, uint64_t revision,
    const uint8_t *title, size_t title_len,
    const NarwhalPopupPaintRow *rows, size_t row_count,
    const uint8_t *strings, size_t strings_len);
uint32_t narwhal_popup_draw_list(uint64_t handle, uint64_t revision,
    const NarwhalPopupTheme *theme, size_t theme_bytes,
    uint32_t width, uint32_t height, uint32_t stage, uint32_t font,
    uint8_t *out, size_t capacity, size_t *needed);
uint32_t narwhal_popup_paint_items(uint64_t handle, uint64_t revision,
    const NarwhalPopupTheme *theme, size_t theme_bytes, const double *region,
    NarwhalPopupPaintItem *out_items, size_t item_capacity, size_t *out_item_count,
    uint8_t *out_text, size_t text_capacity, size_t *out_text_bytes);
/* Selection Gesture ABI 1 (#385): selection drag gesture, trim drag sampling
 * and latch transitions, click-select policy, group candidate collapsing, and
 * lone-cutter exclusion. Buffers are caller-owned, valid, aligned, and pairwise
 * non-overlapping. Status 0 OK, 1 INVALID, 3 SHORT. */
typedef struct NarwhalSelectionDragInput {
    double start_x, start_y, now_x, now_y;
    uint32_t op, flags;
} NarwhalSelectionDragInput;
typedef struct NarwhalSelectionDragOutput {
    double min_x, min_y, max_x, max_y;
    uint32_t is_click, active, has_rect, drag_mode, action, outcome;
} NarwhalSelectionDragOutput;
typedef struct NarwhalTrimDragInput {
    double start_x, start_y, last_x, last_y, now_x, now_y, sample_px;
    uint32_t op, flags;
} NarwhalTrimDragInput;
typedef struct NarwhalTrimSamplePoint {
    double rx, ry;
} NarwhalTrimSamplePoint;
typedef struct NarwhalTrimDragOutput {
    double min_x, min_y, max_x, max_y;
    uint64_t sample_count;
    uint32_t active, next_latched, should_feed, has_rect, drag_mode, reserved;
} NarwhalTrimDragOutput;
typedef struct NarwhalClickPolicyInput {
    double region_x, region_y, rx, ry;
    uint32_t op, flags;
    int32_t step_index;
    uint32_t steps_len, mode, subobject_kind, count_a, count_b;
} NarwhalClickPolicyInput;
typedef struct NarwhalClickPolicyOutput {
    double anchor_x, anchor_y;
    uint32_t allowed, action, clear_subobjects, fallback_to_object, route, reserved;
} NarwhalClickPolicyOutput;
typedef struct NarwhalGroupedCandidateOut {
    uint32_t target_slot, is_primary, group_size;
} NarwhalGroupedCandidateOut;
uint32_t narwhal_ui_selection_gesture_abi(void);
uint32_t narwhal_ui_selection_drag_eval_v1(
    const NarwhalSelectionDragInput *input, NarwhalSelectionDragOutput *output);
uint32_t narwhal_ui_trim_drag_plan_v1(
    const NarwhalTrimDragInput *input, NarwhalTrimSamplePoint *out_samples,
    size_t out_capacity, NarwhalTrimDragOutput *out_result);
uint32_t narwhal_ui_click_policy_v1(
    const NarwhalClickPolicyInput *input, NarwhalClickPolicyOutput *output);
uint32_t narwhal_ui_group_candidates_v1(
    const uint32_t *group_keys, const uint32_t *group_sizes, size_t count,
    NarwhalGroupedCandidateOut *out_entries, size_t out_capacity,
    size_t *out_count);
uint32_t narwhal_ui_trim_excluded_v1(
    const uint8_t *names, size_t names_len, const uint32_t *offsets,
    const uint32_t *lens, size_t count, int32_t *out_index);
/* Layers panel ABI 1 (#374): list layout, bounded scrolling, hit testing,
 * Unicode casefold filtering, and interaction state machine.
 * Status: 0 OK, 1 bad descriptor/pointer/alignment/overlap/argument,
 * 3 short output buffer or bound exceeded. */
typedef struct NarwhalLayersMetrics {
    double header_h, row_h, name_col_w, narrow_col_w, search_h, search_pad;
    uint32_t column_count, reserved;
} NarwhalLayersMetrics;
typedef struct NarwhalLayersCell {
    int64_t index;
    double rect[4];
} NarwhalLayersCell;
typedef struct NarwhalLayersDivider {
    double x, y0, y1;
} NarwhalLayersDivider;
typedef struct NarwhalLayersLayoutRequest {
    uint32_t op, flags;
    double body[4];
    double offset, width;
    int64_t n_rows, column_index;
    NarwhalLayersMetrics metrics;
} NarwhalLayersLayoutRequest;
typedef struct NarwhalLayersLayoutReply {
    uint32_t has_search, reserved;
    double search[4], header[4], viewport[4], list[4], cell_rect[4];
    double name_col_width, col_x0, col_x1, offset, max_offset, content_extent;
    uint64_t total, cell_count, divider_count;
} NarwhalLayersLayoutReply;
typedef struct NarwhalLayersHitRequest {
    uint32_t op, flags;
    double x, y;
    double box_rect[4];
    NarwhalLayersMetrics metrics;
} NarwhalLayersHitRequest;
typedef struct NarwhalLayersHitReply {
    uint32_t hit, reserved;
    int64_t row_index, column_index;
} NarwhalLayersHitReply;
typedef struct NarwhalLayersInteractRequest {
    uint32_t op, flags;
    int64_t row_index, column_index, row_count, column_count;
    uint32_t key_kind, reserved;
    double now, last_click_time;
    int64_t last_click_row;
    double double_click_seconds, offset, max_offset, direction, row_h;
} NarwhalLayersInteractRequest;
typedef struct NarwhalLayersInteractReply {
    uint32_t action, flags;
    double new_last_click_time;
    int64_t new_last_click_row;
    double new_offset;
} NarwhalLayersInteractReply;
uint32_t narwhal_ui_layers_panel_abi(void);
uint32_t narwhal_ui_layers_panel_layout(
    const NarwhalLayersLayoutRequest *request, size_t request_bytes,
    const int64_t *indices, size_t index_count,
    NarwhalLayersCell *cells_out, NarwhalLayersCell *hit_cells_out, size_t cell_capacity,
    NarwhalLayersDivider *dividers_out, size_t divider_capacity,
    NarwhalLayersLayoutReply *reply_out, size_t reply_bytes);
uint32_t narwhal_ui_layers_panel_hit(
    const NarwhalLayersHitRequest *request, size_t request_bytes,
    const NarwhalLayersCell *cells, size_t cell_count,
    const NarwhalLayersCell *hit_cells, size_t hit_cell_count,
    NarwhalLayersHitReply *reply_out, size_t reply_bytes);
uint32_t narwhal_ui_layers_panel_filter(
    const uint8_t *query_utf8, size_t query_len,
    const uint8_t *names_utf8, size_t names_len,
    const uint64_t *name_offsets, size_t name_count,
    uint64_t *out_indices, size_t out_capacity, size_t *out_count);
uint32_t narwhal_ui_layers_panel_interact(
    const NarwhalLayersInteractRequest *request, size_t request_bytes,
    NarwhalLayersInteractReply *reply_out, size_t reply_bytes);
/* Gumball policy ABI 1 (#381): mode, menu, copy-toggle, numeric-entry,
 * alignment, snappy, tooltip/drag-label, and relocate-gesture policy.
 * Status: 0 OK, 1 bad descriptor/pointer/alignment/overlap/unknown op,
 * 2 invalid UTF-8/JSON schema, 3 output buffer too short. */
uint32_t narwhal_ui_gumball_policy_abi(void);
uint32_t narwhal_ui_gumball_policy_eval(
    uint32_t op, const uint8_t *input, size_t input_len,
    uint8_t *output, size_t output_capacity, size_t *required_out);

#ifdef __cplusplus
}
#endif
#endif
