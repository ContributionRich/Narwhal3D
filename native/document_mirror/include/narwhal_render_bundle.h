/* SPDX-License-Identifier: GPL-3.0-or-later */
#ifndef NARWHAL_RENDER_BUNDLE_H
#define NARWHAL_RENDER_BUNDLE_H

#include <stddef.h>
#include <stdint.h>

/* Historical render tables: exact content-tree and RDK XML bundle ABI v1 (#672, OURS policy).
 *
 * Scope: private archive extraction and replacement only (never live renderer authority
 * and never a second live document engine).
 *
 * Ownership and lifetime (OURS):
 *  - Request and SDK-op pointers passed to ABI functions must address complete,
 *    appropriately aligned structs. Input spans (input_bytes[..input_len],
 *    target_archive[..target_archive_len]) must remain readable and immutable for the
 *    duration of the call; output[..capacity] passed to read_v1 must be writable for
 *    the supplied capacity; *token must be aligned, writable, and non-overlapping with
 *    the request struct and input span.
 *  - narwhal_render_bundle_extract_v1 and narwhal_render_bundle_replace_v1 copy/validate
 *    caller input spans synchronously without retaining caller/Python/SDK pointers past
 *    return, and check service state, backend availability, and total byte budgets before
 *    copying input spans.
 *  - SDK callbacks execute WITHOUT holding any Rust service lock; callbacks may re-enter
 *    read/release/cancel/close without deadlocking. Two operations may invoke the same
 *    registered SDK callback concurrently with the same sdk_ctx; callers and registered
 *    SDK implementations MUST be thread-safe across concurrent invocations and synchronize
 *    any shared sdk_ctx state. Callbacks MUST contain any C++ exceptions or Rust panics
 *    locally (never unwind across the C ABI boundary) and return NRB_PANIC on failure.
 *  - The emit function pointer and emit_ctx passed to sdk_extract/sdk_replace are valid
 *    ONLY synchronously for the duration of that single callback invocation and MUST NOT be
 *    called concurrently or retained after the callback returns.
 *  - narwhal_render_bundle_register_sdk_v1 checks for active operations first and returns
 *    NRB_BUSY if any SDK/bundle operation is currently in flight (even if close_v1 has
 *    already begun shutting down); once in-flight ops finish, it returns NRB_CLOSED when
 *    not open. Callers must wait until registration succeeds (or close_v1 drains to NRB_OK)
 *    before freeing any previously registered sdk_ctx or callback code.
 *  - On NRB_OK, *token receives a nonzero, generation-tagged handle owning an immutable
 *    serialized result buffer until narwhal_render_bundle_release_v1(token). On any
 *    failure, *token is left untouched and no bundle is allocated.
 *  - narwhal_render_bundle_read_v1 returns the required byte length (>= 0), copying into
 *    output ONLY when capacity >= required_len; insufficient capacity (including
 *    output == NULL, capacity == 0 as a length query) leaves output byte-for-byte
 *    untouched. Negative returns are negated status codes (-NRB_*).
 *  - narwhal_render_bundle_release_v1 releases the lease once and retires the token's
 *    generation; subsequent read/release of that token returns -NRB_STALE / NRB_STALE.
 *  - narwhal_render_bundle_cancel_v1 cancels all pending/in-flight operations in the
 *    service so active operations fail with NRB_CANCELLED instead of publishing a token
 *    (even if a callback or validation subsequently produces an error).
 *  - narwhal_render_bundle_close_v1 initiates shutdown: it rejects new extract/replace
 *    acquisitions with NRB_CLOSED and cancels all pending/in-flight operations. If any
 *    in-flight operation, active read_v1 copy, or unreleased token lease remains, it
 *    returns NRB_BUSY; callers MUST retain existing leases, release them explicitly, and
 *    retry close until NRB_OK (NRB_BUSY never authorizes freeing or dropping active
 *    leases). Once drained, internal buffers are cleared and close returns NRB_OK. Note
 *    the byte budget stays charged for a buffer until any active read/replace holding
 *    it finishes.
 *  - narwhal_render_bundle_open_v1 re-opens a fully drained/closed service (returning
 *    NRB_BUSY if still closing); token generations remain strictly monotonic across epochs.
 *  - Rust panics and C++ exceptions are caught at the ABI boundary (NRB_PANIC).
 *
 * Bounded admission (OURS):
 *  - NRB_MAX_BUNDLES               4096 live tokens
 *  - NRB_MAX_CONTENTS              65536 top-level render content records per bundle
 *  - NRB_MAX_CHILDREN_PER_CONTENT  4096 descendant nodes per top-level content
 *  - NRB_MAX_TREE_DEPTH            64 nesting levels
 *  - NRB_MAX_NAME_BYTES            65536 UTF-8 bytes per component/child name
 *  - NRB_MAX_XML_BYTES             64 MiB per XML payload
 *  - NRB_MAX_ARCHIVE_BYTES         256 MiB per archive payload
 *  - NRB_MAX_BUNDLE_BYTES          256 MiB total serialized bundle/result size
 *  - NRB_MAX_TOTAL_BUNDLE_BYTES    512 MiB live byte budget across all active bundles
 *
 * Canonical serialized record stream (little-endian, every record starts with
 * { uint32_t abi_version = 1; uint32_t record_size; }):
 *  - Bundle Header (48 bytes, kind = NRB_RECORD_BUNDLE_HEADER = 1):
 *      0..4   abi_version (1)
 *      4..8   record_size (48)
 *      8..12  record_kind (1)
 *      12..16 flags (0 for extract; bit0 NRB_HEADER_HAS_ARCHIVE = 1 for replace)
 *      16..24 token (uint64_t)
 *      24..32 content_count (uint64_t)
 *      32..40 total_child_nodes (uint64_t)
 *      40..48 rdk_xml_len (uint64_t)
 *  - Top-Level Content (56 + name_len + xml_len bytes, kind = NRB_RECORD_CONTENT = 2),
 *    followed immediately by child_count Child Node records in depth-first preorder:
 *      0..4   abi_version (1)
 *      4..8   record_size
 *      8..12  record_kind (2)
 *      12..16 content_kind (1=material, 2=environment, 3=texture)
 *      16..20 component_index (int32_t, -1 if unset)
 *      20..24 flags (bit0 = NRB_FLAG_NAME_IS_SET, bit1 = NRB_FLAG_HAS_USERDATA -> refused)
 *      24..40 id[16] (non-nil UUID; unique across top-level contents)
 *      40..44 child_count (uint32_t)
 *      44..48 name_len (uint32_t)
 *      48..56 xml_len (uint64_t)
 *      56..   UTF-8 name bytes, then UTF-8 XML bytes
 *  - Child Node (48 + name_len bytes, kind = NRB_RECORD_CHILD_NODE = 3), preorder:
 *      0..4   abi_version (1)
 *      4..8   record_size
 *      8..12  record_kind (3)
 *      12..16 flags (bit0 = NRB_FLAG_NAME_IS_SET, bit1 = NRB_FLAG_HAS_USERDATA -> refused)
 *      16..32 id[16] (non-nil UUID; unique within the content tree)
 *      32..36 parent_node_index (UINT32_MAX for direct child of root, else < child index)
 *      36..40 depth (1..=NRB_MAX_TREE_DEPTH; direct child has depth 1)
 *      40..48 name_len (uint64_t)
 *      48..   UTF-8 name bytes
 *  - Document RDK XML (24 + rdk_xml_len bytes, kind = NRB_RECORD_RDK_XML = 4):
 *      0..4   abi_version (1)
 *      4..8   record_size
 *      8..12  record_kind (4)
 *      12..16 reserved (0)
 *      16..24 rdk_xml_len (uint64_t)
 *      24..   UTF-8 RDK document XML bytes
 *  - Produced Archive (56 + archive_len bytes, kind = NRB_RECORD_ARCHIVE = 5; iff
 *    header flags & NRB_HEADER_HAS_ARCHIVE):
 *      0..4   abi_version (1)
 *      4..8   record_size
 *      8..12  record_kind (5)
 *      12..16 reserved (0)
 *      16..24 archive_len (uint64_t)
 *      24..56 sha256[32]
 *      56..   private .3dm archive bytes
 */

