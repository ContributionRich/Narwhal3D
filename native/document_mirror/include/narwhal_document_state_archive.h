/* SPDX-License-Identifier: GPL-3.0-or-later */
#ifndef NARWHAL_DOCUMENT_STATE_ARCHIVE_H
#define NARWHAL_DOCUMENT_STATE_ARCHIVE_H

#include <stddef.h>
#include <stdint.h>

/* SDK-only document-state snapshot archive ABI v1 (#673, OURS policy).
 *
 * Ownership and lifetime:
 *  - Caller pointer obligations: all non-null request, input, and output
 *    pointers must address live, properly aligned caller storage for the
 *    duration of the synchronous call, with no concurrent mutation of borrowed
 *    inputs and no aliasing between input and output buffers. Non-null output
 *    buffers must be writable for their full stated capacity.
 *  - Inputs are borrowed for the duration of the call only. No SDK or Python
 *    pointers are retained across calls, and no foreign allocator frees occur.
 *  - `extract_v1` admits a raw NWDSNAP1 snapshot produced by same-runtime CONST
 *    SDK writers (never ONX_Model::Write), validates framing via Rust
 *    `snapshot::index`, builds an immutable little-endian archive record stream,
 *    and stores it under a nonzero generation-tagged `uint64_t` token.
 *  - Bounded admission: at most 4096 live archives and 512 MiB per archive
 *    (1 GiB total store cap). Failed calls leave `*token` untouched.
 *  - `read_v1` uses caller capacity / query-required-length semantics:
 *      - `output == NULL && capacity == 0` queries the required byte length.
 *      - When `capacity < required_len`, `output` bytes are left UNTOUCHED and
 *        the required byte length (`>= 0`) is returned.
 *      - When `capacity >= required_len`, `required_len` bytes are copied and
 *        `required_len` is returned.
 *      - Unknown/released/closed/cancelled tokens or invalid descriptors
 *        return a negated status (`< 0`) and leave `output` untouched.
 *  - `restore_private_v1` acquires an active lease on `token`, drops all Rust
 *    locks, and invokes `apply_cb` synchronously with the pinned immutable
 *    archive bytes so C++ SDK glue can restore a private `ONX_Model`. No host
 *    callbacks ever run under Rust locks.
 *  - `release_v1` marks the token closing/cancelled and frees it once active
 *    leases drain. If an active lease is in flight, `release_v1` returns
 *    `NARWHAL_DSA_BUSY` (6) WITHOUT freeing the archive; the caller must retain
 *    the token and retry until `release_v1` returns `NARWHAL_DSA_OK` (0) or
 *    `NARWHAL_DSA_ABSENT` (1) (if `close_v1` drained the archive after the
 *    in-flight lease ended). Token 0 is never valid.
 *  - `cancel_v1` marks pending/future work on a token cancelled (`BUSY` if a
 *    lease is currently in flight, `OK` if idle).
 *  - `close_v1` rejects all new acquisitions (`NARWHAL_DSA_CLOSED`), cancels
 *    pending work, drains idle archives, and returns `NARWHAL_DSA_BUSY` until
 *    every active lease drains before completing close (`NARWHAL_DSA_OK`).
 *
 * Serialized archive record layout (little-endian), every record begins with
 * {uint32_t abi_version = 1, uint32_t record_size}:
 *  - Header record (96 bytes):
 *      0..4   uint32_t abi_version (= 1)
 *      4..8   uint32_t record_size (= 96)
 *      8..16  uint64_t token
 *     16..24  uint64_t generation
 *     24..40  uint8_t  document_id[16]
 *     40..44  uint32_t wchar_size (2 or 4)
 *     44..48  uint32_t section_count (>= 2)
 *     48..56  uint64_t total_bytes
 *     56..64  uint64_t snapshot_len
 *     64..96  uint8_t  sha256[32] (SHA-256 of admitted NWDSNAP1 bytes)
 *  - Section records (`section_count` records in canonical order):
 *      0..4   uint32_t abi_version (= 1)
 *      4..8   uint32_t record_size (= 32 + payload_len)
 *      8..12  uint32_t section_tag (1=properties, 2=settings, 3=doc_strings, 4=rdk_xml)
 *     12..16  uint32_t flags (= 0)
 *     16..24  uint64_t payload_len
 *     24..32  uint64_t original_offset
 *     32..    uint8_t  payload[payload_len]
 */

