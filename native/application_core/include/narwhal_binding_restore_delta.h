#ifndef NARWHAL_BINDING_RESTORE_DELTA_H
#define NARWHAL_BINDING_RESTORE_DELTA_H
#include <stddef.h>
#include <stdint.h>
/* Capture-owned binding restore delta ABI v1 (#631, OURS policy).
 *
 * prepare_v1 is the OFFLINE producer: it pins the bindings of a history-owned
 * master capture and returns immutable records for a caller-supplied frozen
 * active domain; it never mutates a live binding.
 *
 * LIVE route (A1 slice 3b, Undo/Redo): prepare_live_v1 freezes the active
 * domain natively from the live bound objects (sorted UUIDs) and remembers
 * them as the apply basis; apply_v1 applies the delta to the live bindings
 * exactly once (removals unbound, captured bindings bound to their pinned exact
 * entries). Status 14 STALE: the live bindings changed since prepare, the
 * delta is offline, or it was already applied; a refusal changes nothing.
 *
 * Ownership and lifetime:
 *  - prepare_v1 succeeds with a nonzero token. The delta's pinned entries stay
 *    alive until release_v1, even if the source keys or the history payload
 *    are dropped first. At most 4096 deltas (5) and 512 MiB serialized (5).
 *  - read_v1 returns the required length and copies ONLY when it fits;
 *    insufficient capacity (including a null/0 length query) leaves the
 *    output bytes untouched. Unknown/released token -> -1.
 *  - release_v1 drains the pins exactly once and kills the token; a second
 *    release or a later read reports absent (1 / -1). Token 0 is never valid.
 *
 * Statuses (prepare/release): 0 ok, 1 absent (release of a dead token),
 * 3 invalid (ABI version/record size, count*16 != byte length, nil or
 * duplicate UUID, null request/token), 5 limit (count overflow or bound),
 * 6 corrupt (captured binding without its exact entry), 7 panic,
 * 8 poisoned, 10 unknown history, 11 unknown payload, 12 payload has no
 * masters. History/payload validation matches restore_masters exactly.
 * A failed prepare writes no token and creates no delta.
 *
 * Serialized records are little-endian, each beginning with
 * {uint32 abi_version=1, uint32 record_size}. Layout (byte offsets):
 *   Header (48): 0 abi, 4 size=48, 8 token u64, 16 history u64,
 *     24 payload u64, 32 remove_count u64, 40 bind_count u64.
 *   Remove (32), in active-domain order: 0 abi, 4 size=32, 8 kind=1,
 *     12 reserved=0, 16 uuid[16].
 *     Removals are active_domain minus the captured domain.
 *   Bind (104 + key_len + data_len + recipe_len + wrapper_len), one per
 *     captured binding, sorted by UUID: 0 abi, 4 size, 8 kind=2,
 *     12 flags (bit0: recipe present), 16 uuid[16], 32 generation u64,
 *     40 key_len u64, 48 data_len u64, 56 recipe_len u64,
 *     64 wrapper_len u64, 72 sha256[32]; then key bytes, opaque entry data
 *     bytes (NOT SDK geometry by themselves), recipe bytes, wrapper bytes.
 */
#ifdef __cplusplus
extern "C" {
#endif
typedef struct narwhal_binding_restore_delta_prepare_v1 {
  uint32_t abi_version; /* must be 1 */
  uint32_t record_size; /* must be sizeof(this struct) */
  uint64_t history;
  uint64_t payload;
  const uint8_t *active_domain; /* active_count * 16 readable bytes */
  uint64_t active_count;
  uint64_t active_byte_len; /* must equal active_count * 16 (checked) */
} narwhal_binding_restore_delta_prepare_v1_t;

uint32_t narwhal_binding_restore_delta_abi(void); /* 1 */
int32_t narwhal_binding_restore_delta_prepare_v1(
    const narwhal_binding_restore_delta_prepare_v1_t *request, uint64_t *token);
int32_t narwhal_binding_restore_delta_prepare_live_v1(uint64_t history,
                                                     uint64_t payload,
                                                     uint64_t *token);
int32_t narwhal_binding_restore_delta_apply_v1(uint64_t token,
                                               uint64_t *changed);
int64_t narwhal_binding_restore_delta_read_v1(uint64_t token, uint8_t *output,
                                              size_t capacity);
int32_t narwhal_binding_restore_delta_release_v1(uint64_t token);
#ifdef __cplusplus
}
#endif
#endif
