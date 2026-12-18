/* SPDX-License-Identifier: GPL-3.0-or-later */
#ifndef NARWHAL_FILE_OPTION_MODELS_H
#define NARWHAL_FILE_OPTION_MODELS_H
#include <stddef.h>
#include <stdint.h>
/* Typed file-IO route, extension-alias, and option-default ABI v1 (#681, OURS policy).
 *
 * Covers the existing Import, Open, Export, Save, and SaveAs interchange/project
 * routes without prompts, dialogs, or SDK geometry operations:
 *   - Extension matching is case-insensitive after trimming outer whitespace and
 *     `"`; `.step` and `.stp` normalize to canonical `.step`.
 *   - Save / SaveAs `.3dm` routes to `save_interchange_3dm` and preserves the
 *     active project path (`NARWHAL_IO_PATH_PRESERVE`).
 *   - Save / SaveAs `.obj` (and any non-`.narwhal`/non-`.3dm` extension) refuses
 *     with `NARWHAL_FILE_OPT_NOT_IMPLEMENTED`.
 *   - Open on non-`.narwhal` supported extensions routes to foreign import with
 *     `NARWHAL_IO_PATH_CLEAR_SUGGEST_NARWHAL` (Untitled + suggested `<stem>.narwhal`).
 *   - Empty extension defaults to `.narwhal` on Open/Save/SaveAs, and refuses
 *     with `NARWHAL_FILE_OPT_NOT_IMPLEMENTED` on Import/Export.
 *   - Omitted tolerance uses `document_tolerance` (default 0.01 when omitted).
 *   - OURS admission correction: explicit tolerance `<= 0` (including `0.0`),
 *     `NaN`, or `+/-inf` refuses with `NARWHAL_FILE_OPT_INVALID_TOLERANCE` and
 *     never falls back to the document default.
 *   - Omitted angle uses 15.0 deg; explicit `<= 0`, `> 180`, `NaN`, or `+/-inf`
 *     refuses with `NARWHAL_FILE_OPT_INVALID_ANGLE`.
 *   - Omitted hairline uses 0 (false); explicit values other than 0 or 1 refuse
 *     with `NARWHAL_FILE_OPT_INVALID_HAIRLINE`.
 *   - Omitted CDR version uses 15; explicit values other than 15 or 17 refuse
 *     with `NARWHAL_FILE_OPT_INVALID_CDR_VERSION`.
 *
 * Ownership, capacity, and close-and-drain lifecycle:
 *   - `resolve_v1` validates ABI metadata, alignment, readable spans, and
 *     input-vs-output non-overlap before reading request fields or writing
 *     `*token`. On success writes a nonzero generation-tagged token; on any
 *     failure `*token` is untouched and no record is stored.
 *   - Borrowed input `path_ptr` is copied before returning; no caller pointers
 *     are retained. Bounded admission: at most 4096 live tokens and 32768 path bytes.
 *   - `read_v1` returns the required byte length and copies ONLY when
 *     `required <= capacity`. Insufficient capacity (including `NULL`/`0`
 *     length query) leaves `output` byte-for-byte untouched. Unknown/released
 *     tokens return `-NARWHAL_FILE_OPT_ABSENT` (`-1`).
 *   - `release_v1` frees `token` exactly once and advances its slot generation
 *     so stale tokens never alias future acquisitions.
 *   - `close_v1` rejects new `resolve_v1` acquisitions (`NARWHAL_FILE_OPT_CLOSED`),
 *     leaves existing live tokens readable/releasable for draining, and returns
 *     `NARWHAL_FILE_OPT_BUSY` while any lease remains active. Once all tokens are
 *     released via `release_v1`, retrying `close_v1` frees slot storage and
 *     returns `NARWHAL_FILE_OPT_OK`. `reopen_v1` requires zero active leases
 *     (otherwise `BUSY`) and advances generation epoch before reopening.
 *
 * Status codes:
 *   0  OK
 *   1  ABSENT (unknown, 0, or already-released token)
 *   3  INVALID (null/misaligned/overlapping pointers, bad ABI/record_size,
 *               unknown route/flags, non-zero reserved, bad UTF-8, empty/NUL path)
 *   5  LIMIT (live token capacity 4096 exceeded or size overflow)
 *   7  PANIC (caught Rust unwind at ABI boundary)
 *   8  POISONED (internal lock poisoned)
 *   15 NOT_IMPLEMENTED (unsupported route/extension, e.g. `.dwg`, Save `.obj`)
 *   16 INVALID_TOLERANCE (explicit 0, negative, NaN, inf, or bad doc tolerance)
 *   17 INVALID_ANGLE (explicit <= 0, > 180, NaN, or inf)
 *   18 INVALID_HAIRLINE (explicit hairline not 0 or 1)
 *   19 INVALID_CDR_VERSION (explicit cdr_version not 15 or 17)
 *   20 CLOSED (store closed to new resolve_v1 acquisitions)
 *   21 BUSY (close_v1/reopen_v1 called while live leases remain; retain/retry)
 *
 * Serialized resolved record layout (little-endian, fixed 104-byte header + UTF-8):
 *   0..4     uint32_t abi_version (= 1)
 *   4..8     uint32_t record_size (= 104 + route_tag_len + format_tag_len +
 *                                  canonical_ext_len + matched_ext_len + diagnostic_len)
 *   8..16    uint64_t token (nonzero generation-tagged token)
 *   16..32   uint8_t  document_id[16] (echoed 16-byte UUID from request)
 *   32..36   uint32_t route (NARWHAL_IO_ROUTE_*)
 *   36..40   uint32_t format (NARWHAL_IO_FORMAT_*)
 *   40..44   uint32_t active_project_path_policy (NARWHAL_IO_PATH_*)
 *   44..48   uint32_t option_sources (NARWHAL_IO_SRC_*)
 *   48..56   double   resolved_tolerance
 *   56..64   double   resolved_angle_deg
 *   64..72   double   resolved_document_tolerance
 *   72..76   uint32_t resolved_cdr_version (15 or 17)
 *   76..77   uint8_t  resolved_hairline (0 or 1)
 *   77..80   uint8_t  reserved[3] (= 0)
 *   80..84   uint32_t route_tag_len
 *   84..88   uint32_t format_tag_len
 *   88..92   uint32_t canonical_ext_len
 *   92..96   uint32_t matched_ext_len
 *   96..100  uint32_t diagnostic_len
 *   100..104 uint32_t reserved2 (= 0)
 *   104..    UTF-8 payloads in order: route_tag, format_tag, canonical_ext,
 *            matched_ext, diagnostic.
 */
