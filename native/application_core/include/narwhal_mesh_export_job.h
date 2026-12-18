#ifndef NARWHAL_MESH_EXPORT_JOB_H
#define NARWHAL_MESH_EXPORT_JOB_H
#include <stddef.h>
#include <stdint.h>
/* Native STL/OBJ mesh export job admission and file worker ABI v1 (#678, OURS policy).
 *
 * Scope:
 *  - Admits owned Mesh records only: 16-byte UUID, valid UTF-8/Latin-1 name,
 *    geometry-safe finite vertex coordinates, bounded face arities (3 or 4) and
 *    in-range local vertex indices, and explicit format/options (tolerance > 0,
 *    0 < angle_deg <= 180).
 *  - All caller-borrowed arrays, strings, and paths are validated and copied
 *    (frozen) into owned native state before start_v1 returns; callers may
 *    immediately release or overwrite source memory after admission.
 *  - Explicit quads (arity 4 with i2 != i3) are triangulated deterministically as
 *    (i0, i1, i2) and (i0, i2, i3); arity 4 with i2 == i3 emits (i0, i1, i2).
 *  - File encoding reuses narwhal_pure_core STL/OBJ encoders; atomic publication
 *    writes a sibling temporary file, flushes/syncs, and replaces output_path
 *    only after all validation and cancellation checks succeed.
 *  - Exact-solid requests (kind == 2) without a concrete native tessellation
 *    service refuse by UUID before target replacement, leaving any existing
 *    target file untouched (KEEP); no Python callback or mesh proxy fallback.
 *
 * Status codes:
 *   0  OK         - succeeded
 *   1  ABSENT     - unknown, 0, or already-released job token
 *   3  INVALID    - bad ABI version/record size, null/misaligned/aliased ptr,
 *                   invalid tolerance/angle/format/flags/UTF-8/Latin-1, nil or
 *                   duplicate UUID, non-finite coordinate, invalid arity/index
 *   5  LIMIT      - count/size/capacity/active-job admission limit exceeded
 *   7  PANIC      - Rust panic caught at boundary
 *   8  POISONED   - internal mutex poisoned
 *  15  REFUSED    - exact-solid request refused by UUID (no tessellator)
 *  16  BUSY       - job still running, closing in progress, or active lease held;
 *                   caller must retain token and retry rather than freeing
 *  17  CANCELLED  - job cancelled before target replacement
 *  18  IO_ERROR   - filesystem error creating/syncing/replacing target file
 *
 * Formats:
 *   1  STL binary
 *   2  STL ASCII
 *   3  OBJ
 *
 * Object kinds:
 *   1  Owned Mesh
 *   2  Exact solid/surface (v1 refuses by UUID before target replacement)
 *
 * Job states (narwhal_mesh_export_job_status_v1_t.state):
 *   1  PENDING
 *   2  RUNNING
 *   3  COMPLETED
 *   4  FAILED
 *   5  CANCELLED
 *
 * Ownership, lifecycle, and close-and-drain:
 *  - start_v1 writes a nonzero uint64_t token on OK; on failure *token is untouched.
 *  - poll_v1 writes the current status snapshot on OK; on failure *out_status is untouched.
 *  - cancel_v1 signals cancellation; if the worker has not yet replaced the target,
 *    it aborts leaving any existing target file untouched and transitions to CANCELLED.
 *  - read_v1 returns the required byte length (>= 72) of the immutable terminal result
 *    record and copies into output ONLY when required <= capacity. Insufficient capacity
 *    (including output == NULL, capacity == 0) leaves output bytes untouched.
 *    Returns a negated status code on error (e.g. -16 BUSY while running or closing,
 *    -1 ABSENT for unknown/released tokens, -3 INVALID for null output with capacity > 0).
 *    Caller capacities larger than 512 MiB are accepted whenever required <= capacity.
 *  - release_v1 closes the token: it marks the job closing (rejecting new read_v1
 *    acquisitions) and signals cancellation for pending work. If the worker or any
 *    read lease is still active, release_v1 returns 16 (BUSY) without freeing the
 *    token; the caller retains the token and retries release_v1 until drained. Once
 *    terminal with zero active leases, release_v1 joins the worker outside locks and
 *    frees the token, returning 0 (OK).
 *
 * Serialized result record from read_v1 (little-endian, 72-byte fixed header):
 *   0..4    uint32_t abi_version (= 1)
 *   4..8    uint32_t record_size (= 72)
 *   8..16   uint64_t token
 *   16..20  uint32_t state (3=COMPLETED, 4=FAILED, 5=CANCELLED)
 *   20..24  int32_t  result_status (0=OK, 5=LIMIT, 7=PANIC, 15=REFUSED, 17=CANCELLED, 18=IO_ERROR)
 *   24..28  uint32_t format (1, 2, or 3)
 *   28..32  uint32_t flags (0)
 *   32..40  uint64_t object_count (exported mesh count; 0 on failure/cancel)
 *   40..48  uint64_t triangle_count (exported triangles; 0 on failure/cancel)
 *   48..56  uint64_t refused_count (number of 16-byte UUIDs following header)
 *   56..64  uint64_t message_len (UTF-8 diagnostic/summary byte length)
 *   64..72  uint64_t payload_len (encoded STL/OBJ file bytes; 0 on failure/cancel)
 *   Followed immediately by:
 *     refused_count * 16 bytes: refused object UUIDs in request order
 *     message_len bytes:        UTF-8 diagnostic/summary message
 *     payload_len bytes:        encoded STL/OBJ file payload
 */
