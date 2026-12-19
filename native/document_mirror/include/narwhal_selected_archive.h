/* SPDX-License-Identifier: GPL-3.0-or-later */
#ifndef NARWHAL_SELECTED_ARCHIVE_H
#define NARWHAL_SELECTED_ARCHIVE_H

#include <stddef.h>
#include <stdint.h>

/*
 * A1 IO: Exact selected-object 3DM dependency-closure writer ABI v1 (#665, OURS policy).
 *
 * Ownership, lifetime, and close-and-drain rules:
 *  - Every struct passed across the ABI begins with:
 *      uint32_t abi_version (= 1)
 *      uint32_t record_size (= sizeof(struct))
 *    Unknown versions, mismatched record sizes, null/misaligned pointers, count*size
 *    overflows, invalid UTF-8, nil/duplicate UUIDs, and aliased input/output spans
 *    are rejected before any state mutation or file write.
 *  - All input buffers/pointers are borrowed for the duration of the call only;
 *    `prepare_v1` copies and validates everything it needs into Rust-owned storage.
 *  - `prepare_v1`:
 *      * On admission success: allocates a nonzero generation-tagged `uint64_t` token
 *        into `*token`, stores the immutable closure plan + diagnostics, optionally
 *        writes diagnostics into `diag_output` if capacity permits (leaving
 *        `diag_output` untouched if `diag_capacity < *diag_required`), and returns 0.
 *      * On admission refusal (`REFUSED` / `CORRUPT`) or structural error: allocates NO
 *        token (`*token` is untouched), writes `*diag_required` if non-null, copies
 *        diagnostics into `diag_output` only if `diag_capacity >= *diag_required`,
 *        and returns the nonzero status code.
 *  - `diagnostics_v1`:
 *      * Immutable result read using caller capacity / query-required-length semantics.
 *      * Returns `>= 0` (the required byte length in bytes) on success. Copies into
 *        `output` ONLY when `required <= capacity`; when `capacity < required`
 *        (including `output == NULL && capacity == 0` for a length query), `output`
 *        is left byte-for-byte untouched.
 *      * Returns a negated status code (`< 0`) on error (`-1` ABSENT for unknown,
 *        zero, or released token; `-3` INVALID for null output with nonzero capacity;
 *        `-16` CANCELLED if closing/cancelled).
 *  - `write_v1`:
 *      * Acquires a non-blocking active lease on `token` under the Rust store lock,
 *        verifies `token` is not closing/cancelled and matches `expected_source_revision`
 *        (when flagged), drops all Rust locks, and (when `emitter != NULL`) invokes
 *        `emitter` with the immutable closure plan bytes.
 *      * No host callback is EVER invoked while holding a Rust lock.
 *      * The `emitter` passes produced 3DM bytes back via the Rust-owned `sink`
 *        callback; Rust copies into Rust-owned memory so there are never foreign
 *        allocator frees or borrowed SDK/Python pointers.
 *      * Sink calls MUST be synchronous and serialized (never overlapping/concurrent),
 *        MUST complete before `emitter` returns, and MUST NOT retain `sink_ctx` or
 *        `plan_bytes` after `emitter` returns.
 *      * Validates the 3DM signature (`"3D Geometry File Format "`) and cancellation
 *        state before atomic write (temp file in destination directory + flush/sync +
 *        atomic rename). On any refusal, cancellation, stale revision, or I/O error,
 *        no partial file is published and any existing destination file stays untouched.
 *  - `release_v1` (single documented release/close route):
 *      * Marks `token` as closing + cancelled, rejecting all new `write_v1` and
 *        `diagnostics_v1` acquisitions and signalling cancellation to pending work.
 *      * If any `write_v1` lease is currently in flight (`active_leases > 0`),
 *        returns `NARWHAL_SELECTED_ARCHIVE_BUSY` (15) WITHOUT freeing the token;
 *        the caller MUST retain the token and retry `release_v1` after leases drain.
 *      * Once `active_leases == 0`, frees the token and its pinned payloads and
 *        returns `NARWHAL_SELECTED_ARCHIVE_OK` (0). Subsequent calls return `ABSENT` (1).
 *      * Token 0 is never valid.
 *
 * Status codes:
 *   0  OK         Success.
 *   1  ABSENT     Unknown, zero, or already-released token.
 *   2  REFUSED    Admission refused (missing-master proxy, BinTools without qualified
 *                 exact 3DM conversion, proxy marker on SDK geometry, invalid
 *                 authority digest/pairing, unknown selection).
 *   3  INVALID    Malformed ABI, version/size mismatch, null/misaligned pointer,
 *                 count*size mismatch, aliasing, nil/duplicate UUID, bad UTF-8.
 *   5  LIMIT      Count/size overflow or admission bound exceeded.
 *   6  CORRUPT    Broken table reference or cyclic parent/idef/component graph.
 *   7  PANIC      Caught Rust panic or C++ exception at ABI boundary.
 *   8  POISONED   Internal synchronization state poisoned.
 *  14  STALE      Source revision mismatch (`expected_source_revision` changed).
 *  15  BUSY       Token has active in-flight lease(s); retain token and retry release.
 *  16  CANCELLED  Token is closing or work was cancelled before commit.
 *  17  IO_ERROR   Atomic file staging or rename failed; destination untouched.
 */

