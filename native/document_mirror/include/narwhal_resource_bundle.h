/* SPDX-License-Identifier: GPL-3.0-or-later */
#ifndef NARWHAL_RESOURCE_BUNDLE_H
#define NARWHAL_RESOURCE_BUNDLE_H

#include <stddef.h>
#include <stdint.h>

/* A1 resources (#671): exact embedded-file/image bundles with bounded ownership.
 *
 * Ownership, admission, and close-and-drain contract (OURS policy):
 *  - Rust owns byte admission, identity/reference records, SHA-256 payload
 *    digests, and C output lifetimes (`narwhal_resource_bundle_*_v1`).
 *  - C++ owns openNURBS `ON_EmbeddedFile` / `ON_Bitmap` / `ONX_Model`
 *    operations (`narwhal_resource_sdk_*_v1`) without requiring CPython
 *    initialization. Neither layer ever reads arbitrary external filesystem
 *    paths to satisfy a missing resource.
 *  - Every input struct and every serialized output record starts with
 *    `{uint32_t abi_version = 1, uint32_t record_size}`.
 *  - Caller-borrowed inputs are validated (ABI version, record size, pointer
 *    alignment, non-null spans, count*size == byte_len, aliasing/overlap,
 *    UTF-8, non-nil UUIDs, flags, archive family, userdata refusal, and
 *    admission budgets) BEFORE any bundle allocation or output write.
 *    Failure behavior: validation/admission failures leave `*token` and
 *    caller payload/entry buffers byte-for-byte untouched. The C++ SDK wrappers
 *    (`narwhal_resource_sdk_*_v1`) may write a NUL-terminated diagnostic message
 *    into non-overlapping `error_out` on failure.
 *  - `extract_v1` and `replace_v1` issue nonzero generation-tagged `uint64_t`
 *    tokens (token 0 is never issued; generations never wrap or reset).
 *  - `read_v1` serves immutable `NWRESB01` bundle bytes under caller-capacity /
 *    query-required-length semantics: returns the required byte length (>= 0)
 *    and copies ONLY when `required <= capacity`. Insufficient capacity
 *    (including `output == NULL, capacity == 0`) leaves `output` untouched.
 *    Errors return negated status codes (`-(status)`).
 *    `narwhal_resource_sdk_replace_3dm_v1` uses the same query/capacity rule
 *    for `out_archive`/`out_len`: sets `*out_len` and returns `OK`, copying
 *    bytes only when `*out_len <= out_capacity`.
 *  - `release_v1` is the single documented release route for a bundle token.
 *    If an active reader holds the bundle, `release_v1` returns `BUSY` without
 *    freeing; retain and retry. Once released, the token is permanently `STALE`.
 *  - `cancel_v1` marks a live bundle token cancelled so subsequent `read_v1`
 *    calls return `-CANCELLED`; `release_v1` still drains and frees it.
 *  - `close_v1` transitions the store to `CLOSING`, immediately rejecting new
 *    `extract_v1`/`replace_v1` acquisitions with `CLOSED` and cancelling live
 *    pending work. While any leased token or active reader remains, `close_v1`
 *    returns `BUSY` without freeing anything (retain/retry, never free under
 *    live leases). Once all leases are drained via `release_v1`, retrying
 *    `close_v1` transitions to `CLOSED` and returns `OK`.
 *  - `open_v1` transitions a drained `CLOSED` store back to `OPEN` without
 *    resetting the monotonic generation counter; returns `BUSY` while `CLOSING`
 *    or if active leases remain (caller must finish `close_v1` -> `CLOSED`).
 *  - Admission budgets bound both retained wire bytes and concurrent in-flight
 *    Rust staging reservations up to `budget_bytes` (default 128 MiB) and
 *    store `HARD_MAX_TOTAL_BYTES` (256 MiB). On the C++ SDK side, input `.3dm`
 *    buffers are bounded at 512 MiB and extracted components are checked
 *    incrementally against `budget_bytes` (openNURBS `.3dm` decompression itself
 *    runs inside `ONX_Model::Read`). Note that openNURBS persists UUID R for
 *    `ON_EmbeddedBitmap` (`Image`) across `.3dm` saves, whereas `ON_EmbeddedFile`
 *    receives a per-load UUID when read from `.3dm` (its filename, archive
 *    index, and payload bytes remain exact).
 *  - No host callbacks are ever invoked under Rust locks. Rust panics and C++
 *    exceptions are caught at every ABI boundary.
 *
 * Serialized bundle layout (`NWRESB01`, all fields little-endian):
 *   Bundle Header (64 bytes):
 *     0..4   uint32_t abi_version (= 1)
 *     4..8   uint32_t record_size (= 64)
 *     8..16  uint8_t  magic[8] ("NWRESB01")
 *    16..24  uint64_t token
 *    24..32  uint64_t source_token (0 for extract_v1; source for replace_v1)
 *    32..40  uint64_t entry_count
 *    40..48  uint64_t reference_count
 *    48..56  uint64_t total_payload_bytes
 *    56..64  uint64_t total_bundle_bytes
 *
 *   Resource Entry Record (112 + component_name_len + filename_len + payload_len):
 *     0..4   uint32_t abi_version (= 1)
 *     4..8   uint32_t record_size
 *     8..12  uint32_t record_kind (= 1)
 *    12..16  uint32_t resource_kind (1 = EmbeddedFile, 2 = Image)
 *    16..20  uint32_t flags (bit 2 = NAME_IS_SET)
 *    20..24  int32_t  index (>= 0)
 *    24..40  uint8_t  id[16] (UUID R, non-nil)
 *    40..44  uint32_t archive_family (0 = loaded, 5 = v5, 8 = v8, 80 = v80)
 *    44..48  uint32_t reserved (= 0)
 *    48..56  uint64_t compressed_length
 *    56..64  uint64_t component_name_len
 *    64..72  uint64_t filename_len
 *    72..80  uint64_t payload_len
 *    80..112 uint8_t  payload_sha256[32]
 *   112..    UTF-8 component_name, UTF-8 filename, exact payload bytes
 *
 *   Resource Reference Record (80 + slot_name_len + texture_filename_len):
 *     0..4   uint32_t abi_version (= 1)
 *     4..8   uint32_t record_size
 *     8..12  uint32_t record_kind (= 2)
 *    12..16  uint32_t ref_kind (1 = MaterialBitmapTexture,
 *                               2 = RenderContentTexture,
 *                               3 = ImageComponentRef)
 *    16..20  uint32_t flags (= 0)
 *    20..24  int32_t  owner_index (>= 0)
 *    24..40  uint8_t  owner_id[16] (UUID M, non-nil)
 *    40..56  uint8_t  resource_id[16] (UUID R, non-nil)
 *    56..60  int32_t  resource_index (>= 0)
 *    60..64  uint32_t reserved (= 0)
 *    64..72  uint64_t slot_name_len
 *    72..80  uint64_t texture_filename_len
 *    80..    UTF-8 slot_name, UTF-8 texture_filename
 */