#ifdef __cplusplus
extern "C" {
#endif

#define NARWHAL_DSA_ABI_VERSION 1u

#define NARWHAL_DSA_OK 0
#define NARWHAL_DSA_ABSENT 1
#define NARWHAL_DSA_VERSION_MISMATCH 2
#define NARWHAL_DSA_INVALID 3
#define NARWHAL_DSA_CORRUPT 4
#define NARWHAL_DSA_LIMIT 5
#define NARWHAL_DSA_BUSY 6
#define NARWHAL_DSA_PANIC 7
#define NARWHAL_DSA_POISONED 8
#define NARWHAL_DSA_CLOSED 9
#define NARWHAL_DSA_STALE 10
#define NARWHAL_DSA_CANCELLED 11
#define NARWHAL_DSA_APPLY_FAILED 12
#define NARWHAL_DSA_SDK_ERROR 13

#define NARWHAL_DSA_SECTION_PROPERTIES 1u
#define NARWHAL_DSA_SECTION_SETTINGS 2u
#define NARWHAL_DSA_SECTION_DOCUMENT_STRINGS 3u
#define NARWHAL_DSA_SECTION_RDK_XML 4u

#define NARWHAL_DSA_RESTORE_FLAG_CHECK_DOCUMENT_ID 1u
#define NARWHAL_DSA_RESTORE_FLAG_CHECK_GENERATION 2u

typedef struct narwhal_document_state_archive_extract_v1 {
  uint32_t abi_version;        /* must be 1 */
  uint32_t record_size;        /* must be sizeof(this struct) = 48 */
  uint32_t wchar_size;         /* 2 or 4 */
  uint32_t flags;              /* must be 0 */
  uint8_t document_id[16];     /* 16-byte document UUID */
  const uint8_t *snapshot_bytes; /* borrowed NWDSNAP1 buffer */
  uint64_t snapshot_len;       /* byte length of snapshot_bytes */
} narwhal_document_state_archive_extract_v1_t;

/* Synchronous private-model restore callback, invoked OUTSIDE all Rust locks
 * while an active lease is held on `token`.
 * Return 0 on success, or nonzero on SDK/restore failure (mapped to APPLY_FAILED).
 * `apply_cb` MUST NEVER unwind or throw an exception across the C ABI boundary
 * (foreign unwinding across `extern "C"` is undefined behavior). */
typedef int32_t (*narwhal_document_state_archive_apply_fn)(
    void *ctx, const uint8_t *archive_bytes, size_t archive_len);

typedef struct narwhal_document_state_archive_restore_private_v1 {
  uint32_t abi_version;         /* must be 1 */
  uint32_t record_size;         /* must be sizeof(this struct) = 64 */
  uint64_t token;               /* nonzero archive token */
  uint64_t expected_generation; /* checked when CHECK_GENERATION flag set */
  uint32_t expected_wchar_size; /* must match archive wchar_size (2 or 4) */
  uint32_t flags;               /* bitmask of NARWHAL_DSA_RESTORE_FLAG_* */
  uint8_t expected_document_id[16]; /* checked when CHECK_DOCUMENT_ID set */
  narwhal_document_state_archive_apply_fn apply_cb; /* non-null C callback */
  void *apply_ctx;              /* caller-owned private model context */
} narwhal_document_state_archive_restore_private_v1_t;

uint32_t narwhal_document_state_archive_abi(void);

int32_t narwhal_document_state_archive_extract_v1(
    const narwhal_document_state_archive_extract_v1_t *request,
    uint64_t *token);

int64_t narwhal_document_state_archive_read_v1(
    uint64_t token, uint8_t *output, size_t capacity);

int32_t narwhal_document_state_archive_restore_private_v1(
    const narwhal_document_state_archive_restore_private_v1_t *request);

int32_t narwhal_document_state_archive_release_v1(uint64_t token);

int32_t narwhal_document_state_archive_cancel_v1(uint64_t token);

int32_t narwhal_document_state_archive_close_v1(void);

int32_t narwhal_document_state_archive_reopen_v1(void);

int32_t narwhal_document_state_archive_stats_v1(
    uint64_t *live_archives, uint64_t *active_leases,
    uint64_t *total_bytes, uint32_t *closed);

#ifdef __cplusplus
}
#endif

#endif