#ifdef __cplusplus
extern "C" {
#endif

typedef struct narwhal_mesh_export_object_v1 {
  uint32_t abi_version;    /* must be 1 */
  uint32_t record_size;    /* must be sizeof(narwhal_mesh_export_object_v1_t) */
  uint32_t kind;           /* 1 = owned Mesh, 2 = exact solid/surface */
  uint32_t flags;          /* must be 0 */
  uint8_t uuid[16];        /* non-nil, unique object UUID */
  const uint8_t *name;     /* UTF-8/Latin-1 object name (length name_len) */
  size_t name_len;
  const double *vertices;  /* 3 * vertex_count finite coordinates */
  size_t vertex_count;
  const uint32_t *face_arities; /* face_count arities (each 3 or 4) */
  size_t face_count;
  const int32_t *face_indices;  /* face_index_count local vertex indices */
  size_t face_index_count;
} narwhal_mesh_export_object_v1_t;

typedef struct narwhal_mesh_export_job_start_v1 {
  uint32_t abi_version;       /* must be 1 */
  uint32_t record_size;       /* must be sizeof(narwhal_mesh_export_job_start_v1_t) */
  uint32_t format;            /* 1 = STL binary, 2 = STL ASCII, 3 = OBJ */
  uint32_t flags;             /* must be 0 */
  double tolerance;           /* finite and > 0.0 */
  double angle_deg;           /* finite, > 0.0, and <= 180.0 */
  const uint8_t *output_path; /* optional UTF-8 target path (0 len => memory only) */
  size_t output_path_len;
  const uint8_t *unit_name;   /* optional UTF-8 unit name (0 len => "Millimeters") */
  size_t unit_name_len;
  const narwhal_mesh_export_object_v1_t *objects; /* object_count records */
  size_t object_count;
} narwhal_mesh_export_job_start_v1_t;

typedef struct narwhal_mesh_export_job_status_v1 {
  uint32_t abi_version;   /* 1 */
  uint32_t record_size;   /* sizeof(narwhal_mesh_export_job_status_v1_t) */
  uint32_t state;         /* 1..5 */
  int32_t result_status;  /* 0 while non-terminal, else 0/5/7/15/17/18 */
  uint32_t closing;       /* 1 if release_v1 closing was requested */
  uint32_t reserved;      /* 0 */
  uint64_t object_count;
  uint64_t triangle_count;
  uint64_t refused_count;
  uint64_t payload_bytes;
} narwhal_mesh_export_job_status_v1_t;

uint32_t narwhal_mesh_export_job_abi(void); /* 1 */
int32_t narwhal_mesh_export_job_start_v1(
    const narwhal_mesh_export_job_start_v1_t *request, uint64_t *token);
int32_t narwhal_mesh_export_job_poll_v1(
    uint64_t token, narwhal_mesh_export_job_status_v1_t *out_status);
int32_t narwhal_mesh_export_job_cancel_v1(uint64_t token);
int64_t narwhal_mesh_export_job_read_v1(uint64_t token, uint8_t *output,
                                        size_t capacity);
int32_t narwhal_mesh_export_job_release_v1(uint64_t token);

#ifdef __cplusplus
}
#endif
#endif
