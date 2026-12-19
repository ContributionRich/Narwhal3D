/* SPDX-License-Identifier: GPL-3.0-or-later */
#ifndef NARWHAL_BINDING_SWITCH_PREPARE_H
#define NARWHAL_BINDING_SWITCH_PREPARE_H
#include <stddef.h>
#include <stdint.h>
/* Private binding-candidate preparation, sealing and rollback ABI v1
 * (A1 S3 future slice 3b, OURS policy).
 *
 * Isolation and non-publication:
 *  - prepare_v1 validates caller-supplied candidate records (abi_version=1,
 *    record_size, non-nil duplicate-free UUID16, bounded ASCII graphic master
 *    key, exact nonzero generation) against Store::table via the read-only
 *    Store::prepare_private_binding_candidate accessor, pins immutable exact
 *    Arc<Entry> handles, and returns a nonzero generation-tagged transaction
 *    token. It never reads or mutates Store.objects and creates no Undo record.
 *  - Empty candidate (count == 0, records_byte_len == 0) prepares and seals to
 *    an empty private result (record_count == 0) without reading Store.objects.
 *  - commit_v1 ONLY seals a Prepared candidate for inspection/ownership transfer;
 *    it never swaps, clears, restores, or otherwise publishes to Store.objects.
 *  - abort_v1 discards a Prepared candidate and drains its transaction pins; it
 *    refuses Sealed candidates (17 ALREADY_SEALED).
 *  - release_v1 closes either Prepared or Sealed ownership and drains pins
 *    (any open inspection lease continues holding its own cloned pin handle
 *    until inspect_lease_release_v1 drains the final reference).
 *  - Generation-tagged transaction and inspection-lease tokens prevent stale
 *    reuse even after slot reuse or close/reopen. These tokens are NOT an
 *    active binding epoch or proof of active-map concurrency protection.
 *
 * Close-and-drain lifecycle:
 *  - close_v1 advances the lifecycle epoch, rejects new prepare_v1 and
 *    inspect_lease_acquire_v1 calls (16 CLOSED, including in-flight prepares
 *    spanning close/reopen), and cancels pending Prepared transactions.
 *  - If any Sealed transaction, open inspection lease, or in-flight
 *    inspect_v1 / inspect_lease_read_v1 / prepare_v1 pin reference remains,
 *    close_v1 returns 15 BUSY without freeing retained ownership or open
 *    leases; callers retain, release active tokens/leases, allow in-flight
 *    reads/prepares to finish, and retry close_v1. Once drained (or idle),
 *    close_v1 drains slot storage and returns 0 OK.
 *  - reopen_v1 succeeds (0 OK) only when 0 transactions and 0 leases remain;
 *    otherwise it returns 15 BUSY.
 *
 * Inspection output contract:
 *  - inspect_v1 and inspect_lease_read_v1 return the required byte length
 *    (>= 48) and copy ONLY when required <= capacity; insufficient capacity
 *    (including output == NULL && capacity == 0) leaves output untouched.
 *    Errors return a negated status.
 *
 * Serialized inspection layout (little-endian):
 *   Header (48 bytes):
 *     0: u32 abi_version (= 1)
 *     4: u32 record_size (= 48)
 *     8: u64 token
 *    16: u32 state (1 = PREPARED, 2 = SEALED)
 *    20: u32 flags (= 0)
 *    24: u64 record_count
 *    32: u64 pinned_bytes (sum of data_len + recipe_len)
 *    40: u64 reserved (= 0)
 *   Record (104 + key_len + data_len + recipe_len + wrapper_len bytes, sorted
 *           by uuid):
 *     0: u32 abi_version (= 1)
 *     4: u32 record_size (= 104 + key_len + data_len + recipe_len + wrapper_len)
 *     8: u32 kind (= 1)
 *    12: u32 flags (bit 0 = HAS_RECIPE)
 *    16: u8[16] uuid
 *    32: u64 generation
 *    40: u64 key_len
 *    48: u64 data_len
 *    56: u64 recipe_len
 *    64: u64 wrapper_len
 *    72: u8[32] sha256
 *   followed by key, opaque data bytes, optional recipe bytes, wrapper bytes.
 *
 * Statuses: 0 ok, 1 absent, 2 generation mismatch, 3 invalid, 5 limit,
 * 6 corrupt, 7 panic, 8 poisoned, 15 busy, 16 closed, 17 already sealed.
 */
