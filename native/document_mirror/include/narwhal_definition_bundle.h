/* SPDX-License-Identifier: GPL-3.0-or-later */
#ifndef NARWHAL_DEFINITION_BUNDLE_H
#define NARWHAL_DEFINITION_BUNDLE_H

#include <stddef.h>
#include <stdint.h>

/* Exact block-definition/member closure bundle ABI v1 (#670, OURS policy).
 *
 * Offline SDK/archive foundation:
 *  - Pure-Rust policy validates ABI versions/sizes, span bounds/aliasing,
 *    UTF-8 names, finite 4x4 transforms, non-nil duplicate-free 16-byte UUIDs,
 *    transitive definition/member closure, acyclic definition nesting, and
 *    emits/validates self-contained immutable C v1 record streams with SHA-256
 *    payload integrity.
 *  - SDK openNURBS operations (ON_InstanceDefinition, ON_ModelGeometryComponent,
 *    ON_InstanceRef, archives, userdata/goo) stay in C++ glue (`definition_bundle.cpp`).
 *    No parallel block geometry engine and no live document authority.
 *
 *  - Layer indices (`layer_index`) and object-sourced table indices (such as
 *    `m_material_index` when `MaterialSource() == ON::material_from_object`)
 *    assume aligned component tables between source and private target models
 *    (`layer_index == 0` is the default layer; target models must contain any
 *    non-negative referenced layer or object-sourced material index).
 *
 * Caller storage requirements:
 *  - Callers must pass initialized, readable request and input storage and
 *    exclusive, writable output storage (`token`, `error_out`, `error_len`,
 *    `offending_id`, and `read_v1`'s `output`). Both input and output storage
 *    must remain live, and callers must not mutate input spans, for the entire
 *    duration of any C ABI call. Rust checks nullness, alignment, arithmetic
 *    bounds, and span non-overlap; it cannot probe OS page validity.
 *
 * Ownership, lifetime, and close-and-drain:
 *  - `extract_v1` and `replace_v1` borrow caller input spans for the call only,
 *    copy admitted inputs into Rust-owned storage, and publish a nonzero
 *    generation-tagged `uint64_t` token. On any failure `*token` is untouched
 *    and no entry is allocated.
 *  - `read_v1` serves immutable C v1 records using caller-capacity semantics:
 *    it returns the required byte length (`>= 0`) and copies ONLY when
 *    `capacity >= required_len` and `output != NULL`. Insufficient capacity
 *    (including `output == NULL, capacity == 0` length queries) leaves `output`
 *    byte-for-byte untouched. Dead/invalid tokens return a negated status (`< 0`).
 *  - `lease_acquire_v1` / `lease_release_v1` track active external leases on a
 *    token; `cancel_v1` cancels pending use (refusing subsequent `read_v1`,
 *    `lease_acquire_v1`, and token-based `replace_v1` with `CANCELLED`).
 *  - `release_v1` is the single documented release route for every token:
 *    calling `release_v1(token)` transitions the token to `CLOSING` (rejecting
 *    new `lease_acquire_v1`, `read_v1`, and token-based `replace_v1` with
 *    `CLOSED`, and cancelling pending work). If active external leases or
 *    already-admitted `read_v1` copies remain (`> 0`), `release_v1` leaves the
 *    entry alive and returns `BUSY` (caller MUST retain the token and retry
 *    `release_v1` after leases and in-flight reads drain — `BUSY` never frees).
 *    Once active leases and in-flight reads reach 0, `release_v1` drains and
 *    frees the entry (`OK`), serving as a barrier before freeing the entry
 *    (no further `read_v1` writes to caller buffers can occur after `OK`).
 *    Subsequent calls on the freed token return `ABSENT` (or `STALE` if its
 *    slot has since been reused with a newer generation).
 *
 * Status codes (`int32_t`):
 *   0  OK              Success
 *   1  ABSENT          Unknown, 0, or already-released token/lease
 *   2  STALE           Token generation mismatch (slot reused after release)
 *   3  INVALID         Null/misaligned pointer, ABI/record_size mismatch,
 *                      aliasing overlap, nil/duplicate UUID, invalid UTF-8,
 *                      non-finite transform, count/byte-length mismatch
 *   4  LIMIT           Count/arithmetic overflow or bounded admission limit
 *   5  MISSING_MEMBER  Definition references missing member object UUID, or
 *                      instance/root references missing definition UUID
 *   6  CYCLE           Cyclic definition nesting (e.g. D -> D2 -> D)
 *   7  CORRUPT         Corrupt C v1 bundle framing or SHA-256 mismatch
 *   8  BUSY            Active leases remain during release_v1; retain & retry
 *   9  CLOSED          Token is closing; rejects new acquisitions/reads
 *  10  CANCELLED       Token was cancelled
 *  11  PANIC           Rust panic or C++ exception caught at ABI boundary
 *  12  POISONED        Internal lock poisoned
 *
 * Binary C v1 record layouts (little-endian; every record begins with
 * `{ uint32_t abi_version = 1; uint32_t record_size; uint32_t kind; uint32_t flags; }`):
 *
 *  1. Bundle stream (`extract_v1` -> `read_v1`):
 *     - BundleHeader (kind=1, size=88):
 *         0..4   abi_version (=1)
 *         4..8   record_size (=88)
 *         8..12  kind (=1)
 *        12..16  flags (=0)
 *        16..24  token (u64)
 *        24..32  definition_count (u64)
 *        32..40  member_count (u64)
 *        40..48  instance_count (u64)
 *        48..56  total_bytes (u64)
 *        56..88  payload_sha256[32] (SHA-256 of bytes[88..total_bytes])
 *     - Definition records (kind=2, topological dependency order, prefix=64):
 *         0..4   abi_version (=1)
 *         4..8   record_size (=64 + member_count*16 + name_len + archive_len)
 *         8..12  kind (=2)
 *        12..16  flags (=0)
 *        16..32  id[16]
 *        32..36  index (i32)
 *        36..40  reserved (=0)
 *        40..48  member_count (u64)
 *        48..56  name_len (u64)
 *        56..64  archive_len (u64)
 *        followed by: member_ids[member_count * 16], name[name_len], archive[archive_len]
 *     - Member records (kind=3, prefix=208) and Instance records (kind=4, prefix=208):
 *         0..4   abi_version (=1)
 *         4..8   record_size (=208 + geometry_len + attributes_len)
 *         8..12  kind (=3 Member, =4 Instance)
 *        12..16  flags (bit 0 = NARWHAL_DEF_BUNDLE_OBJ_FLAG_INSTANCE_REF)
 *        16..32  id[16]
 *        32..48  ref_def_id[16] (non-nil if FLAG_INSTANCE_REF, else all zeros)
 *        48..52  index (i32)
 *        52..56  layer_index (i32)
 *        56..60  mode (u32)
 *        60..64  reserved (=0)
 *        64..192 xform[16] (16 IEEE-754 doubles, row-major 4x4 matrix)
 *       192..200 geometry_len (u64)
 *       200..208 attributes_len (u64)
 *        followed by: geometry[geometry_len], attributes[attributes_len]
 *
 *  2. Replacement plan stream (`replace_v1` -> `read_v1`):
 *     - ReplaceHeader (kind=10, size=96):
 *         0..4   abi_version (=1)
 *         4..8   record_size (=96)
 *         8..12  kind (=10)
 *        12..16  flags
 *        16..24  token (u64)
 *        24..32  remove_count (u64)
 *        32..40  member_count (u64)
 *        40..48  definition_count (u64)
 *        48..56  instance_count (u64)
 *        56..64  total_bytes (u64)
 *        64..96  payload_sha256[32] (SHA-256 of bytes[96..total_bytes])
 *     - Remove records (kind=5, size=32; object removals in caller order first,
 *       then definition removals in caller order):
 *         0..4   abi_version (=1)
 *         4..8   record_size (=32)
 *         8..12  kind (=5)
 *        12..16  target_kind (1=Object, 2=Definition)
 *        16..32  id[16]
 *     - Followed by `member_count` Member records (kind=3),
 *       `definition_count` Definition records (kind=2, topological order),
 *       and `instance_count` Instance records (kind=4).
 */

