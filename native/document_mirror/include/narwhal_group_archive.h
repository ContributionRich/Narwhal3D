// SPDX-License-Identifier: GPL-3.0-or-later
#ifndef NARWHAL_GROUP_ARCHIVE_H
#define NARWHAL_GROUP_ARCHIVE_H

#include <stddef.h>
#include <stdint.h>

/* A1 tables: exact group archive snapshot & replacement ABI v1 (#667, OURS policy).
 *
 * Rust owns admission, validation, close-and-drain/BUSY token lifetime, canonical
 * snapshot/replacement serialization, and C changed-object records; group index/hole
 * planning uses `group_restore::plan` in `document_mirror` (shared with
 * `application_core`), never a duplicate planner. SDK ONX_Model / ON_Group / ON_3dmObjectAttributes operations
 * live in `group_archive.cpp` without requiring CPython initialization.
 *
 * Every input struct and every serialized output record begins with:
 *   { uint32_t abi_version (= 1); uint32_t record_size; }
 * All serialized integers are little-endian. UUIDs are 16 big-endian RFC-4122 bytes.
 *
 * Ownership, lifecycle, and close-and-drain contract:
 *  - `narwhal_group_archive_snapshot_v1` and `narwhal_group_archive_replace_v1`
 *    validate all spans, counts, UTF-8, UUIDs, indices, non-aliasing, and
 *    membership coherence before creating any token or writing `*token`.
 *  - Returned tokens are nonzero, strictly monotonic, generation-tagged uint64_t
 *    handles; token 0 is never valid. No caller pointers are retained.
 *  - `narwhal_group_archive_read_v1` uses caller-capacity / query-required-length
 *    semantics: returns required byte count (>= 0) and copies ONLY when
 *    `required <= capacity`. Insufficient capacity (including `output == NULL &&
 *    capacity == 0`) leaves `output` byte-for-byte untouched.
 *  - `narwhal_group_archive_release_v1` marks the token closing (rejecting new
 *    acquisitions/reads/replaces referencing it with CLOSED) and cancels any
 *    in-flight work on it. If an active read/replace lease is in flight, it
 *    returns `NARWHAL_GROUP_ARCHIVE_BUSY` (5) WITHOUT freeing the token: callers
 *    must retain and retry release after active leases drain. When leases == 0,
 *    release frees the token once and returns `NARWHAL_GROUP_ARCHIVE_OK` (0).
 *    Subsequent release returns `NARWHAL_GROUP_ARCHIVE_ABSENT` (1); subsequent
 *    read returns `-NARWHAL_GROUP_ARCHIVE_ABSENT` (-1).
 *
 * Status codes:
 *  - 0  NARWHAL_GROUP_ARCHIVE_OK: success.
 *  - 1  NARWHAL_GROUP_ARCHIVE_ABSENT: unknown, released, or zero token.
 *  - 2  NARWHAL_GROUP_ARCHIVE_INVALID: null/unaligned pointer, ABI/record_size
 *       mismatch, nonzero reserved/flags, length mismatch, aliasing/overlap,
 *       invalid UTF-8, nil/duplicate group UUID, duplicate group index,
 *       duplicate object UUID, or malformed target snapshot archive.
 *  - 3  NARWHAL_GROUP_ARCHIVE_LIMIT: count/index/byte/token bound exceeded
 *       (>1024 groups, index >=10000, >100000 objects, >10000 members/object,
 *       name >64 KiB, archive >16 MiB, payload >128 MiB, >4096 live tokens).
 *  - 4  NARWHAL_GROUP_ARCHIVE_DANGLING_GROUP: an object references a group index
 *       not present in `current_groups`; `refused_object_uuid` receives the
 *       offending object's 16-byte UUID and `error_buf` names it. No replacement
 *       token is created.
 *  - 5  NARWHAL_GROUP_ARCHIVE_BUSY: active lease in flight; retain and retry.
 *  - 6  NARWHAL_GROUP_ARCHIVE_CANCELLED: cancelled during close/drain before publish.
 *  - 7  NARWHAL_GROUP_ARCHIVE_CLOSED: token or store is closing/closed.
 *  - 8  NARWHAL_GROUP_ARCHIVE_INTERNAL: internal/history-planner refusal.
 *  - 9  NARWHAL_GROUP_ARCHIVE_POISONED: internal mutex poisoned.
 *  - 10 NARWHAL_GROUP_ARCHIVE_PANIC: panic/exception caught at ABI boundary.
 *
 * Serialized output record layouts (little-endian):
 *  Snapshot payload (from `snapshot_v1`):
 *   - SnapshotHeader (64 bytes):
 *       0: u32 abi_version=1, 4: u32 record_size=64, 8: u32 record_kind=1,
 *       12: u32 flags=0, 16: u64 token, 24: u64 group_count, 32: u8 sha256[32]
 *   - GroupEntry (48 + name_len + archive_len bytes, sorted by index):
 *       0: u32 abi_version=1, 4: u32 record_size, 8: u32 record_kind=2,
 *       12: u32 index, 16: u8 uuid[16], 32: u64 name_len, 40: u64 archive_len,
 *       48: u8 name[name_len], 48+name_len: u8 archive[archive_len]
 *
 *  Replacement payload (from `replace_v1`):
 *   - ReplacementHeader (48 bytes):
 *       0: u32 abi_version=1, 4: u32 record_size=48, 8: u32 record_kind=3,
 *       12: u32 flags=0, 16: u64 token, 24: u64 slot_count,
 *       32: u64 hole_count, 40: u64 changed_object_count
 *   - ReplacementSlot (56 + name_len + archive_len bytes, index order 0..slot_count):
 *       0: u32 abi_version=1, 4: u32 record_size, 8: u32 record_kind=4,
 *       12: u32 flags (bit0 = NARWHAL_GROUP_ARCHIVE_SLOT_HOLE), 16: u32 index,
 *       20: u32 reserved=0, 24: u8 uuid[16], 40: u64 name_len, 48: u64 archive_len,
 *       56: u8 name[name_len], 56+name_len: u8 archive[archive_len]
 *   - ChangedObject (40 + new_group_count * 4 bytes, in input object order):
 *       0: u32 abi_version=1, 4: u32 record_size, 8: u32 record_kind=5,
 *       12: u32 flags=0, 16: u8 object_uuid[16], 32: u64 new_group_count,
 *       40: int32_t new_groups[new_group_count]
 */