#ifdef __cplusplus
extern "C" {
#endif

#define NARWHAL_BINDING_SWITCH_PREPARE_ABI_VERSION 1u
#define NARWHAL_BINDING_SWITCH_PREPARE_STATE_PREPARED 1u
#define NARWHAL_BINDING_SWITCH_PREPARE_STATE_SEALED 2u
#define NARWHAL_BINDING_SWITCH_PREPARE_RECORD_KIND_BINDING 1u
#define NARWHAL_BINDING_SWITCH_PREPARE_FLAG_HAS_RECIPE 1u

#define NARWHAL_BINDING_SWITCH_PREPARE_STATUS_OK 0
#define NARWHAL_BINDING_SWITCH_PREPARE_STATUS_ABSENT 1
#define NARWHAL_BINDING_SWITCH_PREPARE_STATUS_GENERATION_MISMATCH 2
#define NARWHAL_BINDING_SWITCH_PREPARE_STATUS_INVALID 3
#define NARWHAL_BINDING_SWITCH_PREPARE_STATUS_LIMIT 5
#define NARWHAL_BINDING_SWITCH_PREPARE_STATUS_CORRUPT 6
#define NARWHAL_BINDING_SWITCH_PREPARE_STATUS_PANIC 7
#define NARWHAL_BINDING_SWITCH_PREPARE_STATUS_POISONED 8
#define NARWHAL_BINDING_SWITCH_PREPARE_STATUS_BUSY 15
#define NARWHAL_BINDING_SWITCH_PREPARE_STATUS_CLOSED 16
#define NARWHAL_BINDING_SWITCH_PREPARE_STATUS_ALREADY_SEALED 17

typedef struct narwhal_binding_switch_candidate_record_v1 {
  uint32_t abi_version; /* must be 1 */
  uint32_t record_size; /* must be sizeof(this struct) == 48 */
  uint8_t object[16];   /* non-nil UUID16 */
  uint64_t generation;  /* must be nonzero */
  const uint8_t *key;   /* key_len readable ASCII graphic bytes */
  uint64_t key_len;     /* 1..=256 */
} narwhal_binding_switch_candidate_record_v1_t;

typedef struct narwhal_binding_switch_prepare_request_v1 {
  uint32_t abi_version; /* must be 1 */
  uint32_t record_size; /* must be sizeof(this struct) == 32 */
  uint64_t count;
  const narwhal_binding_switch_candidate_record_v1_t *records;
  uint64_t records_byte_len; /* must equal count * sizeof(record) */
} narwhal_binding_switch_prepare_request_v1_t;

typedef struct narwhal_binding_switch_commit_receipt_v1 {
  uint32_t abi_version; /* caller sets 1 */
  uint32_t record_size; /* caller sets sizeof(this struct) == 32 */
  uint64_t token;
  uint64_t record_count;
  uint64_t pinned_bytes;
} narwhal_binding_switch_commit_receipt_v1_t;

typedef struct narwhal_binding_switch_prepare_stats_v1 {
  uint32_t abi_version; /* caller sets 1 */
  uint32_t record_size; /* caller sets sizeof(this struct) == 88 */
  uint64_t open_transactions;
  uint64_t prepared_transactions;
  uint64_t sealed_transactions;
  uint64_t open_inspection_leases;
  uint64_t live_pinned_records;
  uint64_t live_pinned_bytes;
  uint64_t max_transactions;
  uint64_t max_inspection_leases;
  uint64_t max_pinned_bytes;
  uint32_t closing; /* 1 when closing/closed, 0 when open */
  uint32_t reserved;
} narwhal_binding_switch_prepare_stats_v1_t;

/* Caller buffer, alignment, and non-overlap contract:
 *  - Record structs begin with {uint32_t abi_version = 1, uint32_t record_size}.
 *  - prepare_v1, commit_v1, and stats_v1 require a non-NULL, naturally aligned
 *    struct pointer addressing at least an initialized, readable 8-byte
 *    {abi_version, record_size} header; when those 8 bytes match ABI_VERSION
 *    (1) and the expected sizeof(struct), the pointer MUST address the full
 *    aligned struct (readable for prepare_v1; readable header + writable full
 *    struct for commit_v1 and stats_v1).
 *  - prepare_v1 requires `token` to address one aligned, writable uint64_t that
 *    does NOT overlap `request`, `records` (when count > 0), or any record's
 *    `key` span; overlapping spans are rejected with 3 INVALID before writes.
 *  - When count > 0, `records` must address `count` aligned, readable
 *    narwhal_binding_switch_candidate_record_v1_t structs and each record's `key`
 *    must address `key_len` readable bytes for the duration of the call.
 *  - inspect_v1 and inspect_lease_read_v1 accept output == NULL && capacity == 0
 *    as a size query; otherwise `output` must address `capacity` writable
 *    bytes (capacity <= PTRDIFF_MAX). Insufficient capacity leaves `output`
 *    byte-for-byte untouched.
 *  - inspect_lease_acquire_v1 requires `lease_token` to address one aligned,
 *    writable uint64_t.
 */
uint32_t narwhal_binding_switch_prepare_abi(void); /* 1 */
int32_t narwhal_binding_switch_prepare_prepare_v1(
    const narwhal_binding_switch_prepare_request_v1_t *request,
    uint64_t *token);
int64_t narwhal_binding_switch_prepare_inspect_v1(uint64_t token,
                                                  uint8_t *output,
                                                  size_t capacity);
int32_t narwhal_binding_switch_prepare_commit_v1(
    uint64_t token, narwhal_binding_switch_commit_receipt_v1_t *receipt);
int32_t narwhal_binding_switch_prepare_abort_v1(uint64_t token);
int32_t narwhal_binding_switch_prepare_release_v1(uint64_t token);

int32_t narwhal_binding_switch_prepare_inspect_lease_acquire_v1(
    uint64_t token, uint64_t *lease_token);
int64_t narwhal_binding_switch_prepare_inspect_lease_read_v1(
    uint64_t lease_token, uint8_t *output, size_t capacity);
int32_t narwhal_binding_switch_prepare_inspect_lease_release_v1(
    uint64_t lease_token);

int32_t narwhal_binding_switch_prepare_close_v1(void);
int32_t narwhal_binding_switch_prepare_reopen_v1(void);
int32_t narwhal_binding_switch_prepare_stats_v1(
    narwhal_binding_switch_prepare_stats_v1_t *stats);

#ifdef __cplusplus
}
#endif
#endif
