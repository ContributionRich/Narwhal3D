#ifndef NARWHAL_IMPORT_LAYER_PLAN_H
#define NARWHAL_IMPORT_LAYER_PLAN_H
#include <stddef.h>
#include <stdint.h>
/* Operation-local import layer resolution and insertion plan ABI v1 (#683, OURS policy).
 *
 * Pure offline/table planner over caller-supplied owned existing layer records
 * and imported layer requests. No long-lived cache, no fallback map, no host
 * callbacks under Rust locks, and no mutation of live document tables.
 *
 * Resolution rules (preserving existing importer semantics):
 *  - Case-sensitive UTF-8 name matching (no invented case-folding).
 *  - Existing duplicate layer names retain the first occurrence's table index
 *    and UUID.
 *  - First unseen layer request allocates one create record with the first-seen
 *    RGBA color, an explicit sequential SDK insertion index starting at
 *    `next_index`, and a nonzero uint64_t `create_token`. Subsequent requests
 *    for the same layer name in the same plan reuse that create token and
 *    target index without emitting another create record.
 *
 * Ownership, memory obligations, admission, and close-and-drain lifecycle:
 *  - prepare_v1 deterministically rejects malformed descriptors (null,
 *    misaligned, overlapping, address-space wrapping, or bad abi_version /
 *    record_size) with INVALID before accessing caller buffers or writing
 *    `*token`. For descriptors that pass descriptor checks, the caller must
 *    ensure `request` points to one live, initialized struct, every nonempty
 *    `existing_layers` / `requests` span references live, initialized bytes
 *    that remain unchanged for the duration of the call, and `*token` has
 *    exclusive writable access while the ABI writes to it. No caller pointer
 *    is retained after return. On any failure `*token` is untouched and no
 *    plan is retained.
 *  - Admission bounds (OURS): at most 4096 live plans, 512 MiB total retained
 *    plan bytes across all live/closing plans, 100000 existing records,
 *    1000000 request records, 4096 UTF-8 bytes per layer name, 64 MiB per input
 *    buffer, and 128 MiB per serialized plan.
 *  - read_v1 returns the required byte length (>= 0) and copies ONLY when
 *    required <= capacity; insufficient capacity (including NULL/0 length
 *    query) leaves `output` byte-for-byte untouched. Unknown, released, or
 *    closing tokens return -1 (-ABSENT). Descriptor checks that the ABI can
 *    perform (null `output` with nonzero capacity, capacity > PTRDIFF_MAX, or
 *    address-space wrap) return -3 (-INVALID); for nonzero capacity passing
 *    descriptor checks, the caller must provide exclusive writable storage of
 *    at least `capacity` bytes (the ABI cannot probe allocation bounds).
 *  - release_v1 is safe to call with any uint64_t value. It initiates
 *    close-and-drain on `token`: marks the plan closing (rejecting new read
 *    acquisitions with -1) and frees it and its byte charge when active read
 *    leases reach zero, returning 0 (OK). If an active read lease is in
 *    flight, release_v1 returns 15 (BUSY) and retains both the plan and its
 *    byte charge until drained; the caller must retain `token` and retry
 *    release_v1 (never treat BUSY as freed). Unknown or already-freed tokens
 *    (including 0) return 1 (ABSENT).
 *
 * Status codes:
 *   0  OK       success
 *   1  ABSENT   unknown, released, or closing token
 *   3  INVALID  null/misaligned/overlapping/wrapping descriptors, bad
 *               abi_version or record_size, nonzero reserved flags,
 *               count/length mismatch, trailing/truncated records, duplicate
 *               existing layer_index, existing layer_index >= next_index,
 *               invalid UUID flag/nil, invalid UTF-8 or embedded NUL, empty
 *               request layer name
 *   5  LIMIT    count/byte overflow, next_index u32 overflow, admission limit
 *   7  PANIC    caught Rust panic across ABI
 *   8  POISONED internal mutex poisoned
 *  15  BUSY     active read lease draining on release_v1; retain and retry
 *
 * Binary record layouts (all integers little-endian; every record begins with
 * {uint32_t abi_version = 1, uint32_t record_size}):
 *
 *  Input Existing Layer Record (40 + name_len bytes):
 *    0:  uint32_t abi_version  (= 1)
 *    4:  uint32_t record_size  (= 40 + name_len)
 *    8:  uint32_t layer_index  (must be < next_index and unique)
 *   12:  uint32_t flags        (bit 0: HAS_UUID; if 1, uuid must be non-nil;
 *                               if 0, uuid must be all zeros; other bits 0)
 *   16:  uint8_t  uuid[16]     (16-byte layer UUID or all zeros)
 *   32:  uint64_t name_len     (UTF-8 byte length, 0..=4096)
 *   40:  uint8_t  name[name_len]
 *
 *  Input Request Record (24 + name_len bytes):
 *    0:  uint32_t abi_version  (= 1)
 *    4:  uint32_t record_size  (= 24 + name_len)
 *    8:  uint8_t  color_rgba[4]
 *   12:  uint32_t flags        (reserved, must be 0)
 *   16:  uint64_t name_len     (UTF-8 byte length, 1..=4096)
 *   24:  uint8_t  name[name_len]
 *
 *  Output Plan Header Record (40 bytes):
 *    0:  uint32_t abi_version        (= 1)
 *    4:  uint32_t record_size        (= 40)
 *    8:  uint64_t token              (nonzero plan handle)
 *   16:  uint32_t initial_next_index
 *   20:  uint32_t final_next_index   (initial_next_index + create_count)
 *   24:  uint64_t create_count
 *   32:  uint64_t resolve_count      (= request_count)
 *
 *  Output Create Record (40 + name_len bytes, create_count records):
 *    0:  uint32_t abi_version  (= 1)
 *    4:  uint32_t record_size  (= 40 + name_len)
 *    8:  uint32_t record_kind  (= 1, CREATE)
 *   12:  uint32_t target_index (assigned SDK insertion index)
 *   16:  uint64_t create_token (1..=create_count)
 *   24:  uint8_t  color_rgba[4]
 *   28:  uint32_t flags        (= 0)
 *   32:  uint64_t name_len
 *   40:  uint8_t  name[name_len]
 *
 *  Output Resolve Record (48 bytes, resolve_count records in request order):
 *    0:  uint32_t abi_version     (= 1)
 *    4:  uint32_t record_size     (= 48)
 *    8:  uint32_t record_kind     (= 2 RESOLVE_EXISTING, or 3 RESOLVE_CREATE)
 *   12:  uint32_t resolved_index  (existing index or assigned target_index)
 *   16:  uint64_t create_token    (0 if existing; matching create_token if create)
 *   24:  uint64_t request_ordinal (0..request_count)
 *   32:  uint8_t  uuid[16]        (existing layer UUID or all zeros for create)
 */
