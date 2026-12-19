/* SPDX-License-Identifier: GPL-3.0-or-later */
#ifndef NARWHAL_MATERIAL_ARCHIVE_H
#define NARWHAL_MATERIAL_ARCHIVE_H

#include <stddef.h>
#include <stdint.h>

/* A1 tables: exact material archives and transactional reference-safe replacement
 * (#668, OURS admission and lifetime policy).
 *
 * Ownership, capacity, status, and close-and-drain contract:
 *  - Every request/input struct begins with {uint32_t abi_version, uint32_t record_size}.
 *    Callers must set abi_version = NARWHAL_MATERIAL_ARCHIVE_ABI_VERSION (1) and
 *    record_size = sizeof(the struct). Unknown versions, mismatched sizes, null/unaligned
 *    pointers, overlapping input/output spans, invalid UTF-8, count/size overflows, nil or
 *    duplicate UUIDs, negative/duplicate/out-of-range slot indices, invalid material
 *    source modes, and empty archives are refused BEFORE any state change or output write.
 *  - Input pointers and buffers are borrowed for the duration of the call only; the
 *    producer copies all admitted bytes before returning. No SDK or Python pointer is ever
 *    retained or freed across the ABI.
 *  - snapshot_v1 and replace_v1 write a nonzero generation-tagged token to *token ONLY on
 *    OK (0). On any failure, *token is left untouched and no archive entry is published.
 *  - replace_v1 validates reference safety transactionally before publishing: any layer
 *    RenderMaterialIndex >= 0 or object MaterialIndex >= 0 that does not resolve to an
 *    active slot in the replacement material table is refused with DANGLING_REF (16),
 *    leaving source state unchanged and publishing no replacement token. Logical slots are
 *    preserved verbatim (including gaps); slots are never silently renumbered.
 *  - read_v1 returns the required byte length (>= 0) on success or capacity query, copying
 *    into output ONLY when required_len <= capacity. When capacity < required_len
 *    (including output == NULL && capacity == 0), output is left byte-for-byte untouched
 *    and the required byte length is returned. Maximum accepted capacity is 512 MiB
 *    (536870912 bytes); larger capacities or (output == NULL && capacity != 0) return
 *    -NARWHAL_MATERIAL_ARCHIVE_INVALID (-3) without copying. Other errors return their
 *    negated status code.
 *  - release_v1 is the single documented close-and-drain release route for tokens:
 *    1) Marks the token closing and cancelled, immediately rejecting any new read_v1 or
 *       replace_v1 acquisitions with CANCELLED (17) and cancelling in-flight replacements
 *       before commit.
 *    2) If any reader/replacement lease is currently active, returns BUSY (15) WITHOUT
 *       freeing the token or its owned buffers. Caller must retain the token and retry
 *       release_v1 once active leases drain.
 *    3) Once active leases reach 0, frees the entry and returns OK (0). Subsequent
 *       release_v1 or read_v1 calls on the retired/stale token report ABSENT (1 / -1).
 *    Token 0 is never valid.
 *
 * Status codes (int32_t):
 *   0  NARWHAL_MATERIAL_ARCHIVE_OK
 *   1  NARWHAL_MATERIAL_ARCHIVE_ABSENT
 *   2  NARWHAL_MATERIAL_ARCHIVE_GENERATION_MISMATCH
 *   3  NARWHAL_MATERIAL_ARCHIVE_INVALID
 *   5  NARWHAL_MATERIAL_ARCHIVE_LIMIT
 *   6  NARWHAL_MATERIAL_ARCHIVE_CORRUPT
 *   7  NARWHAL_MATERIAL_ARCHIVE_PANIC
 *   8  NARWHAL_MATERIAL_ARCHIVE_POISONED
 *  14  NARWHAL_MATERIAL_ARCHIVE_STALE
 *  15  NARWHAL_MATERIAL_ARCHIVE_BUSY
 *  16  NARWHAL_MATERIAL_ARCHIVE_DANGLING_REF
 *  17  NARWHAL_MATERIAL_ARCHIVE_CANCELLED
 *
 * Serialized output stream layout (little-endian, produced by read_v1):
 *   Every record begins with {uint32_t abi_version = 1, uint32_t record_size}.
 *   Header (64 bytes):
 *     0..4   abi_version (1)
 *     4..8   record_size (64)
 *     8..16  token (u64)
 *    16..24  generation (u64)
 *    24..28  stream_kind (u32: 1 = snapshot, 2 = replacement)
 *    28..32  manifest_limit (u32)
 *    32..40  material_count (u64)
 *    40..48  layer_ref_count (u64)
 *    48..56  object_ref_count (u64)
 *    56..64  reserved (0)
 *   Material record (80 + name_len + archive_len bytes), sorted by slot_index:
 *     0..4   abi_version (1)
 *     4..8   record_size (80 + name_len + archive_len)
 *     8..12  record_kind (1)
 *    12..16  slot_index (i32 >= 0)
 *    16..32  material_id[16]
 *    32..40  name_len (u64)
 *    40..48  archive_len (u64)
 *    48..80  archive_sha256[32]
 *    80..    UTF-8 name bytes (name_len), then exact ON_Material archive bytes (archive_len)
 *   Layer reference record (40 bytes):
 *     0..4   abi_version (1)
 *     4..8   record_size (40)
 *     8..12  record_kind (2)
 *    12..16  layer_index (i32 >= 0)
 *    16..20  material_index (i32: -1 or active slot_index)
 *    20..24  reserved (0)
 *    24..40  layer_id[16]
 *   Object reference record (48 bytes):
 *     0..4   abi_version (1)
 *     4..8   record_size (48)
 *     8..12  record_kind (3)
 *    12..16  layer_index (i32: -1 or >= 0)
 *    16..20  material_index (i32: -1 or active slot_index)
 *    20..24  material_source (u32: 0=FromLayer, 1=FromObject, 2=FromParent)
 *    24..32  reserved (0)
 *    32..48  object_id[16]
 */

