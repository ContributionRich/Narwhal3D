/* SPDX-License-Identifier: GPL-3.0-or-later */
#ifndef NARWHAL_LOAD_ADMISSION_H
#define NARWHAL_LOAD_ADMISSION_H
#include <stddef.h>
#include <stdint.h>
/* File-only native-load manifest admission and source-identity ABI v1
 * (#664, OURS policy).
 *
 * Reuses `narwhal-document-core` (`unpack`) rather than a second codec,
 * owns private extraction-directory cleanup, enforces canonical manifest and
 * exact member-set admission, and tracks source file identity across prepare
 * and check_source. Existing OCCT validation and document hydration remain
 * separate host/worker services.
 *
 * Ownership and lifetime:
 *  - prepare_v1 succeeds with a nonzero generation-tagged token. The private
 *    extraction directory stays alive until release_v1 drains it. At most
 *    256 concurrent prepared loads (5) and 64 MiB serialized records (5).
 *  - check_source_v1 verifies the source file's device/inode/size/mtime/ctime
 *    stamp matches what was observed at prepare_v1 (14 SOURCE_CHANGED if
 *    replaced, modified, or missing).
 *  - members_v1 returns the required byte length and copies ONLY when
 *    required <= capacity; insufficient capacity (including NULL with
 *    capacity == 0) leaves output bytes untouched. Unknown/closed token -> -1.
 *  - release_v1 marks the token closing (rejecting new check_source_v1 and
 *    members_v1 calls), returns 15 (BUSY) without freeing if an in-flight
 *    reader lease is active (retain/retry), and once active readers drain,
 *    removes the private extraction directory and returns 0. Calling release_v1
 *    a second time returns 1 (ABSENT) and leaves no private files.
 *    Token 0 is never valid.
 *
 * Statuses (prepare/check_source/release):
 *   0  OK               success
 *   1  ABSENT           unknown, closing, or already-released token
 *   3  INVALID          null/misaligned pointer, overlap, bad ABI/record_size,
 *                       bad UTF-8 or NUL in path, bad flags/bintools_format,
 *                       malformed manifest, invalid/nil/duplicate UUID,
 *                       noncanonical member mapping, or member-set mismatch
 *   5  LIMIT            manifest > 16 MiB, masters > 10,000, master > 256 MiB,
 *                       total exact masters > 2 GiB, active+in-flight >= 256,
 *                       serialized records > 64 MiB, or path/count overflow
 *   6  CORRUPT          document_core container unpack/validation failed
 *                       (including unpack I/O errors)
 *   7  PANIC            caught Rust panic at C ABI boundary
 *   8  POISONED         internal registry mutex poisoned
 *  14  SOURCE_CHANGED   source file changed, replaced, or missing
 *  15  BUSY             in-flight reader lease or cleanup active during release_v1
 *  16  TOOL_UNAVAILABLE narwhal-document-core unavailable/incompatible or I/O
 * A failed prepare_v1 leaves *token untouched, creates no admission entry,
 * and cleans up any temporary extraction directory.
 *
 * Serialized records returned by members_v1 are little-endian, each beginning
 * with {uint32_t abi_version=1, uint32_t record_size}. Layout (byte offsets):
 *   Header (56 + payload_dir_len + source_path_len + occt_version_len):
 *     0  uint32_t abi_version (= 1)
 *     4  uint32_t record_size
 *     8  uint64_t token
 *    16  uint32_t manifest_schema (1 or 2)
 *    20  uint32_t bintools_format (1..=4)
 *    24  uint64_t master_count (0..=10000 manifest limit; 9998 container-entry limit)
 *    32  uint64_t payload_dir_len
 *    40  uint64_t source_path_len
 *    48  uint64_t occt_version_len
 *    56.. payload_dir UTF-8 bytes, source_path UTF-8 bytes,
 *         occt_version UTF-8 bytes.
 *   Master member (72 + member_path_len), in manifest order:
 *     0  uint32_t abi_version (= 1)
 *     4  uint32_t record_size
 *     8  uint32_t kind (= 1)
 *    12  uint32_t flags (= 0)
 *    16  uint8_t  object_id[16] (non-nil UUID bytes)
 *    32  uint8_t  sha256[32] (decoded SHA-256 digest)
 *    64  uint64_t member_path_len
 *    72.. member_path UTF-8 bytes ("masters/<lowercase-uuid>.brep").
 */
#ifdef __cplusplus
extern "C" {
#endif

typedef struct narwhal_load_admission_prepare_v1 {
  uint32_t abi_version;           /* must be 1 */
  uint32_t record_size;           /* must be sizeof(this struct) = 48 */
  uint32_t current_bintools_format; /* caller kernel BinTools format (>= 1) */
  uint32_t flags;                 /* reserved, must be 0 */
  const uint8_t *source_path;     /* UTF-8 path bytes, source_path_len > 0 */
  uint64_t source_path_len;       /* 1..=8192 */
  const uint8_t *document_core_path; /* optional UTF-8 path to document-core */
  uint64_t document_core_path_len; /* 0 to resolve from env/install paths */
} narwhal_load_admission_prepare_v1_t;

uint32_t narwhal_load_admission_abi(void); /* 1 */
int32_t narwhal_load_admission_prepare_v1(
    const narwhal_load_admission_prepare_v1_t *request, uint64_t *token);
int32_t narwhal_load_admission_check_source_v1(uint64_t token);
int64_t narwhal_load_admission_members_v1(uint64_t token, uint8_t *output,
                                          size_t capacity);
int32_t narwhal_load_admission_release_v1(uint64_t token);

#ifdef __cplusplus
}
#endif
#endif