#ifdef __cplusplus
extern "C" {
#endif

/* Supported targets are 64-bit (Linux x86_64 and Windows x86_64), where
 * sizeof(narwhal_import_layer_plan_prepare_v1_t) == 64. */
typedef struct narwhal_import_layer_plan_prepare_v1 {
  uint32_t abi_version;        /* must be 1 */
  uint32_t record_size;        /* must be sizeof(this struct) == 64 */
  uint32_t next_index;         /* explicit next SDK insertion index */
  uint32_t flags;              /* reserved, must be 0 */
  const uint8_t *existing_layers;
  uint64_t existing_count;
  uint64_t existing_byte_len;
  const uint8_t *requests;
  uint64_t request_count;
  uint64_t request_byte_len;
} narwhal_import_layer_plan_prepare_v1_t;

uint32_t narwhal_import_layer_plan_abi(void); /* 1 */
int32_t narwhal_import_layer_plan_prepare_v1(
    const narwhal_import_layer_plan_prepare_v1_t *request, uint64_t *token);
int64_t narwhal_import_layer_plan_read_v1(uint64_t token, uint8_t *output,
                                          size_t capacity);
int32_t narwhal_import_layer_plan_release_v1(uint64_t token);

#ifdef __cplusplus
}
#endif
#endif
