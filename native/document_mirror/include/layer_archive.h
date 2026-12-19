// SPDX-License-Identifier: GPL-3.0-or-later
#ifndef NARWHAL_DOCUMENT_MIRROR_LAYER_ARCHIVE_H
#define NARWHAL_DOCUMENT_MIRROR_LAYER_ARCHIVE_H

/*
 * A1 Tables: Exact Layer Snapshot and Replacement C ABI (v1).
 *
 * OURS: Admission, bounded-resource, and lifecycle policy for archive-backed
 * layer snapshots and private layer-table replacement plans.
 *
 * Ownership and Borrowing:
 * - All input structs and pointed-to buffers are borrowed for the duration of
 *   the call only and copied into Rust-owned storage before returning a token.
 *   No caller, SDK, or Python pointer is retained across calls.
 * - Successful snapshot/replace calls return an owned, generation-tagged
 *   uint64_t token (never 0). Tokens have exactly one release route:
 *   `narwhal_layer_archive_release_v1` (or `narwhal_layer_archive_store_close_v1`
 *   after all leases on that store have drained).
 * - Never free returned tokens or buffers with a foreign allocator.
 * - Output buffers for `narwhal_layer_archive_read_v1` are caller-owned.
 *   Insufficient capacity returns `NLAR_CAPACITY`, writes `required_bytes`
 *   and `written_bytes = 0` in `out_result`, and leaves `output` bytes untouched.
 *
 * Status Semantics:
 * - `NLAR_OK` (0): operation succeeded.
 * - `NLAR_MALFORMED` (1): null/misaligned pointer, bad record_size, non-zero
 *   reserved field, buffer aliasing/overlap, or count overflow. No writes to
 *   caller output buffers or result structs.
 * - `NLAR_VERSION_MISMATCH` (2): `abi_version != NLAR_ABI_VERSION`. If
 *   `record_size` matches a known v1 request layout and any input span overlaps
 *   `out_result`, `NLAR_MALFORMED` takes precedence with no writes.
 * - `NLAR_CAPACITY` (3): caller `output` buffer smaller than `required_bytes`.
 * - `NLAR_STALE` (4): unknown, expired, or already-released token/store.
 * - `NLAR_BUSY` (5): active lease or in-flight operation prevents release/close.
 *   `NLAR_BUSY` means retain and retry; it NEVER frees the token or store.
 * - `NLAR_FAILED` (6): internal failure or poisoned lock (fail-closed).
 * - `NLAR_CLOSED` (7): store is closing or closed; new acquisitions are rejected.
 * - `NLAR_CANCELLED` (8): token was cancelled before read/completion.
 * - `NLAR_LIMIT` (9): bounded admission limit exceeded.
 * - `NLAR_VALIDATION_FAILED` (10): layer table semantics invalid (see `error_code`).
 *
 * Close-and-Drain Lifecycle:
 * - Closing a store (`narwhal_layer_archive_store_close_v1`) immediately marks
 *   it closing so new snapshot/replace/lease acquisitions fail with `NLAR_CLOSED`,
 *   cancels pending unleased tokens (`NLAR_CANCELLED`), and checks active leases.
 * - While any lease remains active, close returns `NLAR_BUSY` and leaves the
 *   store alive (in closing state) so existing lease holders can finish and
 *   call `narwhal_layer_archive_release_lease_v1`.
 * - Once active leases reach zero, close drains and frees all tokens and
 *   retires the store generation permanently, returning `NLAR_OK`.
 * - No host callbacks are ever invoked under Rust locks, and no Rust panic
 *   ever unwinds across this C ABI.
 */

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define NLAR_ABI_VERSION 1u

/* Primary ABI status codes */
#define NLAR_OK 0
#define NLAR_MALFORMED 1
#define NLAR_VERSION_MISMATCH 2
#define NLAR_CAPACITY 3
#define NLAR_STALE 4
#define NLAR_BUSY 5
#define NLAR_FAILED 6
#define NLAR_CLOSED 7
#define NLAR_CANCELLED 8
#define NLAR_LIMIT 9
#define NLAR_VALIDATION_FAILED 10

/* Validation detail subcodes (`NlarResult.error_code`) */
#define NLAR_ERR_NONE 0u
#define NLAR_ERR_NIL_LAYER_UUID 1u
#define NLAR_ERR_DUPLICATE_UUID 2u
#define NLAR_ERR_DUPLICATE_INDEX 3u
#define NLAR_ERR_INDEX_OUT_OF_RANGE 4u
#define NLAR_ERR_MISSING_PARENT 5u
#define NLAR_ERR_SELF_PARENT 6u
#define NLAR_ERR_PARENT_CYCLE 7u
#define NLAR_ERR_MISSING_CURRENT_LAYER 8u
#define NLAR_ERR_DANGLING_OBJECT_LAYER 9u
#define NLAR_ERR_INVALID_UTF8 10u
#define NLAR_ERR_EMBEDDED_NUL 11u
#define NLAR_ERR_EMPTY_USER_KEY 12u
#define NLAR_ERR_NON_FINITE_VALUE 13u
#define NLAR_ERR_DUPLICATE_USER_KEY 14u
#define NLAR_ERR_INVALID_FLAGS 15u

/* Immutable result kinds (`NlarReadResult.kind`) */
#define NLAR_RESULT_SNAPSHOT 1u
#define NLAR_RESULT_REPLACE 2u

/* Layer flags (`NlarLayerRecord.flags`) */
#define NLAR_FLAG_VISIBLE 1u
#define NLAR_FLAG_LOCKED 2u
#define NLAR_FLAGS_KNOWN (NLAR_FLAG_VISIBLE | NLAR_FLAG_LOCKED)

