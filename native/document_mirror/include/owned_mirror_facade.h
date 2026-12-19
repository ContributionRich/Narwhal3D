/* SPDX-License-Identifier: GPL-3.0-or-later */
#ifndef NARWHAL_OWNED_MIRROR_FACADE_H
#define NARWHAL_OWNED_MIRROR_FACADE_H
/* CPython-free owned document-mirror facade ABI v1 (#663, OURS policy).
 *
 * No Python.h, no CPython initialization, and no Python callbacks exist behind
 * this header. SDK open/record/write-copy operations execute in C++ openNURBS
 * glue; Rust owns the bounded slot table, generation-tagged uint64_t tokens,
 * close-and-drain lease state machine, capacity/aliasing/UTF-8 validation, and
 * panic containment at the C ABI boundary.
 *
 * Record layout & sizing:
 *  - Every request/result/header struct begins with
 *    {uint32_t abi_version = 1, uint32_t record_size = sizeof(struct)}.
 *  - Tokens are nonzero uint64_t values packing slot index (bits 0..16),
 *    lease id (bits 16..32; 0 = owner token, >= 1 = read-lease token), and a
 *    monotonic generation (bits 32..64). Token 0 is never valid.
 *  - UUIDs are 16 raw bytes; paths and record streams use explicit byte lengths.
 *
 * Ownership, close-and-drain, and BUSY semantics:
 *  - Backend lifetime & thread safety: when a caller supplies a custom
 *    narwhal_owned_mirror_backend_v1_t to open_v1 (or registers one), the facade
 *    copies the descriptor's function pointers and ctx. Because open_v1 can be
 *    followed by concurrent calls and final drain can execute on a different
 *    thread after close_v1(owner_token) returns NARWHAL_OMF_BUSY, all backend
 *    callback code and ctx must remain valid and thread-safe until the final
 *    destroy_model callback finishes. On failure, open_model/read_records must
 *    not leave owned resources/buffers for the facade to free. A successful
 *    read_records buffer must remain readable until free_buffer is called.
 *  - Native linkage: native C/C++ callers link owned_mirror_facade.cpp plus
 *    libnarwhal_document_mirror.a and openNURBS directly (the CPython extension
 *    _narwhal_document_mirror.so intentionally uses --exclude-libs,ALL to keep
 *    its static openNURBS symbols isolated from rhino3dm).
 *  - open_v1 creates one owned mirror and returns an owner token.
 *  - retain_v1 acquires a read-lease token from a live, unclosed owner token.
 *  - records_v1 accepts a live unclosed owner token OR any active read-lease
 *    token (including while the owner is closing/draining). It uses caller
 *    capacity/query-required-length semantics: output bytes are untouched on
 *    NARWHAL_OMF_CAPACITY or any error, and required_len receives the full
 *    required byte count (header + NWMRC01 stream) on OK and CAPACITY.
 *  - write_copy_v1 requires a live, unclosed owner token and writes a PRIVATE
 *    copy so source revision history, properties, and records stay unchanged.
 *  - close_v1(owner_token) permanently marks the mirror closed (rejecting new
 *    retain_v1, records_v1(owner_token), and write_copy_v1 with
 *    NARWHAL_OMF_CLOSED). If read leases or in-flight SDK calls remain, close_v1
 *    returns NARWHAL_OMF_BUSY (do NOT treat the mirror as freed); existing
 *    read leases can finish and the final close_v1(lease_token) or finishing
 *    in-flight call drains and destroys the underlying SDK model outside Rust
 *    locks, bumping the slot generation so stale tokens return
 *    NARWHAL_OMF_STALE even after slot reuse.
 *  - No host/SDK callbacks execute while holding Rust registry locks.
 *
 * Status codes:
 *  - 0 NARWHAL_OMF_OK
 *  - 1 NARWHAL_OMF_MALFORMED (null/unaligned/aliased ptr, bad record_size, bad UTF-8/NUL)
 *  - 2 NARWHAL_OMF_VERSION_MISMATCH (abi_version != 1)
 *  - 3 NARWHAL_OMF_CAPACITY (output buffer too small; output bytes untouched)
 *  - 4 NARWHAL_OMF_STALE (token 0, unknown/freed slot, or generation mismatch)
 *  - 5 NARWHAL_OMF_BUSY (owner close waiting on active read leases / in-flight calls)
 *  - 6 NARWHAL_OMF_FAILED (SDK failure, uncarried table refusal, or internal failure)
 *  - 7 NARWHAL_OMF_CLOSED (mirror already closing/closed to new owner operations)
 *  - 8 NARWHAL_OMF_LIMIT (slot table/lease/generation/path/stream limit reached)
 *  - 9 NARWHAL_OMF_UNAVAILABLE (no SDK backend supplied or registered)
 */
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define NARWHAL_OMF_ABI_VERSION 1u
#define NARWHAL_OMF_MAX_MIRRORS 256u
#define NARWHAL_OMF_MAX_LEASES 256u
#define NARWHAL_OMF_MAX_PATH_BYTES 4096u
#define NARWHAL_OMF_MAX_RECORD_BYTES (512u * 1024u * 1024u)

