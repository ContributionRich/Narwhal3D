/* SPDX-License-Identifier: GPL-3.0-or-later */
/* Task-local C ABI header for A8 vector export file-job admission over
 * VectorRequestV1 (OURS: bounded async job admission, lifetime, and
 * close-and-drain policy).
 *
 * Schema and invariants:
 * - Every record begins with uint32_t abi_version (= 1) and
 *   uint32_t record_size (= sizeof(struct)).
 * - Job tokens are non-zero generation-tagged uint64_t handles.
 * - Job correlation UUIDs are explicit 16-byte arrays.
 * - Formats: 0 = PDF (and AI alias when FLAG_AI_ALIAS is set), 1 = SVG.
 *   Any other format tag refuses with NARWHAL_VECTOR_EXPORT_JOB_ERR_UNSUPPORTED_FORMAT
 *   and never downgrades or routes CDR.
 * - Parallel-view admission only: FLAG_PERSPECTIVE refuses with
 *   NARWHAL_VECTOR_EXPORT_JOB_ERR_PERSPECTIVE before any job or output is created.
 * - Empty segments (segments == 0 or counts.len == 0) refuse with
 *   NARWHAL_VECTOR_EXPORT_JOB_ERR_EMPTY_SEGMENTS.
 * - start_v1 validates all pointers, non-overlap with out_job_token, shapes,
 *   UTF-8 (SVG unit/layers), finite numeric bounds, and resource limits, then
 *   copies/freezes EVERY borrowed span into Rust-owned storage and rebuilds
 *   internal VectorRequestV1 pointers against owned storage before admitting the
 *   worker. Callers may mutate or free input spans immediately after start_v1.
 * - The worker encodes via narwhal_pure_core_vector_encode_v1 and inspects
 *   length via narwhal_pure_core_vector_len_v1. No borrowed raw result pointer
 *   ever escapes the job token. The internal NarwhalVectorEncodedV1 is freed
 *   exactly once via narwhal_pure_core_vector_free_v1 on success release,
 *   cancellation, or failure.
 * - poll_v1 uses caller-capacity / query-required-length semantics:
 *   - Pass out_buf = NULL, out_capacity = 0 (or smaller than required_bytes)
 *     to query status and required_bytes; insufficient capacity returns
 *     NARWHAL_VECTOR_EXPORT_JOB_ERR_CAPACITY (-3), populates out_status with
 *     required_bytes and written_bytes = 0, and leaves out_buf untouched.
 *   - When out_capacity >= required_bytes and job_state == READY, poll_v1
 *     copies immutable bytes via narwhal_pure_core_vector_copy_v1, validates via
 *     narwhal_pure_core_vector_validate_v1, writes out_buf, and sets
 *     written_bytes = required_bytes.
 * - Close-and-drain (release_v1):
 *   - release_v1 marks the job closing (rejecting new poll_v1 / cancel_v1
 *     acquisitions with ERR_TOKEN) and signals cancellation to pending work.
 *   - If any poll_v1 lease is currently in flight, release_v1 returns
 *     NARWHAL_VECTOR_EXPORT_JOB_ERR_BUSY (-7) WITHOUT freeing the token or
 *     encoded result; callers must retain the token and retry release_v1.
 *   - Once active leases drain to zero, release_v1 retires the token, joins
 *     the worker thread outside locks, frees any remaining encoded result
 *     exactly once, and returns NARWHAL_VECTOR_EXPORT_JOB_OK (0).
 *   - Stale, zero, or released tokens return NARWHAL_VECTOR_EXPORT_JOB_ERR_TOKEN.
 */
#ifndef NARWHAL_VECTOR_EXPORT_JOB_H
#define NARWHAL_VECTOR_EXPORT_JOB_H

#include <stddef.h>
#include <stdint.h>
#include "vector23_api.h"

