/* SPDX-License-Identifier: GPL-3.0-or-later */
#ifndef NARWHAL_HISTORY_TABLE_BUNDLES_H
#define NARWHAL_HISTORY_TABLE_BUNDLES_H
#include <stddef.h>
#include <stdint.h>
/* Exact table-bundle ownership attached to existing history payloads (#690, OURS policy).
 *
 * Table bundles attach opaque, versioned openNURBS table-archive records
 * (kind, UUID, index, archive family, exact archive bytes, optional UTF-8
 * reference metadata) to an existing (history, payload) pair without creating
 * a second Undo history or altering master-store capture semantics.
 *
 * Ownership and lifecycle:
 *  - attach_v1 borrows caller input pointers for the duration of the call only;
 *    the caller must keep the request, entry descriptors, and all nonempty input
 *    spans readable and unchanged until attach_v1 returns. The request struct
 *    and entry descriptor array must not overlap (read/read overlap among entry
 *    byte or metadata buffers is permitted). attach_v1 validates ABI versions,
 *    record sizes, spans, count overflow, aliasing, non-nil UUIDs, per-table
 *    UUID/index uniqueness, UTF-8 reference metadata, and admission bounds
 *    before mutating any state. At most one bundle may be attached per
 *    (history, payload) pair (duplicate attach -> 4 EXISTS).
 *  - Lifetime follows history payload ownership: while any Undo/Redo record,
 *    escaped record lease (retain_record), or pending navigation references the
 *    payload, the attached bundle remains retained. When the last record/lease
 *    drops and History::reap / del_ref sees payload refcount == 0 (or
 *    drop_payload / ack_garbage removes the payload), the history drops its
 *    bundle ownership once (shared before/after references never double-free).
 *    Explicit v1 retirement contract: once a bundle-bearing payload's last
 *    reference drops and its bundle retires, that payload cannot re-enter
 *    history (`invalid_payload`) or re-attach a bundle (`14 STALE`) before
 *    drop_payload / ack_garbage removes the retired payload.
 *  - acquire_v1 issues a nonzero uint64_t read-lease token on the bundle
 *    currently attached to (history, payload). On any failure, *token is
 *    untouched.
 *  - read_v1 copies the serialized bundle into `output` ONLY when
 *    `required <= capacity`, and always returns the required byte length
 *    (or negated status < 0 on error). Passing `output == NULL && capacity == 0`
 *    queries the required length without writing. Any insufficient capacity
 *    leaves `output` byte-for-byte untouched.
 *  - release_v1 releases the read-lease token once (second release -> 1 ABSENT).
 *  - Close and drain: closing a history rejects all new attach/acquire calls
 *    (10 HISTORY_UNKNOWN or 15 BUSY while closing) and cancels pending work,
 *    while any already-acquired read-lease token survives and remains readable
 *    via read_v1 until release_v1 drains it; the underlying bundle allocation
 *    is freed only once the final lease drains. BUSY (15) means retain/retry,
 *    never free.
 *
 * Statuses:
 *   0  OK
 *   1  ABSENT (unknown or already-released lease token)
 *   2  GENERATION_MISMATCH
 *   3  INVALID (ABI version/record size, null/misaligned pointer, span/length
 *      mismatch, aliasing, nil or duplicate UUID/index, invalid flags/kind/
 *      archive family, invalid UTF-8 reference metadata)
 *   4  EXISTS (payload already has an attached table bundle)
 *   5  LIMIT (count overflow or admission bound exceeded)
 *   6  CORRUPT
 *   7  PANIC (caught Rust panic at ABI boundary)
 *   8  POISONED (internal registry lock poisoned)
 *  10  HISTORY_UNKNOWN (unknown or closed history handle)
 *  11  PAYLOAD_UNKNOWN (unknown or foreign payload handle)
 *  12  NO_BUNDLES (payload has no attached table bundle)
 *  14  STALE
 *  15  BUSY (closing/draining in progress; retain and retry, never free)
 *
 * Serialized read_v1 record layout (little-endian), every record beginning
 * with {uint32_t abi_version = 1, uint32_t record_size}:
 *   Header (40 bytes):
 *     0..4   abi_version = 1 (u32)
 *     4..8   record_size = 40 (u32)
 *     8..16  token (u64)
 *    16..24  history (u64)
 *    24..32  payload (u64)
 *    32..40  entry_count (u64)
 *   Entry (56 + bytes_len + ref_metadata_len bytes), repeated entry_count times:
 *     0..4   abi_version = 1 (u32)
 *     4..8   record_size = 56 + bytes_len + ref_metadata_len (u32)
 *     8..12  table_kind (u32)
 *    12..16  archive_family (u32)
 *    16..20  index (u32)
 *    20..24  flags (u32)
 *    24..40  uuid[16]
 *    40..48  bytes_len (u64)
 *    48..56  ref_metadata_len (u64)
 *    56..    exact archive bytes (bytes_len bytes), followed by
 *            UTF-8 reference metadata bytes (ref_metadata_len bytes).
 */
