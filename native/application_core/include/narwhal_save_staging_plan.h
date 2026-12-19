/* SPDX-License-Identifier: GPL-3.0-or-later */
#ifndef NARWHAL_SAVE_STAGING_PLAN_H
#define NARWHAL_SAVE_STAGING_PLAN_H

#include <stddef.h>
#include <stdint.h>

/* A1 save IO: native exact-master staging manifest and pack coordinator ABI v1
 * (#688, OURS policy).
 *
 * `narwhal_save_staging_plan_stage_v1` validates all ABI fields, spans, count
 * limits, UTF-8, NULs, UUID uniqueness, exact-shape wrapper names, finite
 * geometry summaries, and proxy-exclusion rules before writing any state or
 * publishing a token. Master payloads may be supplied directly as owned bytes
 * or read from `master_store` (`USE_STORE` flag) and are copied/pinned so later
 * edits to caller buffers or `master_store` never change the frozen stage.
 *
 * When `NARWHAL_SAVE_STAGE_FLAG_EXECUTE` is set, the coordinator materializes
 * `document.3dm`, canonical `masters/<lowercase-uuid>.brep` members, and
 * immutable `manifest.json` in a private staging directory, then enforces
 * validation-before-pack ordering:
 *   1. Exact validation (staged file digest/size integrity + optional host
 *      `validator_cb`) runs with NO Rust locks held.
 *   2. Only if validation succeeds and no abort/close was requested does pack
 *      publish atomically to `target_path` (either via `document_core_path`
 *      or the matching built-in `.narwhal` v1 atomic container writer).
 *   3. If validation fails or abort is requested, pack is skipped, `target_path`
 *      is left untouched (KEEP), and the staging directory is cleaned up.
 *
 * Ownership, status, close-and-drain, and BUSY semantics:
 *   - Tokens are nonzero `uint64_t` values (generation-tagged) with one release
 *     route: `narwhal_save_staging_plan_release_v1(token)`.
 *   - `read_v1` serves immutable serialized staging records under caller
 *     capacity/query-required-length semantics; insufficient capacity
 *     (including NULL/0 query) leaves output bytes untouched. Unknown or
 *     released tokens return a negated status (`-1` ABSENT).
 *   - `abort_v1` cancels pending/in-flight validation or pack before target
 *     publication (refuses `3` INVALID if already `PUBLISHED`).
 *   - `release_v1` marks the plan closing and cancels pending work (`closing=1`,
 *     `abort_requested=1`). If an active worker/validation/pack lease is still
 *     in flight (`active_leases > 0`), or if staging-directory cleanup is still
 *     in progress or failed and needs retry (`active_leases == 0`), it retains
 *     the plan and returns `15` (`BUSY`) -- callers must retain and retry
 *     `release_v1`, never treat `BUSY` as freed. Once cleanup finishes with
 *     `active_leases == 0`, `release_v1` removes the token and returns `0` (`OK`).
 *   - Callback lifetime (`validator_cb` / `validator_user_data`):
 *     * Synchronous (`NARWHAL_SAVE_STAGE_FLAG_ASYNC` unset): `validator_cb`
 *       is invoked on the calling thread during `stage_v1`; `validator_cb` and
 *       `validator_user_data` need only remain valid until `stage_v1` returns.
 *     * Asynchronous (`NARWHAL_SAVE_STAGE_FLAG_ASYNC` set): `validator_cb` may
 *       run on a background worker thread after `stage_v1` returns. Both
 *       `validator_cb` and `validator_user_data` must remain valid until worker
 *       drain completes (`release_v1` returns `0` OK). `BUSY` (`15`) does NOT
 *       end that lifetime. `staging_dir_utf8` passed to `validator_cb` is
 *       borrowed for the duration of that callback only. When using delegated
 *       `document_core_path` packing, `validator_cb` must remove any extra
 *       scratch/validated artifacts from `staging_dir_utf8` before returning OK.
 *   - `NARWHAL_SAVE_MASTER_FLAG_RECIPE_REF` must only be set when the object's
 *     `document.3dm` recipe is a `native_master_ref` matching that master's
 *     own SHA-256; if a `native_master_ref` `recipe_json` is supplied with a
 *     mismatched `sha256` (even without the flag), `stage_v1` refuses `INVALID`.
 *   - `bintools_format` (`1..=4`) declares the OCCT BinTools stream encoding
 *     used for every master in `manifest.json`; callers staging from either
 *     direct bytes or `NARWHAL_SAVE_MASTER_FLAG_USE_STORE` must supply bytes
 *     serialized at that format (or enforce format compatibility in
 *     `validator_cb`).
 *
 * Status codes:
 *   0  OK
 *   1  ABSENT (unknown or already-released token, or absent store key)
 *   2  GENERATION_MISMATCH (store key generation mismatch)
 *   3  INVALID (ABI version/record size, null/misaligned/aliasing pointer,
 *      invalid UTF-8/NUL, nil/duplicate UUID, proxy-as-master, invalid wrapper,
 *      non-finite bounds/volume, malformed JSON, invalid flags/reserved)
 *   5  LIMIT (count overflow, >10,000 staged masters or >9,998 when EXECUTE is
 *      set due to document.3dm + manifest.json container entries, >256 MiB
 *      master, >2 GiB exact total, >16 MiB manifest, >512 MiB document.3dm,
 *      >512 MiB serialized read_v1 payload, or >256 active plans)
 *   6  CORRUPT (master_store SHA-256 verification failed)
 *   7  PANIC (caught Rust panic at ABI boundary)
 *   8  POISONED (internal lock poisoned)
 *   15 BUSY (active lease still draining, or staging cleanup is in progress
 *      or failed and needs retry; plan retained, retry release_v1)
 *   16 VALIDATION_FAILED (exact validation failed; target kept, stage cleaned)
 *   17 ABORTED (aborted before publication; target kept, stage cleaned)
 *   18 PACK_FAILED (container packing failed; target kept, stage cleaned)
 *   19 DURABILITY_UNCERTAIN (target was published by rename, but post-rename
 *      parent-directory synchronization failed; target was replaced, unlike
 *      PACK_FAILED)
 *
 * Serialized `read_v1` layout (little-endian; every record starts with
 * `{uint32_t abi_version = 1, uint32_t record_size}`):
 *   Header record (120 bytes):
 *     0..4    uint32_t abi_version = 1
 *     4..8    uint32_t record_size = 120
 *     8..16   uint64_t token
 *     16..20  uint32_t schema (1 or 2)
 *     20..24  uint32_t bintools_format (1..4)
 *     24..32  uint64_t master_count
 *     32..40  uint64_t exact_total_bytes
 *     40..48  uint64_t document_3dm_len
 *     48..56  uint64_t manifest_json_len
 *     56..88  uint8_t  document_3dm_sha256[32]
 *     88..120 uint8_t  manifest_sha256[32]
 *   Manifest record (16 + manifest_json_len bytes):
 *     0..4    uint32_t abi_version = 1
 *     4..8    uint32_t record_size = 16 + manifest_json_len
 *     8..12   uint32_t kind = 1 (MANIFEST)
 *     12..16  uint32_t reserved = 0
 *     16..    uint8_t  manifest_json[manifest_json_len]
 *   Master record (160 + member_path_len + wrapper_len + recipe_len bytes),
 *     repeated `master_count` times:
 *     0..4    uint32_t abi_version = 1
 *     4..8    uint32_t record_size = 160 + member_path_len + wrapper_len + recipe_len
 *     8..12   uint32_t kind = 2 (MASTER)
 *     12..16  uint32_t flags (bit0: has_volume, bit2: recipe_ref, bit4: has_recipe)
 *     16..32  uint8_t  object_uuid[16]
 *     32..36  int32_t  shape_enum
 *     36..37  uint8_t  airtight (0 or 1)
 *     37..40  uint8_t  reserved[3] (0)
 *     40..48  uint64_t master_byte_len
 *     48..56  uint64_t member_path_len
 *     56..64  uint64_t wrapper_len
 *     64..72  uint64_t recipe_len
 *     72..80  uint64_t volume_bits (IEEE-754 f64 bits when has_volume, else 0)
 *     80..112 uint8_t  sha256[32]
 *     112..160 double  bounds[6] (little-endian IEEE-754 f64)
 *     160..   member_path bytes, then wrapper bytes, then recipe bytes.
 */

