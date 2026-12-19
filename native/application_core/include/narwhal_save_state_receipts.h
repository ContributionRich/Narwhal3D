/* SPDX-License-Identifier: GPL-3.0-or-later */
#ifndef NARWHAL_SAVE_STATE_RECEIPTS_H
#define NARWHAL_SAVE_STATE_RECEIPTS_H
#include <stddef.h>
#include <stdint.h>
/* Staged-history markers and native save-completion receipts ABI v1 (#686, OURS policy).
 *
 * Scope:
 *   This module captures the staged history markers (document UUID, existing history
 *   handle, top_serial, state_id, uncertain generation, job id/kind, target UTF-8 path),
 *   consumes async completion once, and emits immutable saved-marker/modified decisions:
 *     - CURRENT_SAVED: same document/history and staged markers equal current history
 *     - STAGED_ONLY: same document/history, history moved since staging; emit staged
 *       markers and modified=true so Undo back to the staged state reads unmodified
 *     - STALE_DOCUMENT: document UUID or history handle changed (e.g. D -> E switch);
 *       never marks E saved or emits markers for E
 *     - FAILED / CANCELLED: completion failed or cancelled; cannot advance saved markers
 *   Autosave jobs never mark the document saved (should_mark_saved=0, should_update_path=0).
 *   FLAG_AUTOSAVE_MATCHED_AT_COMPLETION records only that history had not moved at the
 *   moment of completion; callers evaluating recovery later MUST recheck live history
 *   markers against saved_* and verify file existence at use time.
 *
 * Ownership, lifetime, and close-and-drain:
 *   - capture_v1 borrows request and target_path only for the call, atomically reads
 *     live history markers from the existing single history registry, copies inputs into
 *     bounded native storage, and writes a non-zero generation-tagged token to *token.
 *     If Undo/Redo navigation is pending or an edit record is open and captured,
 *     capture_v1 returns BUSY (16) without creating a receipt (caller retries once
 *     settled). Failed capture leaves *token untouched and allocates no receipt.
 *   - complete_v1 consumes a Pending receipt at most once under a fixed lock order
 *     (HISTORY_REGISTRY -> receipt STORE) and transitions it to Completed, freezing its
 *     serialized receipt bytes. A second complete_v1 on the same token returns
 *     DUPLICATE (15) without mutating the receipt.
 *   - read_v1 copies the serialized receipt only when capacity >= required length;
 *     insufficient capacity (including NULL output with capacity == 0) returns the
 *     required byte length and leaves output bytes untouched. For an unknown or
 *     already-released token, read_v1 returns -NARWHAL_SAVE_STATE_RECEIPTS_ABSENT (-1).
 *   - release_v1 frees the receipt token once and retires it, returning OK (0). For an
 *     unknown or already-released token (including 0), release_v1 and complete_v1
 *     return ABSENT (1), while read_v1 returns -ABSENT (-1).
 *   - close_v1(document_id) transitions that document's coordinator scope to Closing:
 *     it rejects new capture_v1 calls for document_id (CLOSED=17) and cancels all
 *     Pending receipts for document_id so a subsequent complete_v1 resolves as
 *     CANCELLED without advancing saved markers (even if the history was already closed).
 *     If any live receipt tokens remain unreleased for document_id, close_v1 returns
 *     BUSY (16) without freeing those tokens; caller retains/completes/releases them and
 *     retries close_v1 until OK (0).
 *   - Bounds (OURS): at most 4096 live receipts, 65536 closed document tombstones,
 *     and 8192 UTF-8 bytes per target_path (non-empty, no interior NUL).
 *
 * Status codes (int32_t):
 *   0  OK               success
 *   1  ABSENT           unknown or already-released token (read_v1 returns -1)
 *   3  INVALID          null/misaligned/aliased pointer, bad abi_version/record_size,
 *                       nil UUID, zero history/job_id, bad kind/outcome, invalid UTF-8
 *   5  LIMIT            bounded admission limit or length overflow
 *   7  PANIC            Rust panic caught at ABI boundary
 *   8  POISONED         internal lock poisoned (fail closed)
 *  10  HISTORY_UNKNOWN  history handle not found in the existing history registry
 *  15  DUPLICATE        complete_v1 called more than once for the same token
 *  16  BUSY             capture_v1 rejected while Undo/Redo nav or captured edit is open,
 *                       or close_v1 has live unreleased receipts for document_id; retry
 *  17  CLOSED           capture_v1 rejected because document_id is closing or closed
 *
 * Serialized receipt wire layout returned by read_v1 (little-endian, 152 + target_len):
 *    0..4    uint32_t abi_version = 1
 *    4..8    uint32_t record_size = 152 + target_len
 *    8..16   uint64_t token
 *   16..24   uint64_t job_id
 *   24..28   uint32_t job_kind (1=user, 2=autosave)
 *   28..32   uint32_t phase (1=pending, 2=completed)
 *   32..36   uint32_t outcome (0=none, 1=succeeded, 2=failed, 3=cancelled)
 *   36..40   uint32_t decision (0=none, 1=current_saved, 2=staged_only,
 *                               3=stale_document, 4=failed, 5=cancelled)
 *   40..44   uint32_t flags (bit0: staged_uncertain, bit1: has_saved_markers,
 *                            bit2: should_mark_saved, bit3: should_update_path,
 *                            bit4: modified, bit5: saved_uncertain,
 *                            bit6: cancelled_by_close,
 *                            bit7: autosave_matched_at_completion)
 *   44..48   uint32_t reserved = 0
 *   48..64   uint8_t  staged_document_id[16]
 *   64..72   uint64_t staged_history
 *   72..80   uint64_t staged_top_serial
 *   80..88   uint64_t staged_state_id
 *   88..96   uint64_t staged_uncertain_generation (0 when !staged_uncertain)
 *   96..112  uint8_t  completion_document_id[16] (all zeros while pending)
 *  112..120  uint64_t completion_history (0 while pending)
 *  120..128  uint64_t saved_top_serial (0 when !has_saved_markers)
 *  128..136  uint64_t saved_state_id (0 when !has_saved_markers)
 *  136..144  uint64_t saved_uncertain_generation (0 when !has_saved_markers || !saved_uncertain)
 *  144..152  uint64_t target_len
 *  152..152+target_len uint8_t target_path[target_len] (UTF-8, no NUL)
 */
