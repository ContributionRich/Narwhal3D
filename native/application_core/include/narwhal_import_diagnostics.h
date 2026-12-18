#ifndef NARWHAL_IMPORT_DIAGNOSTICS_H
#define NARWHAL_IMPORT_DIAGNOSTICS_H
#include <stddef.h>
#include <stdint.h>
/* Bounded import diagnostic accumulator and wire formatter ABI v1 (#682, OURS policy).
 *
 * Accumulates ordered import diagnostics (severity, object/table ID, name,
 * kind/category, reason, approximation) and formats:
 *   - part 0 (WIRE): immutable little-endian framed wire bundle (header +
 *     ordered durable-safe records + durable JSON report + user-facing message);
 *     durable persistence consumers must store only PART_REPORT (1) or the
 *     report_json slice of PART_WIRE, never display_message.
 *   - part 1 (REPORT): durable UTF-8 JSON report (excludes filesystem paths,
 *     usertext, and geometry);
 *   - part 2 (MESSAGE): user-facing UTF-8 display summary (names resources,
 *     bounded by named_limit with "and K more", blank/whitespace -> "(unnamed)",
 *     sorted carried object kind counts, and explicit refused/carried=0).
 *
 * Ownership, bounded admission, and close-and-drain lifecycle:
 *   - create_v1 allocates a generation-tagged nonzero uint64_t token (at most
 *     4096 live sessions; max_records <= 16384; named_limit <= 256, 0 -> 12).
 *     Inputs are borrowed for the duration of the call only and copied before
 *     returning. Output *token is written only on OK (0); errors leave *token
 *     untouched.
 *   - append_v1 validates ABI version, record_size, spans, UTF-8, enum ranges,
 *     disposition/severity consistency, and cumulative byte budget before
 *     mutating the session. Refused records never increment carried counts.
 *     Rejects finalized or closing sessions.
 *   - finalize_v1 seals the accumulator and materializes immutable WIRE,
 *     REPORT, and MESSAGE artifacts once (bounded by 16 MiB total wire size;
 *     exceeding this returns LIMIT and recovery requires a new session with
 *     fewer/smaller records). Subsequent append_v1 or finalize_v1 calls return
 *     ALREADY_FINALIZED (17).
 *   - read_v1 requires a finalized session and uses caller-capacity /
 *     query-required-length semantics: returns the required byte length (>= 0)
 *     and copies ONLY when required <= capacity (maximum accepted capacity is
 *     512 MiB; larger capacities return -INVALID (-3)). Insufficient capacity
 *     (including NULL output with capacity == 0) leaves output untouched.
 *     Unknown/released token -> -ABSENT (-1); unfinalized -> -NOT_FINALIZED (-16);
 *     closing -> -CANCELLED (-18); invalid descriptors/part -> -INVALID (-3).
 *   - release_v1 marks the token closing (rejecting all new acquisitions and
 *     cancelling unfinalized work). If no lease is currently in flight, it
 *     frees the session immediately and returns OK (0). If a lease is active,
 *     it retains the token and returns BUSY (15): the caller MUST retain the
 *     token and retry release_v1 until OK (0) drains and frees it. A second
 *     release_v1 after freeing returns ABSENT (1). Token 0 is never valid.
 *
 * Status codes:
 *   0  OK                8  POISONED
 *   1  ABSENT           15  BUSY (retain token and retry release_v1)
 *   3  INVALID          16  NOT_FINALIZED
 *   5  LIMIT            17  ALREADY_FINALIZED
 *   7  PANIC            18  CANCELLED
 *
 * Wire format (part 0, little-endian), every record begins with
 * {uint32_t abi_version=1, uint32_t record_size}:
 *   Wire Header (64 bytes):
 *     0  abi_version (u32 = 1)        32 refused_count (u64)
 *     4  record_size (u32 = 64)       40 approximated_count (u64)
 *     8  token (u64)                  48 record_count (u32)
 *    16  carried_objects (u64)        52 named_limit (u32)
 *    24  carried_resources (u64)      56 report_json_len (u32)
 *                                     60 display_message_len (u32)
 *   Wire Record (64 + name_len + kind_len + reason_len + approx_len bytes):
 *     0  abi_version (u32 = 1)        28 flags (u32; bit0 = redacted)
 *     4  record_size (u32)            32 object_uuid[16]
 *     8  seq (u32)                    48 name_len (u32)
 *    12  severity (u32)               52 kind_len (u32)
 *    16  disposition (u32)            56 reason_len (u32)
 *    20  table_kind (u32)             60 approx_len (u32)
 *    24  table_index (i32)            64.. UTF-8 payloads (durable-safe)
 *   Followed by report_json_len UTF-8 bytes and display_message_len UTF-8 bytes.
 */