#ifdef __cplusplus
extern "C" {
#endif

#define NARWHAL_MATERIAL_ARCHIVE_ABI_VERSION 1u

#define NARWHAL_MATERIAL_ARCHIVE_OK 0
#define NARWHAL_MATERIAL_ARCHIVE_ABSENT 1
#define NARWHAL_MATERIAL_ARCHIVE_GENERATION_MISMATCH 2
#define NARWHAL_MATERIAL_ARCHIVE_INVALID 3
#define NARWHAL_MATERIAL_ARCHIVE_LIMIT 5
#define NARWHAL_MATERIAL_ARCHIVE_CORRUPT 6
#define NARWHAL_MATERIAL_ARCHIVE_PANIC 7
#define NARWHAL_MATERIAL_ARCHIVE_POISONED 8
#define NARWHAL_MATERIAL_ARCHIVE_STALE 14
#define NARWHAL_MATERIAL_ARCHIVE_BUSY 15
#define NARWHAL_MATERIAL_ARCHIVE_DANGLING_REF 16
#define NARWHAL_MATERIAL_ARCHIVE_CANCELLED 17

#define NARWHAL_MATERIAL_SOURCE_FROM_LAYER 0u
#define NARWHAL_MATERIAL_SOURCE_FROM_OBJECT 1u
#define NARWHAL_MATERIAL_SOURCE_FROM_PARENT 2u
#define NARWHAL_MATERIAL_UNSET_INDEX (-1)

#define NARWHAL_MATERIAL_ARCHIVE_FLAG_INHERIT_SOURCE_REFS 1u

typedef struct narwhal_material_archive_entry_v1 {
    uint32_t abi_version;    /* must be 1 */
    uint32_t record_size;    /* must be sizeof(narwhal_material_archive_entry_v1_t) */
    int32_t slot_index;      /* >= 0, exact logical material table slot */
    uint32_t flags;          /* reserved, must be 0 */
    uint8_t material_id[16]; /* non-nil unique 16-byte UUID */
    const uint8_t *name;     /* optional UTF-8 material name (no interior NUL) */
    uint64_t name_len;
    const uint8_t *archive;  /* non-empty exact ON_Material archive bytes */
    uint64_t archive_len;
} narwhal_material_archive_entry_v1_t;

typedef struct narwhal_material_layer_ref_v1 {
    uint32_t abi_version;    /* must be 1 */
    uint32_t record_size;    /* must be sizeof(narwhal_material_layer_ref_v1_t) */
    int32_t layer_index;     /* >= 0 */
    int32_t material_index;  /* -1 (unset) or >= 0 (active slot_index) */
    uint8_t layer_id[16];    /* non-nil unique 16-byte UUID */
} narwhal_material_layer_ref_v1_t;

typedef struct narwhal_material_object_ref_v1 {
    uint32_t abi_version;    /* must be 1 */
    uint32_t record_size;    /* must be sizeof(narwhal_material_object_ref_v1_t) */
    int32_t layer_index;     /* -1 or >= 0 */
    int32_t material_index;  /* -1 (unset) or >= 0 (active slot_index) */
    uint32_t material_source;/* 0=FromLayer, 1=FromObject, 2=FromParent */
    uint32_t flags;          /* reserved, must be 0 */
    uint8_t object_id[16];   /* non-nil unique 16-byte UUID */
} narwhal_material_object_ref_v1_t;

typedef struct narwhal_material_archive_snapshot_request_v1 {
    uint32_t abi_version;    /* must be 1 */
    uint32_t record_size;    /* must be sizeof(narwhal_material_archive_snapshot_request_v1_t) */
    uint32_t manifest_limit; /* RenderMaterial ComponentIndexLimit (> max slot_index) */
    uint32_t flags;          /* reserved, must be 0 */
    uint64_t generation;     /* caller/document generation tag (0 -> auto) */
    const narwhal_material_archive_entry_v1_t *materials;
    uint64_t material_count;
    const narwhal_material_layer_ref_v1_t *layer_refs;
    uint64_t layer_ref_count;
    const narwhal_material_object_ref_v1_t *object_refs;
    uint64_t object_ref_count;
} narwhal_material_archive_snapshot_request_v1_t;

typedef struct narwhal_material_archive_replace_request_v1 {
    uint32_t abi_version;              /* must be 1 */
    uint32_t record_size;              /* must be sizeof(narwhal_material_archive_replace_request_v1_t) */
    uint32_t target_manifest_limit;    /* RenderMaterial ComponentIndexLimit (> max slot_index) */
    uint32_t flags;                    /* bit 0: NARWHAL_MATERIAL_ARCHIVE_FLAG_INHERIT_SOURCE_REFS */
    uint64_t source_token;             /* optional source snapshot token (required if bit 0 set) */
    uint64_t expected_source_generation; /* if != 0 and source_token != 0, must match or STALE */
    const narwhal_material_archive_entry_v1_t *materials;
    uint64_t material_count;
    const narwhal_material_layer_ref_v1_t *layer_refs;
    uint64_t layer_ref_count;
    const narwhal_material_object_ref_v1_t *object_refs;
    uint64_t object_ref_count;
} narwhal_material_archive_replace_request_v1_t;

uint32_t narwhal_material_archive_abi(void);

int32_t narwhal_material_archive_snapshot_v1(
    const narwhal_material_archive_snapshot_request_v1_t *request,
    uint64_t *token);

int32_t narwhal_material_archive_replace_v1(
    const narwhal_material_archive_replace_request_v1_t *request,
    uint64_t *token);

int64_t narwhal_material_archive_read_v1(
    uint64_t token,
    uint8_t *output,
    size_t capacity);

int32_t narwhal_material_archive_release_v1(uint64_t token);

#ifdef __cplusplus
}
#endif

#endif /* NARWHAL_MATERIAL_ARCHIVE_H */