#ifdef __cplusplus
extern "C" {
#endif

#define NARWHAL_SAVE_STATE_RECEIPTS_ABI_VERSION 1u

#define NARWHAL_SAVE_STATE_RECEIPTS_OK 0
#define NARWHAL_SAVE_STATE_RECEIPTS_ABSENT 1
#define NARWHAL_SAVE_STATE_RECEIPTS_INVALID 3
#define NARWHAL_SAVE_STATE_RECEIPTS_LIMIT 5
#define NARWHAL_SAVE_STATE_RECEIPTS_PANIC 7
#define NARWHAL_SAVE_STATE_RECEIPTS_POISONED 8
#define NARWHAL_SAVE_STATE_RECEIPTS_HISTORY_UNKNOWN 10
#define NARWHAL_SAVE_STATE_RECEIPTS_DUPLICATE 15
#define NARWHAL_SAVE_STATE_RECEIPTS_BUSY 16
#define NARWHAL_SAVE_STATE_RECEIPTS_CLOSED 17

#define NARWHAL_SAVE_STATE_JOB_USER 1u
#define NARWHAL_SAVE_STATE_JOB_AUTOSAVE 2u

#define NARWHAL_SAVE_STATE_PHASE_PENDING 1u
#define NARWHAL_SAVE_STATE_PHASE_COMPLETED 2u

#define NARWHAL_SAVE_STATE_OUTCOME_NONE 0u
#define NARWHAL_SAVE_STATE_OUTCOME_SUCCEEDED 1u
#define NARWHAL_SAVE_STATE_OUTCOME_FAILED 2u
#define NARWHAL_SAVE_STATE_OUTCOME_CANCELLED 3u

#define NARWHAL_SAVE_STATE_DECISION_NONE 0u
#define NARWHAL_SAVE_STATE_DECISION_CURRENT_SAVED 1u
#define NARWHAL_SAVE_STATE_DECISION_STAGED_ONLY 2u
#define NARWHAL_SAVE_STATE_DECISION_STALE_DOCUMENT 3u
#define NARWHAL_SAVE_STATE_DECISION_FAILED 4u
#define NARWHAL_SAVE_STATE_DECISION_CANCELLED 5u

#define NARWHAL_SAVE_STATE_FLAG_STAGED_UNCERTAIN (1u << 0)
#define NARWHAL_SAVE_STATE_FLAG_HAS_SAVED_MARKERS (1u << 1)
#define NARWHAL_SAVE_STATE_FLAG_SHOULD_MARK_SAVED (1u << 2)
#define NARWHAL_SAVE_STATE_FLAG_SHOULD_UPDATE_PATH (1u << 3)
#define NARWHAL_SAVE_STATE_FLAG_MODIFIED (1u << 4)
#define NARWHAL_SAVE_STATE_FLAG_SAVED_UNCERTAIN (1u << 5)
#define NARWHAL_SAVE_STATE_FLAG_CANCELLED_BY_CLOSE (1u << 6)
#define NARWHAL_SAVE_STATE_FLAG_AUTOSAVE_MATCHED_AT_COMPLETION (1u << 7)

typedef struct narwhal_save_state_receipts_capture_v1 {
  uint32_t abi_version;       /* must be 1 */
  uint32_t record_size;       /* must be sizeof(this struct) = 64 */
  uint64_t history;           /* existing history handle (> 0) */
  uint64_t job_id;            /* SaveJobs job handle (> 0) */
  uint32_t job_kind;          /* 1=user, 2=autosave */
  uint32_t reserved;          /* must be 0 */
  uint8_t document_id[16];    /* non-nil 16-byte document UUID */
  const uint8_t *target_path; /* UTF-8 bytes, 1..=8192 bytes, no NUL */
  uint64_t target_len;        /* byte length of target_path */
} narwhal_save_state_receipts_capture_v1_t;

typedef struct narwhal_save_state_receipts_complete_v1 {
  uint32_t abi_version;            /* must be 1 */
  uint32_t record_size;            /* must be sizeof(this struct) = 48 */
  uint64_t token;                  /* token issued by capture_v1 (!= 0) */
  uint64_t current_history;        /* current document history handle (> 0) */
  uint32_t outcome;                /* 1=succeeded, 2=failed, 3=cancelled */
  uint32_t reserved;               /* must be 0 */
  uint8_t current_document_id[16]; /* non-nil 16-byte current document UUID */
} narwhal_save_state_receipts_complete_v1_t;

uint32_t narwhal_save_state_receipts_abi(void); /* 1 */
int32_t narwhal_save_state_receipts_capture_v1(
    const narwhal_save_state_receipts_capture_v1_t *request, uint64_t *token);
int32_t narwhal_save_state_receipts_complete_v1(
    const narwhal_save_state_receipts_complete_v1_t *request);
int64_t narwhal_save_state_receipts_read_v1(uint64_t token, uint8_t *output,
                                            size_t capacity);
int32_t narwhal_save_state_receipts_release_v1(uint64_t token);
int32_t narwhal_save_state_receipts_close_v1(const uint8_t *document_id);

#ifdef __cplusplus
}
#endif
#endif
