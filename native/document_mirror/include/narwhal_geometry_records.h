/* SPDX-License-Identifier: GPL-3.0-or-later */
#ifndef NARWHAL_GEOMETRY_RECORDS_H
#define NARWHAL_GEOMETRY_RECORDS_H

#include <stddef.h>
#include <stdint.h>

/* A1 native view foundation: owned discriminated SDK geometry and exact-master
 * pages ABI v1 (#675, OURS policy).
 *
 * Representation discriminators:
 *  - NARWHAL_GEOMETRY_REPR_SDK_GEOMETRY (1): admitted exact openNURBS archive
 *    (primary span tag NARWHAL_GEOMETRY_SPAN_SDK_ARCHIVE), object UUID16,
 *    archive version, and SHA-256 digest.
 *  - NARWHAL_GEOMETRY_REPR_OCCT_MASTER (2): explicitly owned key (ASCII),
 *    nonzero generation, exact OCCT BinTools bytes (primary span tag
 *    NARWHAL_GEOMETRY_SPAN_OCCT_BINTOOLS), wrapper type, JSON object recipe,
 *    and SHA-256 digest. Any accompanying SDK proxy is separately tagged
 *    NARWHAL_GEOMETRY_SPAN_DISPLAY_PROXY (3) and is NEVER authoritative.
 *
 * Ownership & lifetime:
 *  - open_v1 validates, freezes, copies, and admits all requested records before
 *    returning a nonzero generation-tagged view_token. A missing, unsupported,
 *    or inconsistent authoritative payload refuses by object UUID with zero
 *    partial pages and leaves *view_token untouched. Source buffers may be
 *    released or mutated immediately after open_v1 returns.
 *  - next_v1 writes bounded immutable pages into caller output[0..capacity]
 *    without ever splitting a record across a page boundary. Insufficient
 *    capacity (or any refusal) leaves output, info, and the internal cursor
 *    byte-for-byte untouched (only optional *required_bytes is written on
 *    BUFFER_TOO_SMALL).
 *  - close_v1 rejects new acquisitions (CANCELLED), cancels remaining pending
 *    records, and drains active leases before freeing the view. If a lease is
 *    active, close_v1 returns BUSY (9): the caller must retain and retry
 *    close_v1 (never free or discard the token early). Once drained, close_v1
 *    frees the view and returns OK (0); subsequent calls return ABSENT (1).
 *
 *  - Caller preconditions: for open_v1, `request`, `records[0..record_count]`,
 *    `filter_uuids[0..filter_count*16]`, and every nonempty payload span must
 *    address initialized, readable memory kept unchanged for the duration of
 *    the call. All output pointers (`view_token`, `refusal`, `output`, `info`,
 *    `required_bytes`) must be disjoint from every input span and from each
 *    other. Open-request spans (`SDK_ARCHIVE`, `OCCT_BINTOOLS`, `DISPLAY_PROXY`)
 *    carry caller/SDK-serialized bytes validated by length, metadata pairing,
 *    and SHA-256 digest (Rust performs no geometry codec parsing).
 *  - For `next_v1`, `output[0..capacity]` need not be initialized on entry;
 *    on `OK`, only `output[0..info->bytes_written]` is initialized/written.
 *
 * Wire format (little-endian) written into `output` by next_v1:
 *   Page header (48 bytes):
 *     0..4   uint32_t abi_version (= 1)
 *     4..8   uint32_t record_size (= 48)
 *     8..16  uint64_t view_token
 *    16..24  uint64_t cursor_start
 *    24..32  uint64_t page_bytes (header + all records in this page)
 *    32..36  uint32_t record_count
 *    36..40  uint32_t total_records
 *    40..44  uint32_t remaining_records
 *    44..48  uint32_t flags (= 0)
 *
 *   Page record (160-byte fixed header + variable payload spans):
 *     0..4   uint32_t abi_version (= 1)
 *     4..8   uint32_t record_size (= 160 + primary_len + key_len + wrapper_len + recipe_len + proxy_len)
 *     8..12  uint32_t repr_kind (1 = SDK_GEOMETRY, 2 = OCCT_MASTER)
 *    12..16  uint32_t flags (bit0: HAS_DISPLAY_PROXY, bit1: HAS_RECIPE)
 *    16..32  uint8_t  uuid[16]
 *    32..36  uint32_t primary_span_tag (1 = SDK_ARCHIVE, 2 = OCCT_BINTOOLS)
 *    36..40  uint32_t proxy_span_tag (0 = NONE, 3 = DISPLAY_PROXY)
 *    40..44  uint32_t sdk_archive_version (openNURBS archive version when SDK_ARCHIVE or HAS_DISPLAY_PROXY, else 0)
 *    44..48  uint32_t reserved (= 0)
 *    48..56  uint64_t generation (0 for SDK_GEOMETRY, >0 for OCCT_MASTER)
 *    56..64  uint64_t primary_len
 *    64..72  uint64_t key_len
 *    72..80  uint64_t wrapper_len
 *    80..88  uint64_t recipe_len
 *    88..96  uint64_t proxy_len
 *    96..128 uint8_t  primary_sha256[32]
 *   128..160 uint8_t  proxy_sha256[32]
 *   Followed sequentially by: primary[primary_len], key[key_len],
 *   wrapper[wrapper_len], recipe[recipe_len], proxy[proxy_len].
 */

