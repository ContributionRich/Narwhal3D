/* SPDX-License-Identifier: GPL-3.0-or-later */
#ifndef NARWHAL_SHADOW_JOB_QUEUE_H
#define NARWHAL_SHADOW_JOB_QUEUE_H
#include <stddef.h>
#include <stdint.h>

/* A8 save-shadow bounded native work queue and sanitized outcome ABI v1 (#687, OURS policy).
 *
 * Queue and ownership model:
 *  - Bounded 1-active / 1-newest-pending queue per generation-tagged queue_token.
 *  - At most 64 live queues per process; queue and job tokens are nonzero u64 values,
 *    monotonically allocated and never reused within the process.
 *  - enqueue_v1 borrows input spans (save_bytes, optional archive_hint, optional
 *    16-byte non-nil job_uuid) for the call only, copies save_bytes into a queue-owned
 *    private scratch directory, and never opens or modifies any caller target file.
 *  - One-active / one-newest-pending admission: when an active job is running and a
 *    pending job is waiting, a newer enqueue replaces the older pending job; the
 *    replaced job is emitted once with outcome Superseded and its private scratch copy
 *    is removed immediately. An active job is never cancelled by a newer enqueue.
 *  - Auto execution (flags == 0): a Rust worker thread invokes only the trusted
 *    installed narwhal-converter-supervisor CLI (--timeout-ms, --max-output,
 *    --memory-mib, --cancel-on-stdin-close, allow-listed --env, --) over the trusted
 *    installed narwhal3d/mirror_job.py worker. C ABI inputs cannot specify any
 *    executable or argv.
 *  - Manual completion (flags bit0 = 1): enqueues into the same bounded queue without
 *    spawning a background worker; complete_v1 consumes a bounded supervisor Report
 *    JSON (and optional NWMRC01 streams) for deterministic protocol/error testing.
 *  - Canonical comparison: whenever both NWMRC01 streams (live/rhino3dm and mirror/
 *    native) are present, narwhal_document_mirror::compare is used. Malformed or
 *    truncated supervisor Report JSON, malformed or truncated worker markers, nonzero
 *    exit codes, timeouts, cancellations, and malformed record streams never produce
 *    Matched.
 *  - Sanitized outcome/notice ownership: private filesystem paths, usernames, raw OS
 *    error strings, object/layer names, user text, and geometry never enter outcomes or
 *    user notices. Diagnostics carry table, record UUID, field name, and SHA-256
 *    digests only. Non-interactive jobs (interactive == 0) and Matched, Superseded,
 *    Unavailable, SkippedVersion, or Cancelled outcomes never produce a user notice.
 *
 * Capacity, close, and drain lifecycle:
 *  - take_v1 uses caller capacity / query-required-length semantics:
 *      * output == NULL && capacity == 0 queries the required byte length without
 *        consuming the queued outcome;
 *      * capacity < required returns required length, leaves output untouched, and
 *        does not consume the outcome;
 *      * capacity >= required copies the serialized outcome record into output and
 *        consumes it FIFO;
 *      * returns 0 when the queue is live and empty, or a negated status (< 0) on error.
 *  - close_v1(queue_token) transitions the queue to CLOSING: rejects new enqueue_v1
 *    calls (status 14 STALE), cancels pending work (no late notice), and revokes ONLY
 *    the owned active supervisor CLI stdin lease (--cancel-on-stdin-close). Never blocks
 *    under Rust locks and never frees an active queue.
 *  - drain_v1(queue_token, timeout_ms) is the single documented release route for a
 *    queue_token. It waits up to timeout_ms for active leases/workers to exit, removes
 *    all private scratch copies, and frees the queue once idle (0 OK). If an active
 *    lease is still draining when timeout_ms elapses, drain_v1 returns 15 BUSY without
 *    freeing: the caller MUST retain queue_token and retry drain_v1. Once freed,
 *    queue_token is dead and subsequent calls return 1 ABSENT.
 *
 * Status codes:
 *   0  OK          - operation succeeded
 *   1  ABSENT      - unknown or already-freed queue_token / job_token
 *   3  INVALID     - null/misaligned/aliasing pointer, bad abi_version or record_size,
 *                    invalid UTF-8/NUL, invalid UUID length/nil UUID, invalid flags
 *   5  LIMIT       - admission bound or arithmetic overflow exceeded
 *   7  PANIC       - caught Rust panic at ABI boundary
 *   8  POISONED    - internal mutex poisoned (fail closed)
 *  14  STALE       - queue closing (enqueue), queue not closing (drain), or wrong state
 *  15  BUSY        - active worker/lease still running (retain/retry, never free)
 *  16  UNAVAILABLE - trusted supervisor or worker runtime unavailable
 *
 * Serialized outcome record returned by take_v1 (little-endian, 168-byte header):
 *   0..4     uint32_t abi_version (= 1)
 *   4..8     uint32_t record_size (= 168 + stage_len + reason_len + notice_len
 *                                        + table_len + field_len + summary_len)
 *   8..16    uint64_t queue_token
 *  16..24    uint64_t job_token
 *  24..40    uint8_t  job_uuid[16]
 *  40..44    uint32_t outcome (1=matched, 2=mismatch, 3=refused, 4=failed,
 *                             5=timed_out, 6=superseded, 7=unavailable,
 *                             8=skipped_version, 9=cancelled)
 *  44..48    uint32_t flags (bit0: has_notice, bit1: has_diagnostic,
 *                           bit2: has_stream_digests, bit3: interactive)
 *  48..52    int32_t  supervisor_returncode (-1 when not run or cancelled)
 *  52..56    uint32_t reserved (= 0)
 *  56..88    uint8_t  live_stream_sha256[32]
 *  88..120   uint8_t  mirror_stream_sha256[32]
 * 120..136   uint8_t  diff_record_uuid[16]
 * 136..140   uint32_t stage_len
 * 140..144   uint32_t reason_len
 * 144..148   uint32_t notice_len
 * 148..152   uint32_t table_len
 * 152..156   uint32_t field_len
 * 156..160   uint32_t summary_len
 * 160..168   uint64_t elapsed_ms
 * 168..      UTF-8 payloads in order: stage, reason, notice, table, field, summary
 */