#ifdef __cplusplus
extern "C" {
#endif

#define NARWHAL_SAVE_STAGING_PLAN_ABI_VERSION 1u

#define NARWHAL_SAVE_MASTER_FLAG_HAS_VOLUME (1u << 0)
#define NARWHAL_SAVE_MASTER_FLAG_PROXY_ONLY (1u << 1)
#define NARWHAL_SAVE_MASTER_FLAG_RECIPE_REF (1u << 2)
#define NARWHAL_SAVE_MASTER_FLAG_USE_STORE (1u << 3)

#define NARWHAL_SAVE_STAGE_FLAG_EXECUTE (1u << 0)
#define NARWHAL_SAVE_STAGE_FLAG_ASYNC (1u << 1)

#define NARWHAL_SAVE_PLAN_STATE_STAGED 1u
#define NARWHAL_SAVE_PLAN_STATE_VALIDATING 2u
#define NARWHAL_SAVE_PLAN_STATE_PACKING 3u
#define NARWHAL_SAVE_PLAN_STATE_PUBLISHED 4u
#define NARWHAL_SAVE_PLAN_STATE_FAILED 5u
#define NARWHAL_SAVE_PLAN_STATE_ABORTED 6u
#define NARWHAL_SAVE_PLAN_STATE_PUBLISHING 7u

typedef int32_t (*narwhal_save_staging_plan_validator_fn)(
    const uint8_t *staging_dir_utf8, size_t staging_dir_len, void *user_data);

typedef struct narwhal_save_staging_plan_master_v1 {
  uint32_t abi_version; /* must be 1 */
  uint32_t record_size; /* must be sizeof(this struct) */
  uint8_t object_uuid[16];
  uint32_t flags;
  int32_t shape_enum;
  uint8_t airtight;
  uint8_t reserved[7]; /* must be 0 */
  double volume;
  double bounds[6];
  const uint8_t *master_bytes;
  uint64_t master_len;
  const uint8_t *wrapper_type;
  uint64_t wrapper_len;
  const uint8_t *face_types_json;
  uint64_t face_types_len;
  const uint8_t *recipe_json;
  uint64_t recipe_len;
  const uint8_t *store_key;
  uint64_t store_key_len;
  uint64_t store_generation;
} narwhal_save_staging_plan_master_v1_t;

typedef struct narwhal_save_staging_plan_stage_v1 {
  uint32_t abi_version; /* must be 1 */
  uint32_t record_size; /* must be sizeof(this struct) */
  uint32_t flags;
  uint32_t bintools_format; /* 1..=4 */
  const uint8_t *occt_version;
  uint64_t occt_version_len;
  const uint8_t *document_3dm;
  uint64_t document_3dm_len;
  const uint8_t *target_path;
  uint64_t target_path_len;
  const uint8_t *staging_parent;
  uint64_t staging_parent_len;
  const uint8_t *document_core_path;
  uint64_t document_core_path_len;
  const narwhal_save_staging_plan_master_v1_t *masters;
  uint64_t master_count;
  uint64_t master_byte_len; /* must equal master_count * sizeof(master_v1) */
  narwhal_save_staging_plan_validator_fn validator_cb;
  void *validator_user_data;
} narwhal_save_staging_plan_stage_v1_t;

typedef struct narwhal_save_staging_plan_status_v1 {
  uint32_t abi_version; /* caller sets 1 */
  uint32_t record_size; /* caller sets sizeof(this struct) */
  uint32_t state;
  int32_t outcome_status;
  uint32_t closing;
  uint32_t abort_requested;
  uint64_t active_leases;
  uint64_t master_count;
  uint64_t exact_total_bytes;
  uint64_t manifest_bytes;
  uint64_t generation;
} narwhal_save_staging_plan_status_v1_t;

uint32_t narwhal_save_staging_plan_abi(void); /* 1 */

int32_t narwhal_save_staging_plan_stage_v1(
    const narwhal_save_staging_plan_stage_v1_t *request, uint64_t *token);

int32_t narwhal_save_staging_plan_status_v1(
    uint64_t token, narwhal_save_staging_plan_status_v1_t *status_out);

int64_t narwhal_save_staging_plan_read_v1(uint64_t token, uint8_t *output,
                                          size_t capacity);

int32_t narwhal_save_staging_plan_abort_v1(uint64_t token);

int32_t narwhal_save_staging_plan_release_v1(uint64_t token);

#ifdef __cplusplus
}
#endif

#endif