#define NARWHAL_OMF_OK 0
#define NARWHAL_OMF_MALFORMED 1
#define NARWHAL_OMF_VERSION_MISMATCH 2
#define NARWHAL_OMF_CAPACITY 3
#define NARWHAL_OMF_STALE 4
#define NARWHAL_OMF_BUSY 5
#define NARWHAL_OMF_FAILED 6
#define NARWHAL_OMF_CLOSED 7
#define NARWHAL_OMF_LIMIT 8
#define NARWHAL_OMF_UNAVAILABLE 9

typedef struct narwhal_owned_mirror_backend_v1 {
  uint32_t abi_version; /* must be NARWHAL_OMF_ABI_VERSION (1) */
  uint32_t record_size; /* must be sizeof(narwhal_owned_mirror_backend_v1_t) */
  uintptr_t ctx;        /* backend context */
  int32_t (*open_model)(uintptr_t ctx, const uint8_t *path, size_t path_len,
                        uint64_t *out_sdk_model, uint8_t *out_model_uuid_16);
  int32_t (*read_records)(uintptr_t ctx, uint64_t sdk_model,
                          const uint8_t **out_bytes, size_t *out_len,
                          uint64_t *out_buf_handle);
  void (*free_buffer)(uintptr_t ctx, uint64_t buf_handle);
  int32_t (*write_copy)(uintptr_t ctx, uint64_t sdk_model,
                        const uint8_t *path, size_t path_len,
                        const uint8_t *archive_path, size_t archive_path_len);
  void (*destroy_model)(uintptr_t ctx, uint64_t sdk_model);
  uint64_t reserved;    /* must be 0 */
} narwhal_owned_mirror_backend_v1_t;

typedef struct narwhal_owned_mirror_open_request_v1 {
  uint32_t abi_version; /* must be NARWHAL_OMF_ABI_VERSION (1) */
  uint32_t record_size; /* must be sizeof(narwhal_owned_mirror_open_request_v1_t) */
  const uint8_t *path;  /* UTF-8 bytes, non-empty, no NUL bytes */
  uint64_t path_len;    /* 1..=NARWHAL_OMF_MAX_PATH_BYTES */
  const narwhal_owned_mirror_backend_v1_t *backend; /* NULL -> default SDK backend */
  uint64_t reserved;    /* must be 0 */
} narwhal_owned_mirror_open_request_v1_t;

typedef struct narwhal_owned_mirror_open_result_v1 {
  uint32_t abi_version;   /* output: written as NARWHAL_OMF_ABI_VERSION (1) on OK; untouched on error */
  uint32_t record_size;   /* output: written as sizeof(this struct) on OK; untouched on error */
  uint64_t token;         /* output: nonzero owner token on NARWHAL_OMF_OK; untouched on error */
  uint64_t generation;    /* output: nonzero generation on NARWHAL_OMF_OK; untouched on error */
  uint8_t model_uuid[16]; /* output: 16-byte model/component UUID on OK; untouched on error */
} narwhal_owned_mirror_open_result_v1_t;