#ifdef __cplusplus
extern "C" {
#endif

#define NARWHAL_GROUP_ARCHIVE_ABI_VERSION 1u

#define NARWHAL_GROUP_ARCHIVE_MAX_SLOTS 10000u
#define NARWHAL_GROUP_ARCHIVE_MAX_GROUPS 1024u
#define NARWHAL_GROUP_ARCHIVE_MAX_OBJECTS 100000u
#define NARWHAL_GROUP_ARCHIVE_MAX_NAME_BYTES 65536u
#define NARWHAL_GROUP_ARCHIVE_MAX_ARCHIVE_BYTES (16u * 1024u * 1024u)
#define NARWHAL_GROUP_ARCHIVE_MAX_PAYLOAD_BYTES (128u * 1024u * 1024u)
#define NARWHAL_GROUP_ARCHIVE_MAX_TOKENS 4096u

#define NARWHAL_GROUP_ARCHIVE_OK 0
#define NARWHAL_GROUP_ARCHIVE_ABSENT 1
#define NARWHAL_GROUP_ARCHIVE_INVALID 2
#define NARWHAL_GROUP_ARCHIVE_LIMIT 3
#define NARWHAL_GROUP_ARCHIVE_DANGLING_GROUP 4
#define NARWHAL_GROUP_ARCHIVE_BUSY 5
#define NARWHAL_GROUP_ARCHIVE_CANCELLED 6
#define NARWHAL_GROUP_ARCHIVE_CLOSED 7
#define NARWHAL_GROUP_ARCHIVE_INTERNAL 8
#define NARWHAL_GROUP_ARCHIVE_POISONED 9
#define NARWHAL_GROUP_ARCHIVE_PANIC 10

#define NARWHAL_GROUP_ARCHIVE_KIND_SNAPSHOT_HEADER 1u
#define NARWHAL_GROUP_ARCHIVE_KIND_GROUP_ENTRY 2u
#define NARWHAL_GROUP_ARCHIVE_KIND_REPLACE_HEADER 3u
#define NARWHAL_GROUP_ARCHIVE_KIND_REPLACE_SLOT 4u
#define NARWHAL_GROUP_ARCHIVE_KIND_CHANGED_OBJECT 5u

#define NARWHAL_GROUP_ARCHIVE_SLOT_HOLE 1u

typedef struct narwhal_group_archive_group_input_v1 {
    uint32_t abi_version;   /* must be 1 */
    uint32_t record_size;   /* must be sizeof(narwhal_group_archive_group_input_v1_t) */
    uint8_t uuid[16];       /* non-nil 16-byte big-endian UUID */
    uint32_t index;         /* < NARWHAL_GROUP_ARCHIVE_MAX_SLOTS */
    uint32_t flags;         /* must be 0 */
    const uint8_t *name;    /* UTF-8 bytes; NULL permitted only when name_len == 0 */
    uint64_t name_len;      /* <= NARWHAL_GROUP_ARCHIVE_MAX_NAME_BYTES */
    const uint8_t *archive; /* exact serialized ON_Group archive bytes; non-empty */
    uint64_t archive_len;   /* 1..=NARWHAL_GROUP_ARCHIVE_MAX_ARCHIVE_BYTES */
} narwhal_group_archive_group_input_v1_t;

typedef struct narwhal_group_archive_object_input_v1 {
    uint32_t abi_version;    /* must be 1 */
    uint32_t record_size;    /* must be sizeof(narwhal_group_archive_object_input_v1_t) */
    uint8_t object_uuid[16]; /* non-nil 16-byte big-endian UUID */
    const int32_t *groups;   /* current group indices; NULL permitted only when group_count == 0 */
    uint64_t group_count;    /* <= NARWHAL_GROUP_ARCHIVE_MAX_SLOTS */
} narwhal_group_archive_object_input_v1_t;

typedef struct narwhal_group_archive_snapshot_request_v1 {
    uint32_t abi_version; /* must be 1 */
    uint32_t record_size; /* must be sizeof(narwhal_group_archive_snapshot_request_v1_t) */
    uint32_t flags;       /* must be 0 */
    uint32_t reserved;    /* must be 0 */
    const narwhal_group_archive_group_input_v1_t *groups; /* NULL permitted only when group_count == 0 */
    uint64_t group_count; /* <= NARWHAL_GROUP_ARCHIVE_MAX_GROUPS */
    uint8_t *error_buf;   /* optional UTF-8 diagnostic buffer (NULL iff error_capacity == 0) */
    size_t error_capacity;
    uint64_t *error_len;  /* optional; receives required diagnostic byte count */
} narwhal_group_archive_snapshot_request_v1_t;

typedef struct narwhal_group_archive_replace_request_v1 {
    uint32_t abi_version; /* must be 1 */
    uint32_t record_size; /* must be sizeof(narwhal_group_archive_replace_request_v1_t) */
    uint32_t flags;       /* must be 0 */
    uint32_t reserved;    /* must be 0 */
    uint64_t target_snapshot_token; /* nonzero snapshot token, or 0 when target_archive is supplied */
    const uint8_t *target_archive;  /* serialized snapshot payload; non-NULL iff target_snapshot_token == 0 */
    uint64_t target_archive_len;    /* 0 iff target_snapshot_token != 0 */
    const narwhal_group_archive_group_input_v1_t *current_groups; /* NULL iff current_group_count == 0 */
    uint64_t current_group_count;   /* <= NARWHAL_GROUP_ARCHIVE_MAX_GROUPS */
    const narwhal_group_archive_object_input_v1_t *objects;       /* NULL iff object_count == 0 */
    uint64_t object_count;          /* <= NARWHAL_GROUP_ARCHIVE_MAX_OBJECTS */
    uint8_t *refused_object_uuid;   /* optional 16-byte out buffer written on DANGLING_GROUP refusal */
    uint8_t *error_buf;             /* optional UTF-8 diagnostic buffer (NULL iff error_capacity == 0) */
    size_t error_capacity;
    uint64_t *error_len;            /* optional; receives required diagnostic byte count */
} narwhal_group_archive_replace_request_v1_t;

uint32_t narwhal_group_archive_abi(void); /* 1 */

int32_t narwhal_group_archive_snapshot_v1(
    const narwhal_group_archive_snapshot_request_v1_t *request,
    uint64_t *token);

int32_t narwhal_group_archive_replace_v1(
    const narwhal_group_archive_replace_request_v1_t *request,
    uint64_t *token);

int64_t narwhal_group_archive_read_v1(
    uint64_t token,
    uint8_t *output,
    size_t capacity);

int32_t narwhal_group_archive_release_v1(uint64_t token);

/* SDK glue entry points implemented in native/document_mirror/group_archive.cpp.
 * They operate strictly on private/archive ONX_Model instances without CPython.
 *
 * `narwhal_sdk_group_archive_replace_3dm_v1` buffer contract:
 *  - On OK: writes `*out_dm_len = required` and copies `required` bytes to `out_dm_bytes`.
 *  - If replacement succeeds internally but `required > out_dm_capacity` (including
 *    `out_dm_bytes == NULL && out_dm_capacity == 0` size query): writes `*out_dm_len = required`,
 *    leaves `out_dm_bytes` untouched, and returns `NARWHAL_GROUP_ARCHIVE_LIMIT`.
 *  - On any earlier refusal (`INVALID`, `ABSENT`, `DANGLING_GROUP`, `INTERNAL`, `PANIC`):
 *    `out_dm_bytes` and `*out_dm_len` are untouched; on `DANGLING_GROUP`,
 *    `refused_object_uuid` (if non-NULL) receives the offending object's 16-byte UUID.
 */
int32_t narwhal_sdk_group_archive_snapshot_3dm_v1(
    const uint8_t *dm_bytes,
    size_t dm_len,
    uint64_t *out_token,
    uint8_t *error_buf,
    size_t error_capacity,
    uint64_t *error_len);

int32_t narwhal_sdk_group_archive_replace_3dm_v1(
    const uint8_t *source_dm_bytes,
    size_t source_dm_len,
    uint64_t target_snapshot_token,
    const uint8_t *target_archive,
    uint64_t target_archive_len,
    uint8_t *out_dm_bytes,
    size_t out_dm_capacity,
    uint64_t *out_dm_len,
    uint8_t *refused_object_uuid,
    uint8_t *error_buf,
    size_t error_capacity,
    uint64_t *error_len);

int32_t narwhal_sdk_group_archive_self_test_v1(void);

#ifdef __cplusplus
}
#endif

#endif