#ifdef __cplusplus
extern "C" {
#endif

enum {
  NARWHAL_SHADOW_QUEUE_OK = 0,
  NARWHAL_SHADOW_QUEUE_ABSENT = 1,
  NARWHAL_SHADOW_QUEUE_INVALID = 3,
  NARWHAL_SHADOW_QUEUE_LIMIT = 5,
  NARWHAL_SHADOW_QUEUE_PANIC = 7,
  NARWHAL_SHADOW_QUEUE_POISONED = 8,
  NARWHAL_SHADOW_QUEUE_STALE = 14,
  NARWHAL_SHADOW_QUEUE_BUSY = 15,
  NARWHAL_SHADOW_QUEUE_UNAVAILABLE = 16
};

enum {
  NARWHAL_SHADOW_ACTION_STARTED = 1,
  NARWHAL_SHADOW_ACTION_QUEUED = 2,
  NARWHAL_SHADOW_ACTION_SKIPPED_VERSION = 3,
  NARWHAL_SHADOW_ACTION_UNAVAILABLE = 4
};

enum {
  NARWHAL_SHADOW_OUTCOME_MATCHED = 1,
  NARWHAL_SHADOW_OUTCOME_MISMATCH = 2,
  NARWHAL_SHADOW_OUTCOME_REFUSED = 3,
  NARWHAL_SHADOW_OUTCOME_FAILED = 4,
  NARWHAL_SHADOW_OUTCOME_TIMED_OUT = 5,
  NARWHAL_SHADOW_OUTCOME_SUPERSEDED = 6,
  NARWHAL_SHADOW_OUTCOME_UNAVAILABLE = 7,
  NARWHAL_SHADOW_OUTCOME_SKIPPED_VERSION = 8,
  NARWHAL_SHADOW_OUTCOME_CANCELLED = 9
};

enum {
  NARWHAL_SHADOW_ENQUEUE_FLAG_MANUAL = 1u
};

enum {
  NARWHAL_SHADOW_COMPLETE_FLAG_REPORT = 1u
};

typedef struct narwhal_shadow_job_queue_enqueue_v1 {
  uint32_t abi_version;        /* must be 1 */
  uint32_t record_size;        /* must be sizeof(this struct) = 80 */
  uint64_t queue_token;        /* 0 to create a new queue; nonzero for live queue */
  uint32_t save_version;       /* 8 for shadow compare; != 8 -> skipped_version */
  uint32_t interactive;        /* 0 = headless, 1 = interactive */
  uint32_t flags;              /* 0 = auto supervisor CLI, 1 = manual complete_v1 */
  uint32_t timeout_ms;         /* 0 = default (120000 ms), else 1..=3600000 */
  const uint8_t *save_bytes;   /* completed-save bytes; borrowed for call only */
  uint64_t save_bytes_len;     /* byte length (> 0 when save_version == 8) */
  const uint8_t *archive_hint; /* optional UTF-8 path hint; never echoed in notices */
  uint64_t archive_hint_len;   /* byte length (<= 4096) */
  const uint8_t *job_uuid;     /* optional 16-byte non-nil UUID */
  uint64_t job_uuid_len;       /* must be 0 or 16 */
} narwhal_shadow_job_queue_enqueue_v1_t;

typedef struct narwhal_shadow_job_queue_enqueue_reply_v1 {
  uint32_t abi_version;          /* written: 1 */
  uint32_t record_size;          /* written: sizeof(this struct) = 40 */
  uint64_t queue_token;          /* live generation-tagged queue token */
  uint64_t job_token;            /* admitted job token */
  uint64_t superseded_job_token; /* nonzero if an earlier pending job was replaced */
  uint32_t action;               /* NARWHAL_SHADOW_ACTION_* */
  uint32_t reserved;             /* 0 */
} narwhal_shadow_job_queue_enqueue_reply_v1_t;

typedef struct narwhal_shadow_job_queue_complete_v1 {
  uint32_t abi_version;         /* must be 1 */
  uint32_t record_size;         /* must be sizeof(this struct) = 80 */
  uint64_t queue_token;         /* live queue token */
  uint64_t job_token;           /* 0 = await queue idle (flags==0); nonzero = job */
  uint32_t timeout_ms;          /* await timeout in ms (0 = poll) */
  uint32_t flags;               /* 0 = await auto job(s); 1 = submit manual Report */
  const uint8_t *report_json;   /* bounded supervisor Report JSON (when flags == 1) */
  uint64_t report_json_len;     /* byte length (<= 2 MiB; must be 0 when flags == 0) */
  const uint8_t *live_stream;   /* optional NWMRC01 live stream (when flags == 1) */
  uint64_t live_stream_len;     /* byte length */
  const uint8_t *mirror_stream; /* optional NWMRC01 mirror stream (when flags == 1) */
  uint64_t mirror_stream_len;   /* byte length */
} narwhal_shadow_job_queue_complete_v1_t;

int32_t narwhal_shadow_job_queue_enqueue_v1(
    const narwhal_shadow_job_queue_enqueue_v1_t *request,
    narwhal_shadow_job_queue_enqueue_reply_v1_t *reply);

int32_t narwhal_shadow_job_queue_complete_v1(
    const narwhal_shadow_job_queue_complete_v1_t *request);

int64_t narwhal_shadow_job_queue_take_v1(uint64_t queue_token, uint8_t *output,
                                         size_t capacity);

int32_t narwhal_shadow_job_queue_close_v1(uint64_t queue_token);

int32_t narwhal_shadow_job_queue_drain_v1(uint64_t queue_token,
                                          uint32_t timeout_ms);

#ifdef __cplusplus
}
#endif
#endif