#ifdef __cplusplus
extern "C" {
#endif

#define NRB_ABI_VERSION 1u

#define NRB_OK 0
#define NRB_ABSENT 1
#define NRB_STALE 2
#define NRB_INVALID 3
#define NRB_BUSY 5
#define NRB_LIMIT 6
#define NRB_CORRUPT 7
#define NRB_USERDATA 8
#define NRB_CLOSED 9
#define NRB_CANCELLED 10
#define NRB_PANIC 11
#define NRB_POISONED 12
#define NRB_NO_BACKEND 13

#define NRB_MAX_BUNDLES 4096u
#define NRB_MAX_CONTENTS 65536u
#define NRB_MAX_CHILDREN_PER_CONTENT 4096u
#define NRB_MAX_TREE_DEPTH 64u
#define NRB_MAX_NAME_BYTES 65536u
#define NRB_MAX_XML_BYTES (64u * 1024u * 1024u)
#define NRB_MAX_ARCHIVE_BYTES (256u * 1024u * 1024u)
#define NRB_MAX_BUNDLE_BYTES (256u * 1024u * 1024u)
#define NRB_MAX_TOTAL_BUNDLE_BYTES (512u * 1024u * 1024u)

#define NRB_RECORD_BUNDLE_HEADER 1u
#define NRB_RECORD_CONTENT 2u
#define NRB_RECORD_CHILD_NODE 3u
#define NRB_RECORD_RDK_XML 4u
#define NRB_RECORD_ARCHIVE 5u

#define NRB_CONTENT_MATERIAL 1u
#define NRB_CONTENT_ENVIRONMENT 2u
#define NRB_CONTENT_TEXTURE 3u

#define NRB_HEADER_HAS_ARCHIVE 1u
#define NRB_FLAG_NAME_IS_SET 1u
#define NRB_FLAG_HAS_USERDATA 2u

#define NRB_EXTRACT_ARCHIVE 0u
#define NRB_EXTRACT_DIRECT_MANIFEST 1u

typedef int32_t (*narwhal_render_bundle_emit_fn)(void *emit_ctx,
                                                 const uint8_t *bytes,
                                                 size_t len);

typedef int32_t (*narwhal_render_bundle_sdk_extract_fn)(
    void *sdk_ctx,
    const uint8_t *archive_bytes,
    size_t archive_len,
    narwhal_render_bundle_emit_fn emit,
    void *emit_ctx);

typedef int32_t (*narwhal_render_bundle_sdk_replace_fn)(
    void *sdk_ctx,
    const uint8_t *bundle_bytes,
    size_t bundle_len,
    const uint8_t *target_archive,
    size_t target_archive_len,
    narwhal_render_bundle_emit_fn emit,
    void *emit_ctx);

typedef struct narwhal_render_bundle_sdk_ops_v1 {
  uint32_t abi_version; /* must be NRB_ABI_VERSION (1) */
  uint32_t record_size; /* must be sizeof(narwhal_render_bundle_sdk_ops_v1_t) */
  narwhal_render_bundle_sdk_extract_fn extract;
  narwhal_render_bundle_sdk_replace_fn replace;
  void *sdk_ctx;
} narwhal_render_bundle_sdk_ops_v1_t;

typedef struct narwhal_render_bundle_extract_request_v1 {
  uint32_t abi_version; /* must be NRB_ABI_VERSION (1) */
  uint32_t record_size; /* must be sizeof(narwhal_render_bundle_extract_request_v1_t) */
  uint32_t flags;       /* NRB_EXTRACT_ARCHIVE or NRB_EXTRACT_DIRECT_MANIFEST */
  uint32_t reserved;    /* must be 0 */
  const uint8_t *input_bytes;
  uint64_t input_len;
  narwhal_render_bundle_sdk_extract_fn sdk_extract; /* optional when registered */
  void *sdk_ctx;
} narwhal_render_bundle_extract_request_v1_t;

typedef struct narwhal_render_bundle_replace_request_v1 {
  uint32_t abi_version; /* must be NRB_ABI_VERSION (1) */
  uint32_t record_size; /* must be sizeof(narwhal_render_bundle_replace_request_v1_t) */
  uint32_t flags;       /* must be 0 */
  uint32_t reserved;    /* must be 0 */
  uint64_t bundle_token;
  const uint8_t *target_archive;
  uint64_t target_archive_len;
  narwhal_render_bundle_sdk_replace_fn sdk_replace; /* optional when registered */
  void *sdk_ctx;
} narwhal_render_bundle_replace_request_v1_t;

uint32_t narwhal_render_bundle_abi(void);

int32_t narwhal_render_bundle_register_sdk_v1(
    const narwhal_render_bundle_sdk_ops_v1_t *ops);

int32_t narwhal_render_bundle_extract_v1(
    const narwhal_render_bundle_extract_request_v1_t *request,
    uint64_t *token);

int32_t narwhal_render_bundle_replace_v1(
    const narwhal_render_bundle_replace_request_v1_t *request,
    uint64_t *token);

int64_t narwhal_render_bundle_read_v1(uint64_t token,
                                      uint8_t *output,
                                      size_t capacity);

int32_t narwhal_render_bundle_release_v1(uint64_t token);

int32_t narwhal_render_bundle_cancel_v1(void);

int32_t narwhal_render_bundle_close_v1(void);

int32_t narwhal_render_bundle_open_v1(void);

/* Implemented in C++ SDK glue (render_bundle.cpp): registers openNURBS SDK ops. */
int32_t narwhal_render_bundle_sdk_init_v1(void);

#ifdef __cplusplus
}
#endif

#endif
