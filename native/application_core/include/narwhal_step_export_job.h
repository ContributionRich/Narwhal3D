/* SPDX-License-Identifier: GPL-3.0-or-later */
#ifndef NARWHAL_STEP_EXPORT_JOB_H
#define NARWHAL_STEP_EXPORT_JOB_H
#include <stddef.h>
#include <stdint.h>
/* Native exact STEP batch export worker ABI v1 (#677, OURS policy).
 *
 * Owns input exact BinTools BRep bytes + UUID/name/representation/recipe,
 * admission/refusal policy, input pins, async execution, cancellation, and
 * atomic destination publication without Python callbacks or a new STEP
 * serializer.
 *
 * Ownership, lifecycle, and close-and-drain:
 *  - start_v1 validates request/item ABI versions (1), record sizes, non-null
 *    aligned spans, non-nil duplicate-free 16-byte UUIDs, UTF-8 text, optional
 *    JSON object recipes, and input/output non-aliasing BEFORE creating a job or
 *    writing *token. Inputs are borrowed for the start_v1 call only and copied
 *    into owned pins before returning. A failed start_v1 leaves *token untouched.
 *  - Token 0 is never valid. Each accepted start_v1 returns a nonzero token
 *    and monotonic generation. Input pins remain held until the job finishes,
 *    is refused, fails, or is cancelled; cancellation drains all pins and
 *    leaves destination_path untouched.
 *  - Admission is all-or-nothing: any non-analytic item (e.g. mesh-derived),
 *    empty-BRep analytic item, unsupported unit, or empty batch refuses the
 *    entire export by object name/reason, runs no SDK export, drains pins, and
 *    leaves destination_path untouched.
 *  - Native SDK execution: when compound_export_fn is non-NULL, it must be a
 *    native C/C++ function (never Python) invoked OUTSIDE all Rust locks. When
 *    compound_export_fn is NULL, the worker resolves the native geometry_core
 *    library from NARWHAL_GEOMETRY_CORE (reusing narwhal_geometry_core_step_export_v1
 *    for single-shape batches and narwhal_geometry_core_step_compound_export_v1
 *    for multi-shape compounds); if unavailable, the job fails with
 *    NARWHAL_STEP_EXPORT_UNAVAILABLE (no Python fallback).
 *  - poll_v1 writes all fields of narwhal_step_export_job_poll_v1_t without
 *    reading caller memory (safe with uninitialized output storage).
 *  - read_v1 returns the immutable serialized result length and copies ONLY when
 *    capacity >= required. Passing output == NULL && capacity == 0 queries the
 *    required length; insufficient capacity leaves output bytes untouched.
 *    While QUEUED/RUNNING or closing, read_v1 returns -NARWHAL_STEP_EXPORT_BUSY.
 *    Unknown/released tokens return -NARWHAL_STEP_EXPORT_ABSENT.
 *  - release_v1 (close-and-drain): if the worker is still running, marks the
 *    job closing and cancelled, rejects further reads, and returns
 *    NARWHAL_STEP_EXPORT_BUSY (caller retains token and retries release_v1;
 *    never freed while in flight). Once drained, release_v1 frees the job and
 *    returns NARWHAL_STEP_EXPORT_OK. A second release returns ABSENT.
 *
 * Serialized result layout returned by read_v1 (little-endian):
 *   Header (80 bytes):
 *     0  uint32_t abi_version = 1
 *     4  uint32_t record_size = 80
 *     8  uint64_t token
 *     16 uint64_t generation
 *     24 uint32_t state (SUCCEEDED=3, REFUSED=4, CANCELLED=5, FAILED=6)
 *     28 int32_t  status (NARWHAL_STEP_EXPORT_*)
 *     32 uint64_t item_count
 *     40 uint64_t admitted_count
 *     48 uint64_t refusal_count
 *     56 uint64_t unit_len
 *     64 uint64_t message_len
 *     72 uint64_t step_len
 *   Payloads immediately following header:
 *     unit[unit_len], message[message_len], step[step_len], then refusal_count
 *     refusal records in input order.
 *   Refusal record (48 + name_len + representation_len + reason_len bytes):
 *     0  uint32_t abi_version = 1
 *     4  uint32_t record_size
 *     8  uint8_t  uuid[16]
 *     24 uint64_t name_len
 *     32 uint64_t representation_len
 *     40 uint64_t reason_len
 *     followed by name[name_len], representation[representation_len],
 *     reason[reason_len].
 */
