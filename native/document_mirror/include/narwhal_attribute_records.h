/* SPDX-License-Identifier: GPL-3.0-or-later */
#ifndef NARWHAL_ATTRIBUTE_RECORDS_H
#define NARWHAL_ATTRIBUTE_RECORDS_H

#include <stddef.h>
#include <stdint.h>

/* A1 native view foundation: owned versioned attribute batches (#674, OURS policy).
 *
 * Architecture:
 *  - SDK extraction (attribute_records.cpp) reads an ONX_Model / 3dm archive in
 *    exact file/document order (ModelGeometry then RenderLight, never re-sorted),
 *    copies no Python pointers or borrowed SDK addresses, and produces a
 *    self-describing NWARB01 batch stream.
 *  - Rust admission & paging (src/attribute_records.rs) validates the batch
 *    before cursor creation (magic, abi_version, record_size, spans, count
 *    overflow, UTF-8 names, non-nil unique UUIDs, sequential order_index,
 *    finite plot_weight_mm, non-empty attribute archive, bounded admission),
 *    copies it into an immutable Arc-owned batch, and issues a nonzero
 *    generation-tagged uint64_t cursor token.
 *
 * Ownership, capacity, and close-and-drain lifecycle:
 *  - open_v1 borrows `request` and `request->batch` for the duration of the call
 *    only, copying validated data into an owned immutable cursor. On any failure,
 *    `*cursor_token` is untouched and no cursor exists.
 *  - next_v1 returns immutable paged records using caller-capacity / query-
 *    required-length semantics:
 *      * If `capacity < required_bytes` (including `output == NULL, capacity == 0`
 *        as a length query), next_v1 returns NARWHAL_ATTR_CAPACITY (2), writes
 *        `required_bytes` to `*written_or_required`, leaves `output` byte-for-byte
 *        untouched, and does NOT advance the cursor.
 *      * If `capacity >= required_bytes`, next_v1 copies `required_bytes` into
 *        `output`, writes `required_bytes` to `*written_or_required`, advances the
 *        cursor by the emitted record count, and returns NARWHAL_ATTR_OK (0).
 *      * At EOF (`start_index == total_records`), next_v1 emits the 48-byte page
 *        header with `record_count = 0` and `has_more = 0`.
 *      * On any error other than NARWHAL_ATTR_CAPACITY (invalid/stale/absent/
 *        unsupported_version/limit/busy/panic/poisoned), both `output` and
 *        `*written_or_required` are left untouched.
 *  - close_v1 is the single documented release route for cursor tokens:
 *      * Immediately marks the cursor closing/cancelled so any new next_v1
 *        acquisition is rejected with NARWHAL_ATTR_STALE (14) and any in-flight
 *        pending page work cancels without advancing or writing output.
 *      * If an active read lease is in flight (`active_leases > 0`), close_v1
 *        returns NARWHAL_ATTR_BUSY (9) and retains the cursor unfreed; callers
 *        must retain/retry close_v1 until NARWHAL_ATTR_OK (0).
 *      * When `active_leases == 0`, close_v1 drains and frees the cursor and
 *        returns NARWHAL_ATTR_OK (0). Subsequent close_v1 calls return
 *        NARWHAL_ATTR_ABSENT (1); subsequent next_v1 calls return
 *        NARWHAL_ATTR_STALE (14). Token 0 is never valid (NARWHAL_ATTR_ABSENT).
 *  - No host callbacks run under Rust locks; Rust panics are caught at ABI.
 *
 * Status codes:
 *   0  NARWHAL_ATTR_OK
 *   1  NARWHAL_ATTR_ABSENT              (token 0, unknown token, or already closed on close_v1)
 *   2  NARWHAL_ATTR_CAPACITY            (output buffer too small; output untouched, cursor unadvanced)
 *   3  NARWHAL_ATTR_INVALID             (null/unaligned ptr, record_size mismatch, flags!=0, max_records==0,
 *                                        aliasing, invalid UTF-8, nil/dup UUID, non-finite float, etc.)
 *   5  NARWHAL_ATTR_LIMIT               (count/byte overflow or bounded admission exceeded)
 *   6  NARWHAL_ATTR_CORRUPT             (bad magic, truncated/trailing batch, malformed record framing)
 *   7  NARWHAL_ATTR_PANIC               (caught Rust panic at ABI boundary)
 *   8  NARWHAL_ATTR_POISONED            (poisoned internal mutex)
 *   9  NARWHAL_ATTR_BUSY                (in-flight read lease active; retain and retry, not freed)
 *  14  NARWHAL_ATTR_STALE               (next_v1 on closing/cancelled/closed cursor token)
 *  15  NARWHAL_ATTR_UNSUPPORTED_VERSION (abi_version != 1 in request, batch header, or record)
 *
 * Binary record layouts (all integers/doubles little-endian):
 *
 *  Input batch stream (`NWARB01\0`), header = 24 bytes:
 *    0..8    magic[8]        = "NWARB01\0"
 *    8..12   u32 abi_version = 1
 *   12..16   u32 header_size = 24
 *   16..20   u32 record_count (<= NARWHAL_ATTR_MAX_RECORDS)
 *   20..24   u32 flags       = 0
 *   Followed by `record_count` attribute records (layout below).
 *
 *  Output page header (`next_v1`), 48 bytes:
 *    0..4    u32 abi_version = 1
 *    4..8    u32 record_size = 48
 *    8..16   u64 cursor_token
 *   16..24   u64 start_index    (0-based index of first record in page)
 *   24..32   u64 total_records  (total records in owned immutable batch)
 *   32..36   u32 record_count   (number of attribute records in this page)
 *   36..40   u32 has_more       (1 if more records follow, 0 at EOF)
 *   40..48   u64 page_bytes     (48 + sum of emitted record_size values)
 *   Followed by `record_count` attribute records.
 *
 *  Attribute record (`104 + name_len + group_count * 4 + archive_len` bytes):
 *    0..4    u32 abi_version = 1
 *    4..8    u32 record_size (exact byte length of this record)
 *    8..24   u8  uuid[16]    (big-endian RFC-4122 object UUID, non-nil, unique)
 *   24..32   u64 order_index (0-based file/document order index)
 *   32..48   u8  layer_id[16] (big-endian layer UUID, or all-zeros if unset)
 *   48..52   i32 layer_index
 *   52..56   i32 material_index
 *   56..60   i32 linetype_index
 *   60..64   i32 display_order
 *   64..68   u8  color_rgba[4]      (openNURBS ON_Color [R, G, B, A]; Alpha 0 = opaque, 255 = transparent)
 *   68..72   u8  plot_color_rgba[4] (openNURBS ON_Color [R, G, B, A]; Alpha 0 = opaque, 255 = transparent)
 *   72..80   f64 plot_weight_mm (finite IEEE-754 double)
 *   80       u8  color_source       (ON::object_color_source: 0 layer, 1 object, 2 material, 3 parent)
 *   81       u8  material_source    (ON::object_material_source: 0 layer, 1 object, 3 parent)
 *   82       u8  linetype_source    (ON::object_linetype_source: 0 layer, 1 object, 3 parent)
 *   83       u8  plot_color_source  (ON::plot_color_source: 0 layer, 1 object, 2 display, 3 parent)
 *   84       u8  plot_weight_source (ON::plot_weight_source: 0 layer, 1 object, 3 parent)
 *   85       u8  mode               (ON::object_mode: 0 normal, 1 hidden, 2 locked, 3 idef)
 *   86       u8  visible            (0 or 1)
 *   87       u8  reserved           (0)
 *   88..92   u32 name_len           (UTF-8 byte length)
 *   92..96   u32 group_count        (number of i32 group indices)
 *   96..100  u32 archive_len        (> 0; exact opaque ON_3dmObjectAttributes archive bytes)
 *  100..104  u32 reserved2          (0)
 *  104..     name_bytes[name_len], then groups[group_count] (i32 LE),
 *            then attribute_archive[archive_len] (opaque openNURBS version-80
 *            WriteObject archive; standalone readers without model tables MUST
 *            call ON_Read3dmBufferArchive::SetReferencedComponentIndexMapping(false)
 *            before ReadObject() to preserve stored material/group/linetype indices).
 */