#ifdef __cplusplus
extern "C" {
#endif

#define NARWHAL_HISTORY_TABLE_BUNDLES_ABI_VERSION 1u

#define NARWHAL_TABLE_KIND_LAYER 1u
#define NARWHAL_TABLE_KIND_GROUP 2u
#define NARWHAL_TABLE_KIND_MATERIAL 3u
#define NARWHAL_TABLE_KIND_LINETYPE 4u
#define NARWHAL_TABLE_KIND_DIMSTYLE 5u
#define NARWHAL_TABLE_KIND_RENDER_CONTENT 6u
#define NARWHAL_TABLE_KIND_EMBEDDED_FILE 7u
#define NARWHAL_TABLE_KIND_INSTANCE_DEF 8u
#define NARWHAL_TABLE_KIND_HATCH_PATTERN 9u
#define NARWHAL_TABLE_KIND_TEXTURE_MAPPING 10u
#define NARWHAL_TABLE_KIND_SECTION_STYLE 11u
#define NARWHAL_TABLE_KIND_DOCUMENT_SETTINGS 12u
#define NARWHAL_TABLE_KIND_DOCUMENT_USER_TEXT 13u

#define NARWHAL_TABLE_BUNDLE_FLAG_DELETED 1u

typedef struct narwhal_history_table_bundles_entry_v1 {
  uint32_t abi_version;        /* must be 1 */
  uint32_t record_size;        /* must be sizeof(this struct) == 72 */
  uint32_t table_kind;         /* nonzero table kind (1..=13) */
  uint32_t archive_family;     /* nonzero archive family / version tag */
  uint32_t index;              /* table slot index */
  uint32_t flags;              /* bit 0 = deleted tombstone; other bits 0 */
  uint8_t uuid[16];            /* 16-byte UUID, never all-zero nil */
  const uint8_t *bytes;        /* exact archive bytes (non-null if bytes_len > 0) */
  uint64_t bytes_len;          /* explicit byte length */
  const uint8_t *ref_metadata; /* optional UTF-8 reference metadata */
  uint64_t ref_metadata_len;   /* explicit byte length */
} narwhal_history_table_bundles_entry_v1_t;

typedef struct narwhal_history_table_bundles_attach_v1 {
  uint32_t abi_version; /* must be 1 */
  uint32_t record_size; /* must be sizeof(this struct) == 48 */
  uint64_t history;     /* existing history handle */
  uint64_t payload;     /* existing payload handle owned by `history` */
  const narwhal_history_table_bundles_entry_v1_t *entries;
  uint64_t entry_count;
  uint64_t entries_byte_len; /* must equal entry_count * 72 (checked) */
} narwhal_history_table_bundles_attach_v1_t;

uint32_t narwhal_history_table_bundles_abi(void); /* 1 */
int32_t narwhal_history_table_bundles_attach_v1(
    const narwhal_history_table_bundles_attach_v1_t *request);
int32_t narwhal_history_table_bundles_acquire_v1(uint64_t history,
                                                 uint64_t payload,
                                                 uint64_t *token);
int64_t narwhal_history_table_bundles_read_v1(uint64_t token, uint8_t *output,
                                              size_t capacity);
int32_t narwhal_history_table_bundles_release_v1(uint64_t token);

#ifdef __cplusplus
}
#endif
#endif