#ifdef __cplusplus
extern "C" {
#endif

#define NARWHAL_STEP_EXPORT_JOB_ABI_VERSION UINT32_C(1)
#define NARWHAL_STEP_EXPORT_RESULT_HEADER_SIZE UINT32_C(80)
#define NARWHAL_STEP_EXPORT_REFUSAL_PREFIX_SIZE UINT32_C(48)

/* OURS admission bounds. */
#define NARWHAL_STEP_EXPORT_MAX_ITEMS UINT64_C(65536)
#define NARWHAL_STEP_EXPORT_MAX_JOBS UINT64_C(1024)
#define NARWHAL_STEP_EXPORT_MAX_BYTES (UINT64_C(512) * UINT64_C(1024) * UINT64_C(1024))

enum NarwhalStepExportStatus {
  NARWHAL_STEP_EXPORT_OK = 0,
  NARWHAL_STEP_EXPORT_ABSENT = 1,
  NARWHAL_STEP_EXPORT_BUSY = 2,
  NARWHAL_STEP_EXPORT_INVALID = 3,
  NARWHAL_STEP_EXPORT_CANCELLED = 4,
  NARWHAL_STEP_EXPORT_LIMIT = 5,
  NARWHAL_STEP_EXPORT_REFUSED = 6,
  NARWHAL_STEP_EXPORT_PANIC = 7,
  NARWHAL_STEP_EXPORT_POISONED = 8,
  NARWHAL_STEP_EXPORT_UNAVAILABLE = 9,
  NARWHAL_STEP_EXPORT_KERNEL_ERROR = 10,
  NARWHAL_STEP_EXPORT_IO_ERROR = 11
};

enum NarwhalStepExportState {
  NARWHAL_STEP_EXPORT_STATE_QUEUED = 1,
  NARWHAL_STEP_EXPORT_STATE_RUNNING = 2,
  NARWHAL_STEP_EXPORT_STATE_SUCCEEDED = 3,
  NARWHAL_STEP_EXPORT_STATE_REFUSED = 4,
  NARWHAL_STEP_EXPORT_STATE_CANCELLED = 5,
  NARWHAL_STEP_EXPORT_STATE_FAILED = 6
};

/* Native C/C++ SDK exporter callback (never Python), invoked outside Rust locks.
 * Follows two-pass caller-buffer contract: returns 0 (OK) when copied into
 * output[0..*required], 1 (BUFFER_TOO_SMALL) with *required set when
 * capacity < *required, or negative geometry_core error code. */
typedef int32_t (*narwhal_step_compound_export_fn_t)(
    void *context, const uint8_t *const *inputs, const size_t *lengths,
    size_t count, const char *unit, uint8_t *output, size_t capacity,
    size_t *required);

typedef struct narwhal_step_export_item_v1 {
  uint32_t abi_version;        /* must be 1 */
  uint32_t record_size;        /* must be sizeof(narwhal_step_export_item_v1_t) */
  uint8_t uuid[16];            /* non-nil, unique within batch */
  uint32_t flags;              /* must be 0 in v1 */
  uint32_t reserved;           /* must be 0 in v1 */
  const uint8_t *name;         /* UTF-8 object name */
  size_t name_len;
  const uint8_t *representation; /* UTF-8 representation tag */
  size_t representation_len;
  const uint8_t *brep;         /* exact BinTools BRep bytes */
  size_t brep_len;
  const uint8_t *recipe;       /* optional UTF-8 recipe JSON object (NULL/0 if absent) */
  size_t recipe_len;
} narwhal_step_export_item_v1_t;

typedef struct narwhal_step_export_job_start_v1 {
  uint32_t abi_version;        /* must be 1 */
  uint32_t record_size;        /* must be sizeof(narwhal_step_export_job_start_v1_t) */
  uint32_t flags;              /* must be 0 in v1 */
  uint32_t reserved;           /* must be 0 in v1 */
  const narwhal_step_export_item_v1_t *items;
  size_t item_count;
  const uint8_t *unit;         /* UTF-8 model or OCCT STEP unit name */
  size_t unit_len;
  const uint8_t *destination_path; /* optional UTF-8 atomic output path (NULL/0 if none) */
  size_t destination_path_len;
  narwhal_step_compound_export_fn_t compound_export_fn; /* optional native C SDK callback */
  void *export_context;        /* must be NULL when compound_export_fn is NULL */
} narwhal_step_export_job_start_v1_t;

typedef struct narwhal_step_export_job_poll_v1 {
  uint32_t abi_version;
  uint32_t record_size;
  uint32_t state;
  int32_t status;
  uint64_t generation;
  uint64_t item_count;
  uint64_t admitted_count;
  uint64_t refused_count;
  uint64_t pinned_count;
  uint64_t step_byte_len;
} narwhal_step_export_job_poll_v1_t;

int32_t narwhal_step_export_job_start_v1(
    const narwhal_step_export_job_start_v1_t *request, uint64_t *token);
int32_t narwhal_step_export_job_poll_v1(uint64_t token,
                                        narwhal_step_export_job_poll_v1_t *out);
int32_t narwhal_step_export_job_cancel_v1(uint64_t token);
int64_t narwhal_step_export_job_read_v1(uint64_t token, uint8_t *output,
                                        size_t capacity);
int32_t narwhal_step_export_job_release_v1(uint64_t token);

#ifdef __cplusplus
}
#endif
#endif
