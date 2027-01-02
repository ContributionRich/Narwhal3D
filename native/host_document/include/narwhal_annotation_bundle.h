/* SPDX-License-Identifier: GPL-3.0-or-later */
#ifndef NARWHAL_ANNOTATION_BUNDLE_H
#define NARWHAL_ANNOTATION_BUNDLE_H

#include <stdint.h>

/* Annotation and dimension style bundles, C interface version 1 (#669, OURS policy).
 * Implemented in native/host_document (src/annotation_bundle.rs, src/annotation_bundle_abi.rs).
 *
 * A bundle carries annotations of a .3dm archive (version 6 to 8) with their style overrides,
 * user data and dimension styles. `extract` takes one from a model, `validate` checks one,
 * `replace` puts one into a private copy of a model. The bytes passed in are never changed.
 *
 * Calls
 *  - A request starts with its version and size. Another version or size, a flag, a count that
 *    does not match its byte length, a null pointer with a length (or the reverse) or memory
 *    for results that overlaps any other memory of the request is INVALID, and nothing is
 *    written then.
 *  - Memory named by a request is borrowed for the call only, and must not change during it.
 *  - Fields a call does not use are zero: extract uses model and ids; validate uses the
 *    bundle; replace uses model and the bundle. The bundle is given as bytes or as a token.
 *  - Ids are 16 bytes as openNURBS holds them in memory (the first three fields
 *    little-endian), id_count * 16 bytes in a row.
 *  - When a call fails, *token and *lease are left as they were. offending_id, if given, gets
 *    the id of the annotation the failure is about, also when its dimension style is at fault,
 *    and is left as it was when it is about no single one. error_len, if given, gets the length
 *    of the message; error_out gets the message (UTF-8, no end mark) only when all of it fits.
 *
 * Results
 *  - extract gives a bundle, replace a .3dm archive (version 8). Each is owned by this library
 *    and named by a token that is never 0 and never used again.
 *  - read returns the length, and copies when the capacity is enough; a smaller buffer is left
 *    as it was. Failures are the status with a minus sign.
 *  - release is the only way to free a token. It closes it at once: reads, leases and replaces
 *    that come later get CLOSED, and a replace that is using it ends with CLOSED and no result.
 *    BUSY means that leases or calls still use it: keep the token and call release again.
 *  - cancel stops new use (CANCELLED) without freeing; the token still has to be released.
 *  - After release, a token is ABSENT, or STALE when its place has been taken.
 *
 * All calls may be made from any thread.
 *
 * Bundle bytes (little-endian, no padding)
 *   header, 64 bytes: 0 "NHANNBN1"; 8 u32 version (1); 12 u32 header size (64);
 *     16 u32 style count; 20 u32 annotation count; 24 u64 length of the whole bundle;
 *     32 SHA-256 of bytes 0 to 31 followed by bytes 64 to the end.
 *   style, 40 bytes and its archive: u32 version (1); u32 size (40); u32 kind (1);
 *     u32 1 for a style built into openNURBS, else 0; id[16]; u64 archive length.
 *   annotation, 56 bytes and its archive: u32 version (1); u32 size (56); u32 kind (2);
 *     u32 1 when it has style overrides, else 0; id[16]; style id[16]; u64 archive length.
 *   An archive is one openNURBS object (version 8, no tables around it). All styles come
 *   first, and each is used by an annotation of the bundle.
 *
 * Limits: 4096 styles, 65536 annotations, 64 MiB per record, 256 MiB per bundle, 512 MiB per
 * model, 1024 live tokens, 1 GiB of live results.
 */

#ifdef __cplusplus
extern "C" {
#endif

#define NARWHAL_ANNOTATION_BUNDLE_ABI_VERSION 1u

#define NARWHAL_ANNOTATION_BUNDLE_OK 0
#define NARWHAL_ANNOTATION_BUNDLE_ABSENT 1
#define NARWHAL_ANNOTATION_BUNDLE_STALE 2
#define NARWHAL_ANNOTATION_BUNDLE_INVALID 3
#define NARWHAL_ANNOTATION_BUNDLE_LIMIT 4
#define NARWHAL_ANNOTATION_BUNDLE_MISSING_STYLE 5
#define NARWHAL_ANNOTATION_BUNDLE_CONFLICT 6    /* the model has something else there */
#define NARWHAL_ANNOTATION_BUNDLE_CORRUPT 7
#define NARWHAL_ANNOTATION_BUNDLE_BUSY 8
#define NARWHAL_ANNOTATION_BUNDLE_CLOSED 9
#define NARWHAL_ANNOTATION_BUNDLE_CANCELLED 10
#define NARWHAL_ANNOTATION_BUNDLE_PANIC 11
#define NARWHAL_ANNOTATION_BUNDLE_POISONED 12
#define NARWHAL_ANNOTATION_BUNDLE_NOT_FOUND 13   /* no object of that id */
#define NARWHAL_ANNOTATION_BUNDLE_UNSUPPORTED 14 /* not an annotation, or an old archive */
#define NARWHAL_ANNOTATION_BUNDLE_UNAVAILABLE 15 /* built without openNURBS */

typedef struct narwhal_annotation_bundle_request_v1 {
  uint32_t abi_version; /* 1 */
  uint32_t record_size; /* sizeof(this struct) */
  uint32_t flags;       /* 0 */
  uint32_t reserved;    /* 0 */
  const uint8_t *model; /* a complete .3dm archive */
  uint64_t model_len;
  const uint8_t *ids;
  uint64_t id_count;
  uint64_t id_byte_len; /* id_count * 16 */
  uint64_t bundle_token;
  const uint8_t *bundle;
  uint64_t bundle_len;
  uint8_t *error_out;
  uint64_t error_capacity;
  uint64_t *error_len;
  uint8_t *offending_id; /* 16 bytes */
} narwhal_annotation_bundle_request_v1_t;

uint32_t narwhal_annotation_bundle_abi(void);
int32_t narwhal_annotation_bundle_extract_v1(
    const narwhal_annotation_bundle_request_v1_t *request, uint64_t *token);
int32_t narwhal_annotation_bundle_validate_v1(
    const narwhal_annotation_bundle_request_v1_t *request);
int32_t narwhal_annotation_bundle_replace_v1(
    const narwhal_annotation_bundle_request_v1_t *request, uint64_t *token);
int64_t narwhal_annotation_bundle_read_v1(uint64_t token, uint8_t *output,
                                          uint64_t capacity);
int32_t narwhal_annotation_bundle_release_v1(uint64_t token);
int32_t narwhal_annotation_bundle_cancel_v1(uint64_t token);
int32_t narwhal_annotation_bundle_lease_acquire_v1(uint64_t token,
                                                   uint64_t *lease);
int32_t narwhal_annotation_bundle_lease_release_v1(uint64_t lease);

#ifdef __cplusplus
}
#endif

#endif