#ifdef __cplusplus
extern "C" {
#endif

#define NARWHAL_IMPORT_DIAGNOSTICS_ABI_VERSION 1u

/* Status codes */
#define NARWHAL_IMPORT_DIAGNOSTICS_OK 0
#define NARWHAL_IMPORT_DIAGNOSTICS_ABSENT 1
#define NARWHAL_IMPORT_DIAGNOSTICS_INVALID 3
#define NARWHAL_IMPORT_DIAGNOSTICS_LIMIT 5
#define NARWHAL_IMPORT_DIAGNOSTICS_PANIC 7
#define NARWHAL_IMPORT_DIAGNOSTICS_POISONED 8
#define NARWHAL_IMPORT_DIAGNOSTICS_BUSY 15
#define NARWHAL_IMPORT_DIAGNOSTICS_NOT_FINALIZED 16
#define NARWHAL_IMPORT_DIAGNOSTICS_ALREADY_FINALIZED 17
#define NARWHAL_IMPORT_DIAGNOSTICS_CANCELLED 18

/* Severity */
#define NARWHAL_IMPORT_DIAGNOSTICS_SEVERITY_INFO 0u
#define NARWHAL_IMPORT_DIAGNOSTICS_SEVERITY_WARNING 1u
#define NARWHAL_IMPORT_DIAGNOSTICS_SEVERITY_REFUSED 2u

/* Disposition */
#define NARWHAL_IMPORT_DIAGNOSTICS_DISPOSITION_CARRIED_OBJECT 1u
#define NARWHAL_IMPORT_DIAGNOSTICS_DISPOSITION_CARRIED_RESOURCE 2u
#define NARWHAL_IMPORT_DIAGNOSTICS_DISPOSITION_REFUSED 3u
#define NARWHAL_IMPORT_DIAGNOSTICS_DISPOSITION_APPROXIMATED 4u

/* Table kind */
#define NARWHAL_IMPORT_DIAGNOSTICS_TABLE_NONE 0u
#define NARWHAL_IMPORT_DIAGNOSTICS_TABLE_OBJECT 1u
#define NARWHAL_IMPORT_DIAGNOSTICS_TABLE_LAYER 2u
#define NARWHAL_IMPORT_DIAGNOSTICS_TABLE_GROUP 3u
#define NARWHAL_IMPORT_DIAGNOSTICS_TABLE_MATERIAL 4u
#define NARWHAL_IMPORT_DIAGNOSTICS_TABLE_LINETYPE 5u
#define NARWHAL_IMPORT_DIAGNOSTICS_TABLE_INSTANCE_DEFINITION 6u
#define NARWHAL_IMPORT_DIAGNOSTICS_TABLE_EMBEDDED_FILE 7u
#define NARWHAL_IMPORT_DIAGNOSTICS_TABLE_RENDER_CONTENT 8u
#define NARWHAL_IMPORT_DIAGNOSTICS_TABLE_NAMED_VIEW 9u
#define NARWHAL_IMPORT_DIAGNOSTICS_TABLE_DOCUMENT_USER_TEXT 10u
#define NARWHAL_IMPORT_DIAGNOSTICS_TABLE_PICTURE_IMAGE 11u
#define NARWHAL_IMPORT_DIAGNOSTICS_TABLE_UNITS 12u
#define NARWHAL_IMPORT_DIAGNOSTICS_TABLE_OTHER 13u

/* Read parts */
#define NARWHAL_IMPORT_DIAGNOSTICS_PART_WIRE 0u
#define NARWHAL_IMPORT_DIAGNOSTICS_PART_REPORT 1u
#define NARWHAL_IMPORT_DIAGNOSTICS_PART_MESSAGE 2u

/* 64-bit ABI (LP64/LLP64): sizeof == 40 bytes. */
typedef struct narwhal_import_diagnostics_create_v1 {
  uint32_t abi_version; /* must be 1 */
  uint32_t record_size; /* must be sizeof(this struct) == 40 on 64-bit */
  uint32_t flags;       /* must be 0 */
  uint32_t named_limit; /* 0 -> default 12; max 256 */
  uint32_t max_records; /* 0 -> default 16384; max 16384 */
  uint32_t reserved;    /* must be 0 */
  const uint8_t *source_name;
  size_t source_name_len;
} narwhal_import_diagnostics_create_v1_t;

/* 64-bit ABI (LP64/LLP64): sizeof == 104 bytes. */
typedef struct narwhal_import_diagnostics_record_v1 {
  uint32_t abi_version; /* must be 1 */
  uint32_t record_size; /* must be sizeof(this struct) == 104 on 64-bit */
  uint32_t severity;    /* 0=info, 1=warning, 2=refused */
  uint32_t disposition; /* 1=carried_object, 2=carried_resource, 3=refused, 4=approximated */
  uint32_t table_kind;  /* 0..13 */
  int32_t table_index;  /* -1 if none, else >= 0 */
  uint8_t object_uuid[16];
  const uint8_t *name;
  size_t name_len;
  const uint8_t *kind;
  size_t kind_len;
  const uint8_t *reason;
  size_t reason_len;
  const uint8_t *approximation;
  size_t approximation_len;
} narwhal_import_diagnostics_record_v1_t;

int32_t narwhal_import_diagnostics_create_v1(
    const narwhal_import_diagnostics_create_v1_t *request, uint64_t *token);

int32_t narwhal_import_diagnostics_append_v1(
    uint64_t token, const narwhal_import_diagnostics_record_v1_t *record);

int32_t narwhal_import_diagnostics_finalize_v1(uint64_t token);

int64_t narwhal_import_diagnostics_read_v1(uint64_t token, uint32_t part,
                                           uint8_t *output, size_t capacity);

int32_t narwhal_import_diagnostics_release_v1(uint64_t token);

#ifdef __cplusplus
}
#endif
#endif
