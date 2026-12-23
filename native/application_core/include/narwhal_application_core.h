#ifndef NARWHAL_APPLICATION_CORE_H
#define NARWHAL_APPLICATION_CORE_H
#include <stddef.h>
#include <stdint.h>
/* ptrdiff_t is the C counterpart of Rust isize on supported platforms. */
#ifdef __cplusplus
extern "C" {
#endif
uint32_t narwhal_session_abi(void); /* 1 */
/* UTF-8 JSON, no terminating NUL. No ownership/pointers retained by the library.
 * input: length readable bytes; output: capacity writable bytes, both caller-owned.
 * Callers must prevent concurrent buffer access; input/output may overlap.
 * Normal callers MUST supply capacity >=4096 and <=512 MiB. Input <=128 MiB.
 *
 * >=0: bytes written, or required bytes (>capacity) with NO copy. Only READ
 * replies can require a larger valid (>=4096) buffer: retry that read, not a
 * mutation. Even close/snapshot/prepare/release/abort are mutations.
 * capacity <4096: no request execution; output_too_small JSON if it fits, otherwise
 * its required length and no copy. NULL input: null_input JSON if output is valid.
 * -1: NULL output or capacity >512 MiB; no dereference/mutation. No JSON can be
 * safely delivered for these invalid output descriptors.
 * Every other error: {"status":"error","code":"..."} (including caught panics).
 * Read-only {"op":"document_user_text_count","session":s} returns
 * {"status":"ok","count":u64}: rows with ASCII backslash in the key, not all rows.
 * This ABI cannot detect dangling pointers. See README.md for exact protocol.
 */
ptrdiff_t narwhal_session_json(const uint8_t *input, size_t length,
                               uint8_t *output, size_t capacity);
/* Persistent history ABI1, separate from and additive to metadata ABI1.
 * Same descriptors/preflight as above, but history input is limited to 1 MiB.
 * Exact requests, result/header fields and ownership: ../HISTORY.md.
 */
uint32_t narwhal_history_abi(void); /* 1 */
ptrdiff_t narwhal_history_json(const uint8_t *input, size_t length,
                              uint8_t *output, size_t capacity);
/* Object registry ABI1: additive, no second Undo history. Input <=32 MiB.
 * Same buffer/minimum-output/no-mutation-retry contract as session ABI1 above.
 * Geometry remains host-owned. See ../OBJECT_REGISTRY.md for scope and states.
 */
uint32_t narwhal_object_registry_abi(void); /* 1 */
ptrdiff_t narwhal_object_registry_json(const uint8_t *input, size_t length,
                                      uint8_t *output, size_t capacity);
/* Additive observation boundary: header is strict JSON prepare/check/commit;
 * observation is a bounded NWOBS01, NWOBS02 or NWWIT01 binary batch. Every operation may mutate
 * (check invalidates on mismatch), replies fit4096 bytes, NEVER retry unknown
 * outcomes. Header <=32 MiB, observation <=128 MiB. Same pointer contract above.
 */
uint32_t narwhal_object_observation_abi(void); /* 1 */
ptrdiff_t narwhal_object_registry_observe(const uint8_t *header, size_t header_length,
                                         const uint8_t *observation, size_t observation_length,
                                         uint8_t *output, size_t capacity);
/* Load jobs ABI1, save jobs ABI2: Rust scheduling only, no geometry or host pointers.
 * JSON input/output <=64 KiB, minimum output4096; compact mutations never retry.
 * Load guard validation runs before hydration and again before publication.
 * Save never cancels its active job; queued user requests replace only pending work.
 */
uint32_t narwhal_load_jobs_abi(void);
ptrdiff_t narwhal_load_jobs_json(const uint8_t *input, size_t length,
                                uint8_t *output, size_t capacity);
uint32_t narwhal_save_jobs_abi(void);
ptrdiff_t narwhal_save_jobs_json(const uint8_t *input, size_t length,
                                uint8_t *output, size_t capacity);
/* Additive runtime SHA256 ABI1: no geometry or admission policy.
 * descriptor: caller-owned live POSIX fd / Windows HANDLE (not Windows CRT fd).
 * Hashes the entire regular file, expected_size <=16 GiB, fixed64KiB buffering.
 * Caller must retain the descriptor and provide exactly32 exclusive output bytes.
 * Never closes caller descriptor, retains pointers, opens a path or searches PATH.
 *0 success;1 descriptor;2 nonregular;3 size limit;4 IO/change;5 panic;6 output.
 * Output is untouched on failure. Host pre/post file identity/ChangeTime guards
 * are still required. Existing session/history/registry ABI versions stay1.
 */
uint32_t narwhal_runtime_hash_abi(void);
int32_t narwhal_runtime_hash_file_v1(uintptr_t descriptor, uint64_t expected_size,
                                    uint8_t *output, size_t capacity);
/* The same SHA256 over length caller-owned bytes held unchanged for the call (no file).
 * 0 success; 3 size limit; 5 panic; 6 output or null data with nonzero length. */
int32_t narwhal_runtime_hash_bytes_v1(const uint8_t *data, uint64_t length,
                                     uint8_t *output, size_t capacity);
/* Exact master/recipe store ABI2 (master_store.rs). Per master key: OCCT BinTools
 * bytes (opaque here, SHA256-verified on read), wrapper type, recipe JSON object.
 * Live keys are immutable (put on a live key -> 4); generations are unique, >0.
 * Snapshots are O(1) copy-on-write captures for the single document Undo history;
 * restore reinstates named keys ('\n'-separated; NULL/0 = all) all-or-nothing.
 * Status: 0 ok, 1 absent, 2 generation mismatch, 3 invalid, 4 exists, 5 limit,
 * 6 corrupt, 7 panic, 8 poisoned, 9 bound. read_v1 returns the required length (copies
 * only when it fits) or a negated status. clear_v1 resets every live entry (a new
 * process); snapshots stay valid until their holder releases them.
 */
uint32_t narwhal_master_store_abi(void);
int32_t narwhal_master_store_put_v1(const uint8_t *key, size_t key_len,
                                    const uint8_t *data, size_t data_len,
                                    const uint8_t *wrapper, size_t wrapper_len,
                                    uint64_t *generation, uint8_t *sha256);
int32_t narwhal_master_store_set_recipe_v1(const uint8_t *key, size_t key_len,
                                           uint64_t expected_generation,
                                           const uint8_t *recipe, size_t recipe_len);
int32_t narwhal_master_store_info_v1(const uint8_t *key, size_t key_len,
                                     uint64_t *generation, uint64_t *data_len,
                                     uint8_t *sha256, uint8_t *has_recipe);
int64_t narwhal_master_store_read_v1(const uint8_t *key, size_t key_len, uint32_t part,
                                     uint64_t expected_generation,
                                     uint8_t *output, size_t capacity);
int32_t narwhal_master_store_drop_v1(const uint8_t *key, size_t key_len,
                                     uint64_t expected_generation);
int32_t narwhal_master_store_clear_v1(void);
/* Exact-master captures have no host handle: an Undo record's capture is taken and
 * owned by the history (`take_masters`) and restored only through
 * narwhal_history_restore_masters_v1; a failed command's only through its rollback
 * scope below. */
int32_t narwhal_master_store_stats_v1(uint64_t *entries, uint64_t *snapshots,
                                      uint64_t *data_bytes);
/* ABI2 object identity. A document object (16-byte UUID, never nil) is bound to the
 * live handle (key, generation) its geometry names; snapshots capture the bindings
 * with the entries. object_v1 resolves only while that exact entry is live (returns
 * the key length, copying when it fits, or a negated status; generation 0 when
 * none). copy_v1 binds target to source's handle (copies stay independent: a changed
 * object is rebound to a NEW key). drop_v1 on a key a live object is bound to -> 9.
 */
int32_t narwhal_master_store_bind_object_v1(const uint8_t *object, const uint8_t *key,
                                            size_t key_len, uint64_t generation);
int32_t narwhal_master_store_unbind_object_v1(const uint8_t *object);
/* The object-registry owner (0: none) whose native document edits drive the
 * bindings: an index/publish removal by that owner unbinds the removed objects. */
int32_t narwhal_master_store_binding_owner_v1(uint64_t owner);
int32_t narwhal_master_store_copy_object_v1(const uint8_t *source, const uint8_t *target);
int64_t narwhal_master_store_object_v1(const uint8_t *object, uint64_t *generation,
                                       uint8_t *key, size_t capacity);
int32_t narwhal_master_store_object_stats_v1(uint64_t *bound);
/* 1 in *equal when two rollback scopes hold the same (key, generation, recipe) entries and
 * the same object bindings. */
int32_t narwhal_master_store_snapshot_equal_v1(uint64_t a, uint64_t b, uint8_t *equal);
/* User settings file ABI1 (user_settings.rs): settings-path resolution,
 * tolerant JSON object read (refusing unreadable non-NotFound files when
 * for_write is true), and atomic same-directory temp+fsync+replace write.
 * JSON input <=16 MiB, minimum output 4096, max output <=512 MiB.
 * Same buffer validity/overlap/no-mutation-retry contract as session ABI1.
 */
uint32_t narwhal_user_settings_abi(void); /* 1 */
ptrdiff_t narwhal_user_settings_json(const uint8_t *input, size_t length,
                                     uint8_t *output, size_t capacity);
/* Per-document SelLast / SelPrev selection-history ABI1 (selection_state.rs).
 * Same buffer/minimum-output/overlap/no-mutation-retry contract as session ABI1.
 * Input <=32 MiB.
 */
uint32_t narwhal_selection_state_abi(void); /* 1 */
ptrdiff_t narwhal_selection_state_json(const uint8_t *input, size_t length,
                                       uint8_t *output, size_t capacity);
/* Command-rollback scopes (not Undo history captures). take_v1 opens a scope: an O(1)
 * copy-on-write capture of every entry and binding that application_core owns.
 * restore_v1 with whole=1 reinstates every captured entry and binding (keys/objects
 * empty); whole=0 reinstates the '\n'-separated keys, then returns the `count`
 * 16-byte objects to their captured bindings. release_v1 closes the scope and every
 * scope opened after it that is still open; Rust frees each capture and writes how
 * many (`freed` may be NULL). A history adopts a COPY of an open scope's capture when
 * a pre-command baseline becomes a record's `before` (`take_masters` with `rollback`);
 * the scope stays its command's. A history capture used here -> 13. At most 4096
 * open scopes (5, limit). restore_v1 with whole == 2 (keys/objects empty) returns
 * every LIVE object binding to the capture natively -- objects bound since are
 * unbound -- with no host object list (A1 slice 3b).
 */
int32_t narwhal_master_rollback_take_v1(uint64_t *token);
int32_t narwhal_master_rollback_restore_v1(uint64_t token, uint32_t whole,
                                           const uint8_t *keys, size_t keys_len,
                                           const uint8_t *objects, size_t count,
                                           uint64_t *restored, uint64_t *changed);
int32_t narwhal_master_rollback_release_v1(uint64_t token, uint64_t *freed);
int32_t narwhal_master_rollback_stats_v1(uint64_t *open);
/* Additive clipboard fragment envelope ABI1 (clipboard_envelope.rs).
 * Stateless UTF-8 JSON encode/decode for Narwhal3D document-fragment envelopes
 * (prefix, version gate, base64, streaming-bounded zlib, JSON schema + layer cycles).
 * Returns -1 with zero writes on null input/output, overlapping buffers, or oversized
 * descriptors; otherwise returns required byte length and copies only when <= capacity.
 */
uint32_t narwhal_clipboard_envelope_abi(void);
ptrdiff_t narwhal_clipboard_envelope_json(const uint8_t *input, size_t length,
                                          uint8_t *output, size_t capacity);
/* Shared recent-files (MRU) ABI1 (#519): delegates to narwhal_startup::recent_files.
 * UTF-8 JSON request/reply, same descriptor, overlap and minimum-output (4096) contract
 * as narwhal_session_json. Input <=1 MiB. Operations:
 *   {"op":"add","store":"...","path":"...","limit":10} -> {"status":"ok","path":"..."}
 *   {"op":"items","store":"...","limit":10,"include_missing":false} -> {"status":"ok","items":[...]}
 */
uint32_t narwhal_recent_files_abi(void); /* 1 */
ptrdiff_t narwhal_recent_files_json(const uint8_t *input, size_t length,
                                    uint8_t *output, size_t capacity);
/* Exact-document admission receipts, runtime-binary identity, validation shards, exact
 * bounds facts and the leased exact-Cap worker ABI1 (admission.rs). One UTF-8 JSON request (<=16 MiB) executes exactly once; reply
 * {"status":"ok","value"} or {"status":"error","code","detail"}. A result larger than
 * capacity (4096..512 MiB) is kept for this thread: call again with length 0 to copy it.
 * -1: null output or unsupported capacity. */
uint32_t narwhal_admission_abi(void); /* 1 */
ptrdiff_t narwhal_admission_json(const uint8_t *input, size_t length,
                                 uint8_t *output, size_t capacity);
#ifdef __cplusplus
}
#endif
#endif