#ifdef __cplusplus
extern "C" {
#endif

#define NARWHAL_DEFINITION_BUNDLE_ABI_VERSION 1u

#define NARWHAL_DEF_BUNDLE_OK 0
#define NARWHAL_DEF_BUNDLE_ABSENT 1
#define NARWHAL_DEF_BUNDLE_STALE 2
#define NARWHAL_DEF_BUNDLE_INVALID 3
#define NARWHAL_DEF_BUNDLE_LIMIT 4
#define NARWHAL_DEF_BUNDLE_MISSING_MEMBER 5
#define NARWHAL_DEF_BUNDLE_CYCLE 6
#define NARWHAL_DEF_BUNDLE_CORRUPT 7
#define NARWHAL_DEF_BUNDLE_BUSY 8
#define NARWHAL_DEF_BUNDLE_CLOSED 9
#define NARWHAL_DEF_BUNDLE_CANCELLED 10
#define NARWHAL_DEF_BUNDLE_PANIC 11
#define NARWHAL_DEF_BUNDLE_POISONED 12

#define NARWHAL_DEF_BUNDLE_KIND_HEADER 1u
#define NARWHAL_DEF_BUNDLE_KIND_DEFINITION 2u
#define NARWHAL_DEF_BUNDLE_KIND_MEMBER 3u
#define NARWHAL_DEF_BUNDLE_KIND_INSTANCE 4u
#define NARWHAL_DEF_BUNDLE_KIND_REMOVE 5u
#define NARWHAL_DEF_BUNDLE_KIND_REPLACE_HEADER 10u

#define NARWHAL_DEF_BUNDLE_OBJ_FLAG_INSTANCE_REF 1u
/* Clear all caller-supplied existing definitions and block-related objects
 * (idef_object / instance_ref); SDK helpers filter existing_obj_ids so
 * unrelated scene geometry survives. */
#define NARWHAL_DEF_BUNDLE_REPLACE_FLAG_ALL 1u

#define NARWHAL_DEF_BUNDLE_REMOVE_TARGET_OBJECT 1u
#define NARWHAL_DEF_BUNDLE_REMOVE_TARGET_DEFINITION 2u

typedef struct narwhal_definition_bundle_definition_input_v1 {
  uint32_t abi_version; /* must be 1 */
  uint32_t record_size; /* must be sizeof(this struct) */
  uint8_t id[16];       /* non-nil definition UUID */
  int32_t index;        /* source component index */
  uint32_t flags;       /* must be 0 */
  const uint8_t *name;  /* UTF-8 bytes */
  uint64_t name_len;
  const uint8_t *member_ids; /* member_count * 16 bytes */
  uint64_t member_count;
  uint64_t member_byte_len;  /* must equal member_count * 16 */
  const uint8_t *archive;    /* exact ON_InstanceDefinition archive */
  uint64_t archive_len;
} narwhal_definition_bundle_definition_input_v1_t;

typedef struct narwhal_definition_bundle_object_input_v1 {
  uint32_t abi_version; /* must be 1 */
  uint32_t record_size; /* must be sizeof(this struct) */
  uint8_t id[16];       /* non-nil object UUID */
  uint8_t ref_def_id[16]; /* target definition UUID when FLAG_INSTANCE_REF */
  int32_t index;
  int32_t layer_index;
  uint32_t mode;        /* openNURBS ON::object_mode */
  uint32_t flags;       /* bit 0: NARWHAL_DEF_BUNDLE_OBJ_FLAG_INSTANCE_REF */
  double xform[16];     /* row-major 4x4 transform matrix */
  const uint8_t *geometry;
  uint64_t geometry_len;
  const uint8_t *attributes;
  uint64_t attributes_len;
} narwhal_definition_bundle_object_input_v1_t;

typedef struct narwhal_definition_bundle_extract_request_v1 {
  uint32_t abi_version; /* must be 1 */
  uint32_t record_size; /* must be sizeof(this struct) */
  uint32_t flags;       /* must be 0 */
  uint32_t reserved;    /* must be 0 */
  const narwhal_definition_bundle_definition_input_v1_t *definitions;
  uint64_t definition_count;
  const narwhal_definition_bundle_object_input_v1_t *members;
  uint64_t member_count;
  const narwhal_definition_bundle_object_input_v1_t *instances;
  uint64_t instance_count;
  const uint8_t *root_def_ids; /* root_def_count * 16 bytes; 0 = all */
  uint64_t root_def_count;
  uint64_t root_def_byte_len;  /* must equal root_def_count * 16 */
  uint8_t *error_out;          /* optional UTF-8 error buffer */
  uint64_t error_capacity;
  uint64_t *error_len;         /* optional; required UTF-8 byte length */
  uint8_t *offending_id;       /* optional 16-byte offending UUID buffer */
} narwhal_definition_bundle_extract_request_v1_t;

typedef struct narwhal_definition_bundle_replace_request_v1 {
  uint32_t abi_version; /* must be 1 */
  uint32_t record_size; /* must be sizeof(this struct) */
  uint32_t flags;       /* bit 0: NARWHAL_DEF_BUNDLE_REPLACE_FLAG_ALL */
  uint32_t reserved;    /* must be 0 */
  uint64_t bundle_token; /* live bundle token (0 when bundle_bytes is used) */
  const uint8_t *bundle_bytes; /* C v1 bundle stream (NULL when token != 0) */
  uint64_t bundle_len;
  const uint8_t *existing_def_ids; /* existing_def_count * 16 bytes */
  uint64_t existing_def_count;
  uint64_t existing_def_byte_len;  /* must equal existing_def_count * 16 */
  const uint8_t *existing_obj_ids; /* existing_obj_count * 16 bytes */
  uint64_t existing_obj_count;
  uint64_t existing_obj_byte_len;  /* must equal existing_obj_count * 16 */
  uint8_t *error_out;          /* optional UTF-8 error buffer */
  uint64_t error_capacity;
  uint64_t *error_len;         /* optional; required UTF-8 byte length */
  uint8_t *offending_id;       /* optional 16-byte offending UUID buffer */
} narwhal_definition_bundle_replace_request_v1_t;

uint32_t narwhal_definition_bundle_abi(void);

int32_t narwhal_definition_bundle_extract_v1(
    const narwhal_definition_bundle_extract_request_v1_t *request,
    uint64_t *token);

int32_t narwhal_definition_bundle_replace_v1(
    const narwhal_definition_bundle_replace_request_v1_t *request,
    uint64_t *token);

int64_t narwhal_definition_bundle_read_v1(uint64_t token, uint8_t *output,
                                          size_t capacity);

int32_t narwhal_definition_bundle_release_v1(uint64_t token);

int32_t narwhal_definition_bundle_lease_acquire_v1(uint64_t token,
                                                   uint64_t *lease_token);

int32_t narwhal_definition_bundle_lease_release_v1(uint64_t lease_token);

int32_t narwhal_definition_bundle_cancel_v1(uint64_t token);

#ifdef __cplusplus
}
#endif

#endif