#ifdef __cplusplus
extern "C" {
#endif

#define NARWHAL_RESOURCE_BUNDLE_ABI_VERSION 1u
#define NARWHAL_RESOURCE_BUNDLE_HEADER_SIZE 64u
#define NARWHAL_RESOURCE_ENTRY_PREFIX_SIZE 112u
#define NARWHAL_RESOURCE_REF_PREFIX_SIZE 80u

#define NARWHAL_RESOURCE_RECORD_ENTRY 1u
#define NARWHAL_RESOURCE_RECORD_REF 2u

#define NARWHAL_RESOURCE_KIND_EMBEDDED_FILE 1u
#define NARWHAL_RESOURCE_KIND_IMAGE 2u

#define NARWHAL_RESOURCE_FLAG_HAS_USERDATA (1u << 0)
#define NARWHAL_RESOURCE_FLAG_ERROR_STATE (1u << 1)
#define NARWHAL_RESOURCE_FLAG_NAME_IS_SET (1u << 2)

#define NARWHAL_RESOURCE_ARCHIVE_LOADED 0u
#define NARWHAL_RESOURCE_ARCHIVE_V5 5u
#define NARWHAL_RESOURCE_ARCHIVE_V8 8u
#define NARWHAL_RESOURCE_ARCHIVE_V80 80u

#define NARWHAL_RESOURCE_REF_MATERIAL_BITMAP 1u
#define NARWHAL_RESOURCE_REF_RENDER_CONTENT_TEXTURE 2u
#define NARWHAL_RESOURCE_REF_IMAGE_COMPONENT 3u

#define NARWHAL_RESOURCE_BUNDLE_OK 0
#define NARWHAL_RESOURCE_BUNDLE_ABSENT 1
#define NARWHAL_RESOURCE_BUNDLE_STALE 2
#define NARWHAL_RESOURCE_BUNDLE_INVALID 3
#define NARWHAL_RESOURCE_BUNDLE_UNSUPPORTED 4
#define NARWHAL_RESOURCE_BUNDLE_LIMIT 5
#define NARWHAL_RESOURCE_BUNDLE_BUSY 6
#define NARWHAL_RESOURCE_BUNDLE_CLOSED 7
#define NARWHAL_RESOURCE_BUNDLE_CANCELLED 8
#define NARWHAL_RESOURCE_BUNDLE_PANIC 9
#define NARWHAL_RESOURCE_BUNDLE_POISONED 10

#define NARWHAL_RESOURCE_LIFECYCLE_OPEN 0u
#define NARWHAL_RESOURCE_LIFECYCLE_CLOSING 1u
#define NARWHAL_RESOURCE_LIFECYCLE_CLOSED 2u

#define NARWHAL_RESOURCE_MAX_ENTRIES 4096u
#define NARWHAL_RESOURCE_MAX_REFS 16384u
#define NARWHAL_RESOURCE_MAX_NAME_BYTES 4096u
#define NARWHAL_RESOURCE_MAX_OPEN_BUNDLES 256u
#define NARWHAL_RESOURCE_DEFAULT_BUNDLE_BUDGET (128ull * 1024ull * 1024ull)
#define NARWHAL_RESOURCE_HARD_MAX_TOTAL_BYTES (256ull * 1024ull * 1024ull)

typedef struct narwhal_resource_entry_input_v1 {
    uint32_t abi_version;        /* must be 1 */
    uint32_t record_size;        /* must be sizeof(this struct) */
    uint32_t resource_kind;      /* 1 = EmbeddedFile, 2 = Image */
    uint32_t flags;              /* HAS_USERDATA / ERROR_STATE / NAME_IS_SET */
    int32_t index;               /* model component index (>= 0) */
    uint32_t archive_family;     /* 0, 5, 8, or 80 */
    uint8_t id[16];              /* non-nil 16-byte UUID R */
    uint64_t compressed_length;  /* 0 when loaded, else exact segment length */
    const uint8_t *component_name;
    uint64_t component_name_len;
    const uint8_t *filename;
    uint64_t filename_len;
    const uint8_t *payload;
    uint64_t payload_len;
} narwhal_resource_entry_input_v1_t;

typedef struct narwhal_resource_ref_input_v1 {
    uint32_t abi_version;        /* must be 1 */
    uint32_t record_size;        /* must be sizeof(this struct) */
    uint32_t ref_kind;           /* 1..=3 */
    uint32_t flags;              /* must be 0 */
    int32_t owner_index;         /* >= 0 */
    int32_t resource_index;      /* >= 0, must match resolved entry index */
    uint8_t owner_id[16];        /* non-nil 16-byte UUID M */
    uint8_t resource_id[16];     /* non-nil 16-byte UUID R */
    const uint8_t *slot_name;
    uint64_t slot_name_len;
    const uint8_t *texture_filename;
    uint64_t texture_filename_len;
} narwhal_resource_ref_input_v1_t;

typedef struct narwhal_resource_bundle_extract_v1 {
    uint32_t abi_version;        /* must be 1 */
    uint32_t record_size;        /* must be sizeof(this struct) */
    uint32_t flags;              /* must be 0 */
    uint32_t reserved;           /* must be 0 */
    uint64_t budget_bytes;       /* 0 = default (128 MiB), else <= 128 MiB */
    const narwhal_resource_entry_input_v1_t *entries;
    uint64_t entry_count;
    uint64_t entries_byte_len;   /* must equal entry_count * sizeof(entry) */
    const narwhal_resource_ref_input_v1_t *references;
    uint64_t reference_count;
    uint64_t references_byte_len;/* must equal reference_count * sizeof(ref) */
} narwhal_resource_bundle_extract_v1_t;

typedef struct narwhal_resource_bundle_replace_v1 {
    uint32_t abi_version;        /* must be 1 */
    uint32_t record_size;        /* must be sizeof(this struct) */
    uint32_t flags;              /* must be 0 */
    uint32_t reserved;           /* must be 0 */
    uint64_t source_token;       /* live token from extract_v1 / replace_v1 */
    uint64_t budget_bytes;       /* 0 = default (128 MiB), else <= 128 MiB */
    const narwhal_resource_entry_input_v1_t *replacements;
    uint64_t replacement_count;
    uint64_t replacements_byte_len; /* must equal replacement_count * sizeof(entry) */
} narwhal_resource_bundle_replace_v1_t;

typedef struct narwhal_resource_bundle_stats_v1 {
    uint32_t abi_version;        /* must be 1 */
    uint32_t record_size;        /* must be sizeof(this struct) */
    uint32_t lifecycle;          /* 0 = OPEN, 1 = CLOSING, 2 = CLOSED */
    uint32_t reserved;
    uint64_t active_bundles;
    uint64_t total_bytes;
    uint64_t budget_bytes;
    uint64_t next_generation;
} narwhal_resource_bundle_stats_v1_t;

uint32_t narwhal_resource_bundle_abi_v1(void);

int32_t narwhal_resource_bundle_extract_v1(
    const narwhal_resource_bundle_extract_v1_t *request,
    uint64_t *token);

int32_t narwhal_resource_bundle_replace_v1(
    const narwhal_resource_bundle_replace_v1_t *request,
    uint64_t *token);

int64_t narwhal_resource_bundle_read_v1(
    uint64_t token,
    uint8_t *output,
    size_t capacity);

int32_t narwhal_resource_bundle_release_v1(uint64_t token);
int32_t narwhal_resource_bundle_cancel_v1(uint64_t token);
int32_t narwhal_resource_bundle_close_v1(void);
int32_t narwhal_resource_bundle_open_v1(void);
int32_t narwhal_resource_bundle_stats_v1(
    narwhal_resource_bundle_stats_v1_t *stats);

/* C++ openNURBS SDK glue (native/document_mirror/resource_bundle.cpp).
 * Requires no CPython initialization; operates solely on caller-provided
 * in-memory .3dm archives and private ONX_Model instances. */
int32_t narwhal_resource_sdk_extract_3dm_v1(
    const uint8_t *archive_bytes,
    size_t archive_len,
    uint64_t budget_bytes,
    uint64_t *token,
    uint8_t *error_out,
    size_t error_cap);

int32_t narwhal_resource_sdk_replace_3dm_v1(
    const uint8_t *archive_bytes,
    size_t archive_len,
    uint64_t bundle_token,
    uint8_t *out_archive,
    size_t out_capacity,
    size_t *out_len,
    uint8_t *error_out,
    size_t error_cap);

int32_t narwhal_resource_sdk_self_test_v1(void);

#ifdef __cplusplus
}
#endif

#endif /* NARWHAL_RESOURCE_BUNDLE_H */