/* Bounded admission limits (OURS) */
#define NLAR_MAX_LAYERS 16384u
#define NLAR_MAX_SLOTS 65536u
#define NLAR_MAX_OBJECTS 200000u
#define NLAR_MAX_USER_STRINGS_PER_LAYER 4096u
#define NLAR_MAX_NAME_BYTES 4096u
#define NLAR_MAX_USER_TEXT_BYTES 65536u
#define NLAR_MAX_ARCHIVE_BYTES (16u * 1024u * 1024u)
#define NLAR_MAX_TOTAL_BYTES (128u * 1024u * 1024u)
#define NLAR_MAX_ACTIVE_TOKENS 256u
#define NLAR_MAX_RETAINED_BYTES (512u * 1024u * 1024u)
#define NLAR_MAX_OUTPUT_CAPACITY (256u * 1024u * 1024u)

typedef struct {
    uint32_t abi_version;
    uint32_t record_size;
    const uint8_t *key_ptr;
    size_t key_len;
    const uint8_t *value_ptr;
    size_t value_len;
    uint32_t flags;    /* reserved, must be 0 */
    uint32_t reserved; /* must be 0 */
} NlarUserString;

typedef struct {
    uint32_t abi_version;
    uint32_t record_size;
    uint8_t id[16];
    uint8_t parent_id[16];
    uint32_t slot_index;
    uint32_t flags; /* NLAR_FLAG_VISIBLE | NLAR_FLAG_LOCKED */
    uint8_t color_rgba[4];
    uint8_t plot_color_rgba[4];
    int32_t linetype_index;
    int32_t render_material_index;
    double plot_weight;
    const uint8_t *name_ptr;
    size_t name_len;
    const NlarUserString *user_strings_ptr;
    size_t user_string_count;
    const uint8_t *archive_ptr;
    size_t archive_len;
    uint64_t reserved; /* must be 0 */
} NlarLayerRecord;

typedef struct {
    uint32_t abi_version;
    uint32_t record_size;
    uint8_t current_layer_id[16]; /* all-zero = unset/none */
    uint32_t slot_limit;          /* manifest index limit (must exceed max slot_index) */
    uint32_t flags;               /* reserved, must be 0 */
    const NlarLayerRecord *layers_ptr;
    size_t layer_count;
    const int32_t *object_layer_indices_ptr;
    size_t object_layer_index_count;
    uint64_t reserved; /* must be 0 */
} NlarSnapshotRequest;

/*
 * Replacement request.
 * - Token mode (`source_token != 0`): uses the immutable snapshot identified by
 *   `source_token`. `current_layer_id` MUST be all zeros, `slot_limit` and
 *   `layer_count` MUST be 0, and `layers_ptr` MUST be NULL (otherwise returns
 *   `NLAR_MALFORMED` without writes).
 * - Inline mode (`source_token == 0`): validates the caller-supplied
 *   `current_layer_id`, `slot_limit`, and `layers_ptr[0..layer_count]`.
 * - In both modes, `object_layer_indices_ptr[0..object_layer_index_count]` must
 *   describe all object layer references in the target model.
 */
typedef struct {
    uint32_t abi_version;
    uint32_t record_size;
    uint64_t source_token;        /* 0 = inline layers; >0 = snapshot token */
    uint8_t current_layer_id[16]; /* inline mode only; must be all-zero in token mode */
    uint32_t slot_limit;          /* inline mode only; must be 0 in token mode */
    uint32_t flags;               /* reserved, must be 0 */
    const NlarLayerRecord *layers_ptr; /* inline mode only; must be NULL in token mode */
    size_t layer_count;           /* inline mode only; must be 0 in token mode */
    const int32_t *object_layer_indices_ptr;
    size_t object_layer_index_count;
    uint64_t reserved; /* must be 0 */
} NlarReplaceRequest;

typedef struct {
    uint32_t abi_version;
    uint32_t record_size;
    int32_t status;
    uint32_t error_code;
    uint64_t token;
    size_t required_bytes;
    uint64_t reserved;
} NlarResult;

typedef struct {
    uint32_t abi_version;
    uint32_t record_size;
    int32_t status;
    uint32_t kind;
    size_t required_bytes;
    size_t written_bytes;
    uint64_t reserved;
} NlarReadResult;

/* Core v1 exports (default process store) */
int32_t narwhal_layer_archive_snapshot_v1(
    const NlarSnapshotRequest *request,
    NlarResult *out_result);

int32_t narwhal_layer_archive_replace_v1(
    const NlarReplaceRequest *request,
    NlarResult *out_result);

int32_t narwhal_layer_archive_read_v1(
    uint64_t token,
    uint8_t *output,
    size_t capacity,
    NlarReadResult *out_result);

int32_t narwhal_layer_archive_release_v1(uint64_t token);

/* Explicit store, lease, cancel, and close-and-drain lifecycle controls */
int32_t narwhal_layer_archive_store_open_v1(uint64_t *out_store);
int32_t narwhal_layer_archive_store_close_v1(uint64_t store);

int32_t narwhal_layer_archive_store_snapshot_v1(
    uint64_t store,
    const NlarSnapshotRequest *request,
    NlarResult *out_result);

int32_t narwhal_layer_archive_store_replace_v1(
    uint64_t store,
    const NlarReplaceRequest *request,
    NlarResult *out_result);

int32_t narwhal_layer_archive_acquire_lease_v1(uint64_t token);
int32_t narwhal_layer_archive_release_lease_v1(uint64_t token);
int32_t narwhal_layer_archive_cancel_v1(uint64_t token);

#ifdef __cplusplus
}
#endif

#endif /* NARWHAL_DOCUMENT_MIRROR_LAYER_ARCHIVE_H */