typedef struct narwhal_owned_mirror_retain_request_v1 {
  uint32_t abi_version; /* must be NARWHAL_OMF_ABI_VERSION (1) */
  uint32_t record_size; /* must be sizeof(narwhal_owned_mirror_retain_request_v1_t) */
  uint64_t owner_token; /* live unclosed owner token */
  uint64_t reserved;    /* must be 0 */
} narwhal_owned_mirror_retain_request_v1_t;

typedef struct narwhal_owned_mirror_retain_result_v1 {
  uint32_t abi_version; /* output: written as NARWHAL_OMF_ABI_VERSION (1) on OK; untouched on error */
  uint32_t record_size; /* output: written as sizeof(this struct) on OK; untouched on error */
  uint64_t lease_token; /* output: nonzero read-lease token on NARWHAL_OMF_OK; untouched on error */
  uint64_t generation;  /* output: mirror generation on NARWHAL_OMF_OK; untouched on error */
} narwhal_owned_mirror_retain_result_v1_t;

typedef struct narwhal_owned_mirror_records_request_v1 {
  uint32_t abi_version;   /* must be NARWHAL_OMF_ABI_VERSION (1) */
  uint32_t record_size;   /* must be sizeof(narwhal_owned_mirror_records_request_v1_t) */
  uint64_t token;         /* live owner token or active read-lease token */
  uint64_t flags;         /* must be 0 */
  uint8_t *output;        /* caller buffer; may be NULL only when capacity == 0 */
  uint64_t capacity;      /* caller output buffer capacity in bytes */
  uint64_t *required_len; /* non-null; written on NARWHAL_OMF_OK or NARWHAL_OMF_CAPACITY */
} narwhal_owned_mirror_records_request_v1_t;

/* Written at the start of output on NARWHAL_OMF_OK, followed immediately by
 * stream_len bytes of canonical NWMRC01 records. */
typedef struct narwhal_owned_mirror_records_header_v1 {
  uint32_t abi_version;      /* NARWHAL_OMF_ABI_VERSION (1) */
  uint32_t record_size;      /* sizeof(narwhal_owned_mirror_records_header_v1_t) == 88 */
  uint64_t token;            /* token used for the read */
  uint64_t generation;       /* mirror generation */
  uint32_t record_count;     /* total parsed NWMRC01 record count */
  uint32_t object_count;     /* parsed NWMRC01 object record count */
  uint64_t stream_len;       /* exact byte length of NWMRC01 stream following header */
  uint8_t stream_sha256[32]; /* SHA-256 of the NWMRC01 stream */
  uint8_t model_uuid[16];    /* 16-byte model/document UUID */
} narwhal_owned_mirror_records_header_v1_t;

typedef struct narwhal_owned_mirror_write_copy_request_v1 {
  uint32_t abi_version;        /* must be NARWHAL_OMF_ABI_VERSION (1) */
  uint32_t record_size;        /* must be sizeof(narwhal_owned_mirror_write_copy_request_v1_t) */
  uint64_t token;              /* live unclosed owner token */
  const uint8_t *path;         /* UTF-8 destination path, non-empty, no NUL */
  uint64_t path_len;           /* 1..=NARWHAL_OMF_MAX_PATH_BYTES */
  const uint8_t *archive_path; /* optional UTF-8 archive-for path; NULL when len == 0 */
  uint64_t archive_path_len;   /* 0..=NARWHAL_OMF_MAX_PATH_BYTES */
  uint64_t reserved;           /* must be 0 */
} narwhal_owned_mirror_write_copy_request_v1_t;

int32_t narwhal_owned_mirror_facade_open_v1(
    const narwhal_owned_mirror_open_request_v1_t *request,
    narwhal_owned_mirror_open_result_v1_t *result);

int32_t narwhal_owned_mirror_facade_retain_v1(
    const narwhal_owned_mirror_retain_request_v1_t *request,
    narwhal_owned_mirror_retain_result_v1_t *result);

int32_t narwhal_owned_mirror_facade_records_v1(
    const narwhal_owned_mirror_records_request_v1_t *request);

int32_t narwhal_owned_mirror_facade_write_copy_v1(
    const narwhal_owned_mirror_write_copy_request_v1_t *request);

int32_t narwhal_owned_mirror_facade_close_v1(uint64_t token);

#ifdef __cplusplus
}
#endif

#endif