#ifdef __cplusplus
extern "C" {
#endif

#define NARWHAL_ATTRIBUTE_RECORDS_ABI_VERSION 1u
#define NARWHAL_ATTRIBUTE_RECORDS_BATCH_HEADER_SIZE 24u
#define NARWHAL_ATTRIBUTE_RECORDS_PAGE_HEADER_SIZE 48u
#define NARWHAL_ATTRIBUTE_RECORDS_RECORD_PREFIX_SIZE 104u

#define NARWHAL_ATTR_OK 0
#define NARWHAL_ATTR_ABSENT 1
#define NARWHAL_ATTR_CAPACITY 2
#define NARWHAL_ATTR_INVALID 3
#define NARWHAL_ATTR_LIMIT 5
#define NARWHAL_ATTR_CORRUPT 6
#define NARWHAL_ATTR_PANIC 7
#define NARWHAL_ATTR_POISONED 8
#define NARWHAL_ATTR_BUSY 9
#define NARWHAL_ATTR_STALE 14
#define NARWHAL_ATTR_UNSUPPORTED_VERSION 15

#define NARWHAL_ATTR_MAX_OPEN_CURSORS 4096u
#define NARWHAL_ATTR_MAX_TOTAL_RETAINED_BYTES (512u * 1024u * 1024u)
#define NARWHAL_ATTR_MAX_RECORDS 200000u
#define NARWHAL_ATTR_MAX_BATCH_BYTES (256u * 1024u * 1024u)
#define NARWHAL_ATTR_MAX_PAGE_RECORDS 16384u
#define NARWHAL_ATTR_MAX_NAME_BYTES 65536u
#define NARWHAL_ATTR_MAX_GROUPS 65536u
#define NARWHAL_ATTR_MAX_ARCHIVE_BYTES (16u * 1024u * 1024u)

typedef struct narwhal_attribute_records_open_request_v1 {
  uint32_t abi_version; /* must be 1 */
  uint32_t record_size; /* must be sizeof(this struct) == 32 */
  uint64_t flags;       /* must be 0 */
  const uint8_t *batch; /* borrowed for call only */
  uint64_t batch_len;   /* byte length of batch */
} narwhal_attribute_records_open_request_v1_t;

typedef struct narwhal_attribute_records_next_request_v1 {
  uint32_t abi_version;  /* must be 1 */
  uint32_t record_size;  /* must be sizeof(this struct) == 40 */
  uint64_t cursor_token; /* nonzero generation-tagged token from open_v1 */
  uint32_t max_records;  /* 1..=NARWHAL_ATTR_MAX_PAGE_RECORDS */
  uint32_t flags;        /* must be 0 */
  uint8_t *output;       /* caller buffer of `capacity` bytes (or NULL iff capacity==0) */
  uint64_t capacity;     /* caller output buffer capacity in bytes */
} narwhal_attribute_records_next_request_v1_t;

uint32_t narwhal_attribute_records_abi(void);

int32_t narwhal_attribute_records_open_v1(
    const narwhal_attribute_records_open_request_v1_t *request,
    uint64_t *cursor_token);

int32_t narwhal_attribute_records_next_v1(
    const narwhal_attribute_records_next_request_v1_t *request,
    uint64_t *written_or_required);

int32_t narwhal_attribute_records_close_v1(uint64_t cursor_token);

#ifdef __cplusplus
}
#endif

#endif