#ifdef __cplusplus
extern "C" {
#endif

#define NARWHAL_SELECTED_ARCHIVE_ABI_VERSION 1u

/* Status codes */
#define NARWHAL_SELECTED_ARCHIVE_OK 0
#define NARWHAL_SELECTED_ARCHIVE_ABSENT 1
#define NARWHAL_SELECTED_ARCHIVE_REFUSED 2
#define NARWHAL_SELECTED_ARCHIVE_INVALID 3
#define NARWHAL_SELECTED_ARCHIVE_LIMIT 5
#define NARWHAL_SELECTED_ARCHIVE_CORRUPT 6
#define NARWHAL_SELECTED_ARCHIVE_PANIC 7
#define NARWHAL_SELECTED_ARCHIVE_POISONED 8
#define NARWHAL_SELECTED_ARCHIVE_STALE 14
#define NARWHAL_SELECTED_ARCHIVE_BUSY 15
#define NARWHAL_SELECTED_ARCHIVE_CANCELLED 16
#define NARWHAL_SELECTED_ARCHIVE_IO_ERROR 17

/* Object representations (input) */
#define NARWHAL_SELECTED_ARCHIVE_REPR_SDK_GEOMETRY 1u
#define NARWHAL_SELECTED_ARCHIVE_REPR_MASTER_PROXY 2u
#define NARWHAL_SELECTED_ARCHIVE_REPR_MESH_PROXY_ONLY 3u

/* Geometry authority kinds (input) */
#define NARWHAL_SELECTED_ARCHIVE_AUTHORITY_NONE 0u
#define NARWHAL_SELECTED_ARCHIVE_AUTHORITY_SDK_ARCHIVE 1u
#define NARWHAL_SELECTED_ARCHIVE_AUTHORITY_BINTOOLS_ONLY 2u
#define NARWHAL_SELECTED_ARCHIVE_AUTHORITY_EXACT_3DM_SOLID 3u

/* Object input flags */
#define NARWHAL_SELECTED_ARCHIVE_OBJ_IS_IDEF_MEMBER (1u << 0)
#define NARWHAL_SELECTED_ARCHIVE_OBJ_HAS_DIMSTYLE_OVERRIDE (1u << 1)
#define NARWHAL_SELECTED_ARCHIVE_OBJ_IS_SYSTEM_DIMSTYLE (1u << 2)
#define NARWHAL_SELECTED_ARCHIVE_OBJ_HAS_VALID_RECIPE (1u << 3)
#define NARWHAL_SELECTED_ARCHIVE_OBJ_HAS_UNRESOLVED_RECIPE_REF (1u << 4)
#define NARWHAL_SELECTED_ARCHIVE_OBJ_HAS_PROXY_MARKER (1u << 5)
#define NARWHAL_SELECTED_ARCHIVE_OBJ_HAS_AUTHORITY_SHA256 (1u << 6)

/* Component table kinds */
#define NARWHAL_SELECTED_ARCHIVE_TABLE_RENDER_MATERIAL 1u
#define NARWHAL_SELECTED_ARCHIVE_TABLE_GROUP 2u
#define NARWHAL_SELECTED_ARCHIVE_TABLE_LINE_PATTERN 3u
#define NARWHAL_SELECTED_ARCHIVE_TABLE_DIM_STYLE 4u
#define NARWHAL_SELECTED_ARCHIVE_TABLE_INSTANCE_DEFINITION 5u
#define NARWHAL_SELECTED_ARCHIVE_TABLE_TEXT_STYLE 6u
#define NARWHAL_SELECTED_ARCHIVE_TABLE_HATCH_PATTERN 7u
#define NARWHAL_SELECTED_ARCHIVE_TABLE_IMAGE 8u
#define NARWHAL_SELECTED_ARCHIVE_TABLE_TEXTURE_MAPPING 9u
#define NARWHAL_SELECTED_ARCHIVE_TABLE_SECTION_STYLE 10u
#define NARWHAL_SELECTED_ARCHIVE_TABLE_RENDER_CONTENT 11u
#define NARWHAL_SELECTED_ARCHIVE_TABLE_EMBEDDED_FILE 12u
#define NARWHAL_SELECTED_ARCHIVE_TABLE_LAYER 13u

/* Write request flags */
#define NARWHAL_SELECTED_ARCHIVE_WRITE_CHECK_REVISION (1u << 0)

/* Serialized plan/diagnostics record kinds */
#define NARWHAL_SELECTED_ARCHIVE_REC_REFUSED 1u
#define NARWHAL_SELECTED_ARCHIVE_REC_LAYER 2u
#define NARWHAL_SELECTED_ARCHIVE_REC_COMPONENT 3u
#define NARWHAL_SELECTED_ARCHIVE_REC_OBJECT 4u

/* Refusal reason codes */
#define NARWHAL_SELECTED_ARCHIVE_REASON_UNKNOWN_SELECTION 1u
#define NARWHAL_SELECTED_ARCHIVE_REASON_MISSING_MASTER 2u
#define NARWHAL_SELECTED_ARCHIVE_REASON_BINTOOLS_ONLY 3u
#define NARWHAL_SELECTED_ARCHIVE_REASON_INVALID_PAIRING 4u
#define NARWHAL_SELECTED_ARCHIVE_REASON_PROXY_MARKER 5u
#define NARWHAL_SELECTED_ARCHIVE_REASON_UNRESOLVED_RECIPE 6u
#define NARWHAL_SELECTED_ARCHIVE_REASON_UNSUPPORTED_REPR 7u
#define NARWHAL_SELECTED_ARCHIVE_REASON_CORRUPT_REF 8u
#define NARWHAL_SELECTED_ARCHIVE_REASON_CYCLE 9u

/* Outcome flags in NARWHAL_SELECTED_ARCHIVE_REC_OBJECT */
#define NARWHAL_SELECTED_ARCHIVE_OUT_HAS_AUTHORITY (1u << 0)
#define NARWHAL_SELECTED_ARCHIVE_OUT_KEEP_RECIPE (1u << 1)
#define NARWHAL_SELECTED_ARCHIVE_OUT_IS_IDEF_MEMBER (1u << 2)
#define NARWHAL_SELECTED_ARCHIVE_OUT_HAS_DIMSTYLE_OVERRIDE (1u << 3)

typedef struct narwhal_selected_archive_object_input_v1 {
  uint32_t abi_version; /* must be 1 */
  uint32_t record_size; /* must be sizeof(this struct) */
  uint8_t uuid[16];
  uint8_t layer_uuid[16];
  uint8_t material_uuid[16];
  uint8_t linetype_uuid[16];
  uint8_t dimstyle_uuid[16];
  uint8_t instance_def_uuid[16];
  uint8_t hatch_pattern_uuid[16];
  uint8_t texture_mapping_uuid[16];
  uint8_t section_style_uuid[16];
  int32_t source_layer_index;
  int32_t source_material_index;
  int32_t source_linetype_index;
  uint32_t representation;
  uint32_t authority_kind;
  uint32_t flags;
  uint64_t master_generation;
  uint8_t paired_object_uuid[16];
  uint8_t authority_sha256[32];
  const uint8_t *master_key;
  uint64_t master_key_len;
  const uint8_t *recipe_json;
  uint64_t recipe_json_len;
  const uint8_t *authority_bytes;
  uint64_t authority_bytes_len;
  const uint8_t *user_strings_utf8;
  uint64_t user_strings_len;
} narwhal_selected_archive_object_input_v1_t;

typedef struct narwhal_selected_archive_layer_input_v1 {
  uint32_t abi_version; /* must be 1 */
  uint32_t record_size; /* must be sizeof(this struct) */
  uint8_t uuid[16];
  uint8_t parent_layer_uuid[16];
  uint8_t material_uuid[16];
  uint8_t linetype_uuid[16];
  uint8_t section_style_uuid[16];
  int32_t source_index;
  int32_t source_linetype_index; /* -1 or 0 = default/none; < -1 = built-in negative linetype */
  const uint8_t *name_utf8;
  uint64_t name_len;
} narwhal_selected_archive_layer_input_v1_t;

typedef struct narwhal_selected_archive_component_input_v1 {
  uint32_t abi_version; /* must be 1 */
  uint32_t record_size; /* must be sizeof(this struct) */
  uint32_t table_kind;
  int32_t source_index;
  uint8_t uuid[16];
  uint8_t parent_uuid[16];
  uint8_t extra_uuid[16];
  const uint8_t *name_utf8;
  uint64_t name_len;
} narwhal_selected_archive_component_input_v1_t;

typedef struct narwhal_selected_archive_object_group_v1 {
  uint32_t abi_version; /* must be 1 */
  uint32_t record_size; /* must be sizeof(this struct) */
  uint8_t object_uuid[16];
  uint8_t group_uuid[16];
} narwhal_selected_archive_object_group_v1_t;

typedef struct narwhal_selected_archive_idef_member_v1 {
  uint32_t abi_version; /* must be 1 */
  uint32_t record_size; /* must be sizeof(this struct) */
  uint8_t instance_def_uuid[16];
  uint8_t member_object_uuid[16];
} narwhal_selected_archive_idef_member_v1_t;

typedef struct narwhal_selected_archive_prepare_request_v1 {
  uint32_t abi_version; /* must be 1 */
  uint32_t record_size; /* must be sizeof(this struct) */
  uint64_t source_revision;
  const uint8_t *selected_uuids;
  uint64_t selected_count;
  uint64_t selected_byte_len;
  const narwhal_selected_archive_object_input_v1_t *objects;
  uint64_t object_count;
  uint64_t object_byte_len;
  const narwhal_selected_archive_layer_input_v1_t *layers;
  uint64_t layer_count;
  uint64_t layer_byte_len;
  const narwhal_selected_archive_component_input_v1_t *components;
  uint64_t component_count;
  uint64_t component_byte_len;
  const narwhal_selected_archive_object_group_v1_t *object_groups;
  uint64_t object_group_count;
  uint64_t object_group_byte_len;
  const narwhal_selected_archive_idef_member_v1_t *idef_members;
  uint64_t idef_member_count;
  uint64_t idef_member_byte_len;
} narwhal_selected_archive_prepare_request_v1_t;

typedef int32_t (*narwhal_selected_archive_sink_fn)(void *sink_ctx,
                                                    const uint8_t *bytes,
                                                    size_t len);

typedef int32_t (*narwhal_selected_archive_emit_fn)(
    void *emitter_ctx, const uint8_t *plan_bytes, size_t plan_len,
    narwhal_selected_archive_sink_fn sink, void *sink_ctx);

typedef struct narwhal_selected_archive_write_request_v1 {
  uint32_t abi_version; /* must be 1 */
  uint32_t record_size; /* must be sizeof(this struct) */
  uint64_t expected_source_revision;
  uint32_t flags;
  uint32_t reserved;
  const uint8_t *destination_path;
  uint64_t destination_path_len;
  const uint8_t *archive_bytes;
  uint64_t archive_bytes_len;
  narwhal_selected_archive_emit_fn emitter;
  void *emitter_ctx;
} narwhal_selected_archive_write_request_v1_t;

/*
 * Serialized plan/diagnostics record layout (little-endian):
 *   Header (64 bytes):
 *     0..4   uint32_t abi_version (= 1)
 *     4..8   uint32_t record_size (= 64)
 *     8..16  uint64_t token (0 on refusal)
 *    16..20  int32_t  status
 *    20..24  uint32_t flags (= 0)
 *    24..32  uint64_t source_revision
 *    32..40  uint64_t included_object_count
 *    40..48  uint64_t included_layer_count
 *    48..56  uint64_t included_component_count
 *    56..64  uint64_t refused_count
 *
 *   Refused record (kind=1, 40 + reason_len bytes):
 *     0..4   uint32_t abi_version (= 1)
 *     4..8   uint32_t record_size
 *     8..12  uint32_t kind (= 1)
 *    12..16  uint32_t reason_code
 *    16..32  uint8_t  uuid[16]
 *    32..40  uint64_t reason_len
 *    40..    uint8_t  reason_utf8[reason_len]
 *
 *   Included layer record (kind=2, 48 bytes):
 *     0..4   uint32_t abi_version (= 1)
 *     4..8   uint32_t record_size (= 48)
 *     8..12  uint32_t kind (= 2)
 *    12..16  int32_t  source_index
 *    16..32  uint8_t  uuid[16]
 *    32..36  int32_t  remapped_index
 *    36..40  int32_t  remapped_parent_index (-1 if root)
 *    40..44  int32_t  remapped_material_index (-1 if none)
 *    44..48  int32_t  remapped_linetype_index (-1 if none; < -1 preserves built-in)
 *
 *   Included component record (kind=3, 48 bytes):
 *     0..4   uint32_t abi_version (= 1)
 *     4..8   uint32_t record_size (= 48)
 *     8..12  uint32_t kind (= 3)
 *    12..16  uint32_t table_kind
 *    16..32  uint8_t  uuid[16]
 *    32..36  int32_t  source_index
 *    36..40  int32_t  remapped_index (-1 if unindexed)
 *    40..48  uint64_t reserved (= 0)
 *
 *   Included object record (kind=4, 88 + group_count*4 + master_key_len +
 *                           recipe_len + authority_len bytes):
 *     0..4   uint32_t abi_version (= 1)
 *     4..8   uint32_t record_size
 *     8..12  uint32_t kind (= 4)
 *    12..16  uint32_t flags
 *    16..32  uint8_t  uuid[16]
 *    32..36  uint32_t representation
 *    36..40  uint32_t authority_kind
 *    40..44  int32_t  remapped_layer_index
 *    44..48  int32_t  remapped_material_index (-1 if none)
 *    48..52  int32_t  remapped_linetype_index (-1 if none; < -1 preserves built-in)
 *    52..56  uint32_t group_count
 *    56..64  uint64_t master_generation
 *    64..72  uint64_t master_key_len
 *    72..80  uint64_t recipe_len
 *    80..88  uint64_t authority_len
 *    88..    int32_t  remapped_group_indices[group_count]
 *            uint8_t  master_key[master_key_len]
 *            uint8_t  recipe[recipe_len]
 *            uint8_t  authority[authority_len]
 */

int32_t narwhal_selected_archive_prepare_v1(
    const narwhal_selected_archive_prepare_request_v1_t *request,
    uint64_t *token, uint8_t *diag_output, size_t diag_capacity,
    size_t *diag_required);

int32_t narwhal_selected_archive_write_v1(
    uint64_t token,
    const narwhal_selected_archive_write_request_v1_t *request);

int64_t narwhal_selected_archive_diagnostics_v1(uint64_t token, uint8_t *output,
                                                size_t capacity);

int32_t narwhal_selected_archive_release_v1(uint64_t token);

#ifdef __cplusplus
}
#endif

#endif /* NARWHAL_SELECTED_ARCHIVE_H */