#ifdef __cplusplus
extern "C" {
#endif

enum {
  NARWHAL_GEOMETRY_RECORDS_ABI_VERSION = 1,
  NARWHAL_GEOMETRY_RECORDS_PAGE_HEADER_SIZE = 48,
  NARWHAL_GEOMETRY_RECORDS_PAGE_RECORD_HEADER_SIZE = 160
};

enum NarwhalGeometryRecordsStatus {
  NARWHAL_GEOMETRY_RECORDS_OK = 0,
  NARWHAL_GEOMETRY_RECORDS_ABSENT = 1,
  NARWHAL_GEOMETRY_RECORDS_GENERATION_MISMATCH = 2,
  NARWHAL_GEOMETRY_RECORDS_INVALID = 3,
  NARWHAL_GEOMETRY_RECORDS_LIMIT = 5,
  NARWHAL_GEOMETRY_RECORDS_CORRUPT = 6,
  NARWHAL_GEOMETRY_RECORDS_PANIC = 7,
  NARWHAL_GEOMETRY_RECORDS_POISONED = 8,
  NARWHAL_GEOMETRY_RECORDS_BUSY = 9,
  NARWHAL_GEOMETRY_RECORDS_CANCELLED = 10,
  NARWHAL_GEOMETRY_RECORDS_BUFFER_TOO_SMALL = 11
};

enum NarwhalGeometryReprKind {
  NARWHAL_GEOMETRY_REPR_SDK_GEOMETRY = 1,
  NARWHAL_GEOMETRY_REPR_OCCT_MASTER = 2
};

enum NarwhalGeometrySpanTag {
  NARWHAL_GEOMETRY_SPAN_NONE = 0,
  NARWHAL_GEOMETRY_SPAN_SDK_ARCHIVE = 1,
  NARWHAL_GEOMETRY_SPAN_OCCT_BINTOOLS = 2,
  NARWHAL_GEOMETRY_SPAN_DISPLAY_PROXY = 3
};

enum NarwhalGeometryRecordFlags {
  NARWHAL_GEOMETRY_FLAG_HAS_DISPLAY_PROXY = 1u << 0,
  NARWHAL_GEOMETRY_FLAG_HAS_RECIPE = 1u << 1
};

typedef struct narwhal_geometry_record_input_v1 {
  uint32_t abi_version;          /* must be 1 */
  uint32_t record_size;          /* must be sizeof(this struct) */
  uint32_t repr_kind;            /* 1 = SDK_GEOMETRY, 2 = OCCT_MASTER */
  uint32_t flags;                /* OCCT_MASTER: bit0 = HAS_DISPLAY_PROXY; SDK_GEOMETRY: 0 */
  uint8_t uuid[16];              /* non-nil object UUID, unique across request */
  uint8_t master_uuid[16];       /* OCCT_MASTER: paired UUID (must equal uuid); SDK_GEOMETRY: all zeros */
  uint32_t sdk_archive_version;  /* e.g. 80 when SDK_ARCHIVE or HAS_DISPLAY_PROXY; else 0 */
  uint32_t reserved;             /* must be 0 */
  uint64_t generation;           /* OCCT_MASTER: >0; SDK_GEOMETRY: 0 */
  uint64_t read_generation;      /* OCCT_MASTER: >0 matching generation; SDK_GEOMETRY: 0 */
  uint64_t expected_primary_len; /* OCCT_MASTER: data_len from info_v1; SDK_GEOMETRY: 0 or primary_len */
  const uint8_t *primary_ptr;    /* exact SDK archive OR exact OCCT BinTools bytes */
  uint64_t primary_len;
  uint8_t primary_sha256[32];    /* expected SHA-256 of primary bytes */
  const uint8_t *key_ptr;        /* OCCT_MASTER: ASCII key <=256 bytes; SDK_GEOMETRY: NULL */
  uint64_t key_len;
  const uint8_t *wrapper_ptr;    /* OCCT_MASTER: ASCII wrapper <=64 bytes; SDK_GEOMETRY: NULL */
  uint64_t wrapper_len;
  const uint8_t *recipe_ptr;     /* OCCT_MASTER: UTF-8 JSON object recipe; SDK_GEOMETRY: NULL */
  uint64_t recipe_len;
  const uint8_t *proxy_ptr;      /* OCCT_MASTER + HAS_DISPLAY_PROXY: SDK display proxy archive; else NULL */
  uint64_t proxy_len;
  uint8_t proxy_sha256[32];      /* SHA-256 of proxy bytes when HAS_DISPLAY_PROXY; else all zeros */
} narwhal_geometry_record_input_v1_t;

typedef struct narwhal_geometry_records_open_request_v1 {
  uint32_t abi_version;   /* must be 1 */
  uint32_t record_size;   /* must be sizeof(this struct) */
  uint32_t flags;         /* must be 0 */
  uint32_t reserved;      /* must be 0 */
  uint64_t record_count;  /* number of input records */
  const narwhal_geometry_record_input_v1_t *records;
  uint64_t filter_count;    /* 0 = all records; >0 = required filter UUIDs */
  uint64_t filter_byte_len; /* must equal filter_count * 16 */
  const uint8_t *filter_uuids;
} narwhal_geometry_records_open_request_v1_t;

typedef struct narwhal_geometry_records_refusal_v1 {
  uint32_t abi_version;    /* caller sets to 1 */
  uint32_t record_size;    /* caller sets to sizeof(this struct) */
  int32_t status;          /* refusal status code */
  uint32_t message_len;    /* UTF-8 byte count written to message (excluding NUL) */
  uint8_t object_uuid[16]; /* offending UUID when applicable, else zeros */
  uint8_t message[256];    /* NUL-terminated UTF-8 refusal description */
} narwhal_geometry_records_refusal_v1_t;

typedef struct narwhal_geometry_records_page_info_v1 {
  uint32_t abi_version;       /* caller sets to 1 */
  uint32_t record_size;       /* caller sets to sizeof(this struct) */
  uint32_t records_written;   /* complete records written to output */
  uint32_t remaining_records; /* records remaining after this page */
  uint64_t bytes_written;     /* total bytes written to output */
  uint64_t required_bytes;    /* minimum bytes needed for this page */
  uint64_t cursor_before;     /* cursor before this page */
  uint64_t cursor_after;      /* cursor after this page */
} narwhal_geometry_records_page_info_v1_t;

uint32_t narwhal_geometry_records_abi(void);

int32_t narwhal_geometry_records_open_v1(
    const narwhal_geometry_records_open_request_v1_t *request,
    uint64_t *view_token,
    narwhal_geometry_records_refusal_v1_t *refusal);

int32_t narwhal_geometry_records_next_v1(
    uint64_t view_token,
    uint32_t max_records,
    uint8_t *output,
    size_t capacity,
    narwhal_geometry_records_page_info_v1_t *info,
    uint64_t *required_bytes);

int32_t narwhal_geometry_records_close_v1(uint64_t view_token);

#ifdef __cplusplus
}
#endif

#endif
