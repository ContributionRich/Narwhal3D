/* SPDX-License-Identifier: GPL-3.0-or-later */
#ifndef NARWHAL_LOAD_PAYLOAD_EXECUTOR_H
#define NARWHAL_LOAD_PAYLOAD_EXECUTOR_H
#include <stdint.h>

/* Native load payload executor ABI v1 (#685, OURS policy).
 *
 * Ordering (newest request wins, cancellation, document guard) is the existing
 * load-job policy; each executor owns one private queue of it.
 *  - submit_v1 with executor_token == 0 creates an executor (max 64 per process).
 *    Path spans are UTF-8, borrowed for the call only and copied.
 *  - complete_v1 advances one step against the host's current guard. A started job
 *    runs a Rust worker thread that copies source into
 *    stage_dir/narwhal-load-<executor>-<job>.stage. Actions: IDLE, WAIT, STARTED,
 *    READY (payload staged), DISCARDED (superseded/cancelled/guard changed),
 *    FAILED. DISCARDED/FAILED payloads are disposed (stage removed) exactly once.
 *  - take_v1 rechecks the guard and moves a READY payload under a lease. The stage
 *    path is written only if path_capacity suffices (no terminator); *path_required
 *    always receives the needed length; CAPACITY changes nothing else. A changed
 *    guard disposes the payload and returns STALE.
 *  - cancel_v1(job) cancels pending and active work; cancel_v1(lease) releases the
 *    lease and deletes its stage file. This is the only release route for a lease.
 *  - drain_v1 closes: new submit/complete/take return CLOSED. BUSY means a worker is
 *    still running or a lease is outstanding: keep the token and call again. OK means
 *    every payload is disposed and the token is freed.
 * Live document hydration/commit of the staged file is not implemented here. */

enum {
  NARWHAL_LPE_OK = 0, NARWHAL_LPE_ABSENT = 1, NARWHAL_LPE_INVALID = 3,
  NARWHAL_LPE_CAPACITY = 4, NARWHAL_LPE_LIMIT = 5, NARWHAL_LPE_PANIC = 7,
  NARWHAL_LPE_POISONED = 8, NARWHAL_LPE_CLOSED = 13, NARWHAL_LPE_STALE = 14,
  NARWHAL_LPE_BUSY = 15
};
enum {
  NARWHAL_LPE_ACTION_IDLE = 0, NARWHAL_LPE_ACTION_WAIT = 1,
  NARWHAL_LPE_ACTION_STARTED = 2, NARWHAL_LPE_ACTION_READY = 3,
  NARWHAL_LPE_ACTION_DISCARDED = 4, NARWHAL_LPE_ACTION_FAILED = 5
};
#define NARWHAL_LPE_SUBMIT_FLAG_STRICT 1u
#define NARWHAL_LPE_COMPLETE_FLAG_PAUSED 1u

typedef struct { uint64_t model, context, serial, state; } narwhal_load_guard_v1;
typedef struct {
  uint32_t abi_version, record_size; /* 1, 88 */
  uint64_t executor_token;
  narwhal_load_guard_v1 guard;
  uint32_t flags, reserved;
  const uint8_t *source_path; uint64_t source_path_len;
  const uint8_t *stage_dir; uint64_t stage_dir_len;
} narwhal_load_payload_submit_v1;
typedef struct {
  uint32_t abi_version, record_size; /* 1, 32 */
  uint64_t executor_token, job_token, replaced_job_token;
} narwhal_load_payload_submit_reply_v1;
typedef struct {
  uint32_t abi_version, record_size; /* 1, 56 */
  uint64_t executor_token;
  narwhal_load_guard_v1 guard;
  uint32_t flags, reserved;
} narwhal_load_payload_complete_v1;
typedef struct {
  uint32_t abi_version, record_size; /* 1, 40 */
  uint32_t action, reserved;
  uint64_t job_token, live_payloads, disposed_payloads;
} narwhal_load_payload_complete_reply_v1;
typedef struct {
  uint32_t abi_version, record_size; /* 1, 56 */
  uint64_t executor_token, job_token;
  narwhal_load_guard_v1 guard;
} narwhal_load_payload_take_v1;
typedef struct {
  uint32_t abi_version, record_size; /* 1, 56 */
  uint64_t lease_token, byte_len;
  uint8_t sha256[32];
} narwhal_load_payload_take_reply_v1;
typedef struct {
  uint32_t abi_version, record_size; /* 1, 40 */
  uint64_t live_payloads, outstanding_leases, running_workers, disposed_payloads;
} narwhal_load_payload_drain_reply_v1;

int32_t narwhal_load_payload_executor_submit_v1(const narwhal_load_payload_submit_v1 *request,
                                                narwhal_load_payload_submit_reply_v1 *reply);
int32_t narwhal_load_payload_executor_complete_v1(const narwhal_load_payload_complete_v1 *request,
                                                  narwhal_load_payload_complete_reply_v1 *reply);
int32_t narwhal_load_payload_executor_take_v1(const narwhal_load_payload_take_v1 *request,
                                              narwhal_load_payload_take_reply_v1 *reply,
                                              uint8_t *path_out, uint64_t path_capacity,
                                              uint64_t *path_required);
int32_t narwhal_load_payload_executor_cancel_v1(uint64_t executor_token, uint64_t token);
int32_t narwhal_load_payload_executor_drain_v1(uint64_t executor_token,
                                               narwhal_load_payload_drain_reply_v1 *reply);
#endif