#ifdef __cplusplus
extern "C" {
#endif

#define NARWHAL_VECTOR_EXPORT_JOB_ABI_VERSION 1u
#define NARWHAL_VECTOR_EXPORT_JOB_MAX_ACTIVE 64u

/* Start flags (NarwhalVectorExportJobStartV1.flags) */
#define NARWHAL_VECTOR_EXPORT_JOB_FLAG_PERSPECTIVE (1u << 0)
#define NARWHAL_VECTOR_EXPORT_JOB_FLAG_AI_ALIAS    (1u << 1)

/* Job states (NarwhalVectorExportJobStatusV1.job_state) */
#define NARWHAL_VECTOR_EXPORT_JOB_STATE_PENDING   0u
#define NARWHAL_VECTOR_EXPORT_JOB_STATE_READY     1u
#define NARWHAL_VECTOR_EXPORT_JOB_STATE_CANCELLED 2u
#define NARWHAL_VECTOR_EXPORT_JOB_STATE_FAILED    3u

/* Status / error return codes */
#define NARWHAL_VECTOR_EXPORT_JOB_OK                 0
#define NARWHAL_VECTOR_EXPORT_JOB_ERR_NULL          -1
#define NARWHAL_VECTOR_EXPORT_JOB_ERR_INVALID       -2
#define NARWHAL_VECTOR_EXPORT_JOB_ERR_CAPACITY      -3
#define NARWHAL_VECTOR_EXPORT_JOB_ERR_NONFINITE     -4
#define NARWHAL_VECTOR_EXPORT_JOB_ERR_UNIT          -5
#define NARWHAL_VECTOR_EXPORT_JOB_ERR_DOCUMENT      -6
#define NARWHAL_VECTOR_EXPORT_JOB_ERR_BUSY          -7
#define NARWHAL_VECTOR_EXPORT_JOB_ERR_TOKEN         -8
#define NARWHAL_VECTOR_EXPORT_JOB_ERR_PERSPECTIVE   -9
#define NARWHAL_VECTOR_EXPORT_JOB_ERR_UNSUPPORTED_FORMAT -10
#define NARWHAL_VECTOR_EXPORT_JOB_ERR_EMPTY_SEGMENTS     -11
#define NARWHAL_VECTOR_EXPORT_JOB_ERR_LIMIT              -12
#define NARWHAL_VECTOR_EXPORT_JOB_ERR_INTERNAL           -13

typedef struct NarwhalVectorExportJobStartV1 {
    uint32_t abi_version;           /* [in] must equal 1 */
    uint32_t record_size;           /* [in] must equal sizeof(NarwhalVectorExportJobStartV1) */
    uint32_t flags;                 /* [in] FLAG_PERSPECTIVE | FLAG_AI_ALIAS */
    uint32_t reserved0;             /* [in] must equal 0 */
    uint8_t  job_uuid[16];          /* [in] caller correlation UUID */
    NarwhalVectorRequestV1 request; /* [in] borrowed request; all spans copied on admission */
} NarwhalVectorExportJobStartV1;

typedef struct NarwhalVectorExportJobStatusV1 {
    uint32_t abi_version;    /* [out] set to 1 */
    uint32_t record_size;    /* [out] set to sizeof(NarwhalVectorExportJobStatusV1) */
    uint32_t job_state;      /* [out] STATE_PENDING..STATE_FAILED */
    int32_t  failure_code;   /* [out] 0 unless job_state == STATE_FAILED */
    uint8_t  job_uuid[16];   /* [out] echoed 16-byte job UUID */
    uint32_t format;         /* [out] admitted format (0=PDF/AI, 1=SVG) */
    uint32_t flags;          /* [out] admitted flags */
    uint64_t required_bytes; /* [out] encoded length when READY, else 0 */
    uint64_t written_bytes;  /* [out] bytes written into out_buf */
} NarwhalVectorExportJobStatusV1;

int32_t narwhal_vector_export_job_start_v1(
    const NarwhalVectorExportJobStartV1 *spec,
    uint64_t *out_job_token
);

int32_t narwhal_vector_export_job_poll_v1(
    uint64_t job_token,
    uint32_t abi_version,
    uint32_t status_record_size,
    NarwhalVectorExportJobStatusV1 *out_status,
    uint8_t *out_buf,
    size_t out_capacity
);

int32_t narwhal_vector_export_job_cancel_v1(
    uint64_t job_token
);

int32_t narwhal_vector_export_job_release_v1(
    uint64_t job_token
);

#ifdef __cplusplus
}
#endif

#endif /* NARWHAL_VECTOR_EXPORT_JOB_H */