#ifdef __cplusplus
extern "C" {
#endif

#define NARWHAL_FILE_OPT_ABI_VERSION 1u
#define NARWHAL_FILE_OPT_REQUEST_SIZE 80u
#define NARWHAL_FILE_OPT_RECORD_HEADER_SIZE 104u

/* Status codes */
#define NARWHAL_FILE_OPT_OK 0
#define NARWHAL_FILE_OPT_ABSENT 1
#define NARWHAL_FILE_OPT_INVALID 3
#define NARWHAL_FILE_OPT_LIMIT 5
#define NARWHAL_FILE_OPT_PANIC 7
#define NARWHAL_FILE_OPT_POISONED 8
#define NARWHAL_FILE_OPT_NOT_IMPLEMENTED 15
#define NARWHAL_FILE_OPT_INVALID_TOLERANCE 16
#define NARWHAL_FILE_OPT_INVALID_ANGLE 17
#define NARWHAL_FILE_OPT_INVALID_HAIRLINE 18
#define NARWHAL_FILE_OPT_INVALID_CDR_VERSION 19
#define NARWHAL_FILE_OPT_CLOSED 20
#define NARWHAL_FILE_OPT_BUSY 21

/* Routes */
#define NARWHAL_IO_ROUTE_IMPORT 1u
#define NARWHAL_IO_ROUTE_OPEN 2u
#define NARWHAL_IO_ROUTE_EXPORT 3u
#define NARWHAL_IO_ROUTE_SAVE 4u
#define NARWHAL_IO_ROUTE_SAVE_AS 5u

/* Canonical formats */
#define NARWHAL_IO_FORMAT_NARWHAL 1u
#define NARWHAL_IO_FORMAT_3DM 2u
#define NARWHAL_IO_FORMAT_STEP 3u
#define NARWHAL_IO_FORMAT_DXF 4u
#define NARWHAL_IO_FORMAT_SVG 5u
#define NARWHAL_IO_FORMAT_CDR 6u
#define NARWHAL_IO_FORMAT_PDF 7u
#define NARWHAL_IO_FORMAT_AI 8u
#define NARWHAL_IO_FORMAT_OBJ 9u
#define NARWHAL_IO_FORMAT_STL 10u

/* Active project path policy */
#define NARWHAL_IO_PATH_PRESERVE 1u
#define NARWHAL_IO_PATH_ADOPT_TARGET 2u
#define NARWHAL_IO_PATH_CLEAR_SUGGEST_NARWHAL 3u

/* Request option-presence flags */
#define NARWHAL_IO_OPT_HAS_TOLERANCE (1u << 0)
#define NARWHAL_IO_OPT_HAS_ANGLE_DEG (1u << 1)
#define NARWHAL_IO_OPT_HAS_HAIRLINE (1u << 2)
#define NARWHAL_IO_OPT_HAS_CDR_VERSION (1u << 3)
#define NARWHAL_IO_OPT_HAS_DOCUMENT_TOLERANCE (1u << 4)

/* Resolved option_sources bitflags */
#define NARWHAL_IO_SRC_TOLERANCE_EXPLICIT (1u << 0)
#define NARWHAL_IO_SRC_ANGLE_EXPLICIT (1u << 1)
#define NARWHAL_IO_SRC_HAIRLINE_EXPLICIT (1u << 2)
#define NARWHAL_IO_SRC_CDR_VERSION_EXPLICIT (1u << 3)
#define NARWHAL_IO_SRC_DOCUMENT_TOLERANCE_EXPLICIT (1u << 4)
#define NARWHAL_IO_SRC_EXTENSION_DEFAULTED (1u << 5)
#define NARWHAL_IO_SRC_TOLERANCE_APPLIES (1u << 6)
#define NARWHAL_IO_SRC_ANGLE_APPLIES (1u << 7)
#define NARWHAL_IO_SRC_HAIRLINE_APPLIES (1u << 8)
#define NARWHAL_IO_SRC_CDR_VERSION_APPLIES (1u << 9)
#define NARWHAL_IO_SRC_INTERCHANGE_ROUTE (1u << 10)

typedef struct narwhal_file_option_resolve_request_v1 {
  uint32_t abi_version;        /* must be 1 */
  uint32_t record_size;        /* must be sizeof(this struct) == 80 */
  uint32_t route;              /* NARWHAL_IO_ROUTE_* */
  uint32_t flags;              /* NARWHAL_IO_OPT_HAS_* bitmask */
  uint8_t document_id[16];     /* 16-byte document UUID (zeroes when none) */
  const uint8_t *path_ptr;     /* UTF-8 path/filename bytes */
  uint64_t path_len;           /* explicit byte length of path_ptr */
  double tolerance;            /* valid (>0, finite) when HAS_TOLERANCE set */
  double angle_deg;            /* valid (>0, <=180, finite) when HAS_ANGLE_DEG set */
  double document_tolerance;   /* valid (>0, finite) when HAS_DOCUMENT_TOLERANCE set */
  uint8_t hairline;            /* 0 or 1 when HAS_HAIRLINE set */
  uint8_t reserved[3];         /* must be {0, 0, 0} */
  uint32_t cdr_version;        /* 15 or 17 when HAS_CDR_VERSION set */
} narwhal_file_option_resolve_request_v1_t;

uint32_t narwhal_file_option_models_abi(void); /* 1 */
int32_t narwhal_file_option_models_resolve_v1(
    const narwhal_file_option_resolve_request_v1_t *request, uint64_t *token);
int64_t narwhal_file_option_models_read_v1(uint64_t token, uint8_t *output,
                                           size_t capacity);
int32_t narwhal_file_option_models_release_v1(uint64_t token);
int32_t narwhal_file_option_models_close_v1(void);
int32_t narwhal_file_option_models_reopen_v1(void);

#ifdef __cplusplus
}
#endif
#endif
