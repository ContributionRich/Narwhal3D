/* SPDX-License-Identifier: GPL-3.0-or-later */
#ifndef NARWHAL_MASTER_READ_LEASES_H
#define NARWHAL_MASTER_READ_LEASES_H
#include <stddef.h>
#include <stdint.h>
/* Bounded generation-checked exact-byte read leases ABI v1 (A1, OURS policy).
 *
 * Ownership and lifetime:
 *  - acquire_v1 validates the bounded master key, exact nonzero generation,
 *    remaining pinned-byte budget (before hashing), and stored SHA-256 digest
 *    under the master_store mutex, pins the existing immutable Arc<Entry>, and
 *    writes a nonzero generation-tagged uint64_t token. A lease is neither a
 *    live object binding nor a history capture, and never decodes geometry.
 *  - Captured payload bytes, wrapper type, and frozen recipe survive dropping
 *    or rebinding the source key, and survive set_recipe installing a
 *    replacement Entry on the live key.
 *  - info_v1 and read_range_v1 clone the pinned Arc<Entry> briefly under the
 *    lease-table mutex and perform metadata reads / range slices outside both
 *    the master_store mutex and the lease-table mutex.
 *  - read_range_v1 returns the required byte length (>= 0) and copies ONLY
 *    when required <= capacity; insufficient capacity (including a NULL/0
 *    length query) leaves output bytes untouched. Errors return a negated status.
 *  - release_v1 releases the token once and retires its generation tag; double
 *    release or later info/read_range reports absent (1 / -1). Token 0 is never
 *    valid.
 *  - close_v1 advances the lifecycle epoch and rejects new acquisitions
 *    (16 CLOSED), including in-flight acquisitions spanning close/reopen.
 *    While leases remain open, close_v1 and reopen_v1 return 15 BUSY without
 *    freeing open leases; once the final open lease is released (or when idle),
 *    slot storage drains cleanly and close_v1 returns 0 OK. reopen_v1 succeeds
 *    (0 OK) only when 0 leases remain open.
 *
 * Admission limits (OURS):
 *  - Default process-wide bounds: 4096 simultaneously open leases and 512 MiB
 *    aggregate pinned bytes (`data_len + recipe_len` of open lease tokens);
 *    exceeding either returns 5 LIMIT without publishing a token or changing
 *    counters. Synchronous info_v1/read_range_v1 calls retain only a transient
 *    Arc<Entry> clone for the duration of the non-blocking copy.
 *
 * Caller buffer and descriptor contract:
 *  - Record layouts begin with {uint32_t abi_version = 1, uint32_t record_size}.
 *  - When non-NULL and aligned, request/info/stats pointers passed to
 *    acquire_v1, info_v1, read_range_v1, and stats_v1 MUST address at least an
 *    initialized, readable 8-byte {abi_version, record_size} header.
 *  - When the 8-byte header matches ABI_VERSION (1) and the expected
 *    record_size, the pointer MUST address the full aligned struct (readable
 *    for acquire_v1/read_range_v1; writable for info_v1/stats_v1).
 *  - acquire_v1 requires `key` to address `key_len` readable bytes (when
 *    key_len > 0) and `token` to address one aligned writable uint64_t not
 *    overlapping `request` or `key`.
 *  - read_range_v1 accepts `output == NULL && capacity == 0` as a length query;
 *    otherwise `output` must address `capacity` writable bytes not overlapping
 *    `request`.
 *  - Null/misaligned/overlapping/wrapping descriptors are rejected cleanly
 *    with INVALID (3 / -3) without writing outputs.
 *
 * Statuses: 0 ok, 1 absent, 2 generation mismatch, 3 invalid, 5 limit,
 * 6 corrupt, 7 panic, 8 poisoned, 15 busy, 16 closed.
 */
#ifdef __cplusplus
extern "C" {
#endif

#define NARWHAL_MASTER_READ_LEASES_ABI_VERSION 1u
#define NARWHAL_MASTER_READ_LEASES_PART_DATA 0u
#define NARWHAL_MASTER_READ_LEASES_PART_WRAPPER 1u
#define NARWHAL_MASTER_READ_LEASES_PART_RECIPE 2u
#define NARWHAL_MASTER_READ_LEASES_STATUS_BUSY 15
#define NARWHAL_MASTER_READ_LEASES_STATUS_CLOSED 16

typedef struct narwhal_master_read_lease_acquire_request_v1 {
  uint32_t abi_version; /* must be 1 */
  uint32_t record_size; /* must be sizeof(this struct) == 32 */
  uint64_t expected_generation; /* must be nonzero */
  const uint8_t *key;           /* key_len readable bytes */
  uint64_t key_len;
} narwhal_master_read_lease_acquire_request_v1_t;

typedef struct narwhal_master_read_lease_info_v1 {
  uint32_t abi_version; /* caller sets 1 */
  uint32_t record_size; /* caller sets sizeof(this struct) == 80 */
  uint64_t generation;
  uint64_t data_len;
  uint64_t wrapper_len;
  uint64_t recipe_len;
  uint8_t sha256[32];
  uint32_t has_recipe; /* 0 or 1 */
  uint32_t reserved;   /* written as 0 */
} narwhal_master_read_lease_info_v1_t;

typedef struct narwhal_master_read_lease_range_request_v1 {
  uint32_t abi_version; /* must be 1 */
  uint32_t record_size; /* must be sizeof(this struct) == 40 */
  uint64_t token;
  uint32_t part;     /* 0 data, 1 wrapper, 2 recipe */
  uint32_t reserved; /* must be 0 */
  uint64_t offset;
  uint64_t byte_len;
} narwhal_master_read_lease_range_request_v1_t;

typedef struct narwhal_master_read_lease_stats_v1 {
  uint32_t abi_version; /* caller sets 1 */
  uint32_t record_size; /* caller sets sizeof(this struct) == 48 */
  uint64_t open_leases;
  uint64_t pinned_bytes;
  uint64_t max_open_leases;
  uint64_t max_pinned_bytes;
  uint32_t closing;  /* 0 or 1 */
  uint32_t reserved; /* written as 0 */
} narwhal_master_read_lease_stats_v1_t;

uint32_t narwhal_master_read_leases_abi(void); /* 1 */

int32_t narwhal_master_read_leases_acquire_v1(
    const narwhal_master_read_lease_acquire_request_v1_t *request,
    uint64_t *token);

int32_t narwhal_master_read_leases_info_v1(
    uint64_t token, narwhal_master_read_lease_info_v1_t *info);

int64_t narwhal_master_read_leases_read_range_v1(
    const narwhal_master_read_lease_range_request_v1_t *request,
    uint8_t *output, size_t capacity);

int32_t narwhal_master_read_leases_release_v1(uint64_t token);

int32_t narwhal_master_read_leases_close_v1(void);

int32_t narwhal_master_read_leases_reopen_v1(void);

int32_t narwhal_master_read_leases_stats_v1(
    narwhal_master_read_lease_stats_v1_t *stats);

#ifdef __cplusplus
}
#endif
#endif
