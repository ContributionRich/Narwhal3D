/* SPDX-License-Identifier: GPL-3.0-or-later */
#ifndef NARWHAL_TABLE_REFERENCE_ADMISSION_H
#define NARWHAL_TABLE_REFERENCE_ADMISSION_H

#include <stddef.h>
#include <stdint.h>

/* A1 historical tables: native cross-reference and deleted-slot admission ABI v1
 * (#676, OURS policy).
 *
 * Overview:
 *  - Validates cross-references across object, layer, group, material,
 *    linetype (LinePattern), style (DimStyle/TextStyle/SectionStyle),
 *    definition (InstanceDefinition), image (Image/EmbeddedFile),
 *    texture (TextureMapping), and history (HistoryRecord) tables against
 *    native manifest identities and LIVE (non-deleted) slots.
 *  - Distinguishes persisted (including PluginUserData table), SDK-derived
 *    (EmbeddedFile, RenderContent), and nonwritten (TextStyle, SectionStyle)
 *    tables, and refuses unknown tables by name.
 *  - Optionally cross-checks an NWMRC01 mirror stream via the existing mirror
 *    parser (`crate::parse`), checking exact bidirectional Layer/ModelGeometry/
 *    PluginUserData UUID membership (case-insensitive RFC 4122) and DimStyle
 *    synthetic index identities + counts (treating omitted manifest tables as
 *    empty native sets).
 *  - Note on `validate_3dm_buffer_v1`: reads via `ONX_Model::Read` and
 *    validates the resulting reopened `ONX_Model` (the SDK reader may remap or
 *    substitute invalid indices during `Read`). Both SDK wrappers capture the
 *    open store epoch before reading/extracting and pass `expected_epoch`.
 *
 * Input stream (`records`, `NWTR01\0\0` little-endian):
 *  - Magic (8): "NWTR01\0\0"
 *  - StreamHeader (24):
 *      0  uint32_t abi_version (= 1)
 *      4  uint32_t record_size (= 24)
 *      8  uint32_t table_count
 *     12  uint32_t slot_count
 *     16  uint32_t ref_count
 *     20  uint32_t stream_flags (bit 0: strict nonwritten refusal)
 *  - TableRecord (`table_count` records, each 28 + name_len):
 *      0  uint32_t abi_version (= 1)
 *      4  uint32_t record_size (= 28 + name_len)
 *      8  uint32_t disposition (1=Persisted, 2=SdkDerived, 3=Nonwritten)
 *     12  uint32_t indexed (0=unindexed, 1=indexed)
 *     16  uint32_t index_limit
 *     20  uint32_t active_count
 *     24  uint32_t name_len
 *     28  uint8_t  name[name_len] (UTF-8)
 *  - ManifestSlotRecord (`slot_count` records, each 36 + table_name_len):
 *      0  uint32_t abi_version (= 1)
 *      4  uint32_t record_size (= 36 + table_name_len)
 *      8  uint32_t slot_state (1=Live, 2=Deleted, 3=SdkSystemConstant)
 *     12  int32_t  slot_index (-1 for unindexed; 0..index_limit for Live/Deleted;
 *                  negative preset index for LinePattern/HatchPattern system constants)
 *     16  uint8_t  id[16] (RFC 4122 canonical 16-byte UUID)
 *     32  uint32_t table_name_len
 *     36  uint8_t  table_name[table_name_len] (UTF-8)
 *    Note: `SdkSystemConstant` slots are tracked separately from `Live` slots;
 *    only `DimStyle` (UUID constants) and `LinePattern`/`HatchPattern`
 *    (negative preset index constants) admit `SdkSystemConstant`. On the raw
 *    `NWTR01` ABI, callers are trusted to emit only real SDK preset constants
 *    as `SdkSystemConstant` (such as from `table_reference_admission.cpp`).
 *  - CrossRefRecord (`ref_count` records, each 64 + src_len + dst_len + fld_len):
 *      0  uint32_t abi_version (= 1)
 *      4  uint32_t record_size (= 64 + src_len + dst_len + fld_len)
 *      8  uint32_t ref_kind (1=Index, 2=Uuid, 3=SdkSystemConstantUuid)
 *     12  int32_t  target_index
 *     16  uint8_t  source_id[16]
 *     32  uint8_t  target_id[16]
 *     48  uint32_t source_table_len
 *     52  uint32_t target_table_len
 *     56  uint32_t field_len
 *     60  uint32_t ref_flags (bit 0: allow -1 default sentinel for Index)
 *     64  uint8_t  source_table[source_table_len] (UTF-8)
 *     ..  uint8_t  target_table[target_table_len] (UTF-8)
 *     ..  uint8_t  field[field_len] (UTF-8)
 *
 * Output diagnostics stream (`read_diagnostics_v1`, little-endian):
 *  - HeaderRecord (48):
 *      0  uint32_t abi_version (= 1)
 *      4  uint32_t record_size (= 48)
 *      8  uint64_t token
 *     16  uint32_t admitted (1=valid/admitted, 0=refused with diagnostics)
 *     20  uint32_t diagnostic_count
 *     24  uint32_t table_summary_count
 *     28  uint32_t sdk_derived_tables (present with active_count > 0)
 *     32  uint32_t nonwritten_tables (present with active_count > 0)
 *     36  uint32_t deleted_slot_count
 *     40  uint64_t reserved (= 0)
 *  - DiagnosticRecord (`diagnostic_count` records, each 68 + t + s + f + m):
 *      0  uint32_t abi_version (= 1)
 *      4  uint32_t record_size (= 68 + table_len + source_table_len + field_len + message_len)
 *      8  uint32_t reason_code (NARWHAL_TRA_REASON_*)
 *     12  int32_t  target_index
 *     16  uint8_t  object_id[16]
 *     32  uint8_t  target_id[16]
 *     48  uint32_t table_len
 *     52  uint32_t source_table_len
 *     56  uint32_t field_len
 *     60  uint32_t message_len
 *     64  uint32_t reserved (= 0)
 *     68  uint8_t  table[table_len]
 *     ..  uint8_t  source_table[source_table_len]
 *     ..  uint8_t  field[field_len]
 *     ..  uint8_t  message[message_len]
 *  - TableSummaryRecord (`table_summary_count` records, each 32 + table_len):
 *      0  uint32_t abi_version (= 1)
 *      4  uint32_t record_size (= 32 + table_len)
 *      8  uint32_t disposition
 *     12  uint32_t indexed
 *     16  uint32_t index_limit
 *     20  uint32_t live_count
 *     24  uint32_t deleted_count
 *     28  uint32_t table_len
 *     32  uint8_t  table[table_len]
 *
 * Ownership, statuses, and close-and-drain lifecycle (OURS):
 *  - Inputs are borrowed for the duration of `validate_v1` only; no caller
 *    pointer is retained after the call returns. Each non-empty input span
 *    (`records`, `archive_bytes`) MUST point to initialized memory within a
 *    single allocation and MUST NOT be mutated during the call.
 *  - Retained serialized diagnostics are bounded by an aggregate store byte
 *    budget (256 MiB); exceeding it returns `5` (LIMIT) without creating a token.
 *  - On `validate_v1` return `0` (OK/admitted) or `1` (REFUSED with
 *    diagnostics), `*token` is set to a nonzero generation-tagged token owned
 *    by the caller, which MUST be freed once via `release_v1(token)`.
 *  - On any error status (>= 2), `*token` is left untouched and no token is
 *    created.
 *  - `read_diagnostics_v1` returns the required byte length (>= 0) or a
 *    negated status (< 0). Output bytes are copied ONLY when `required <=
 *    capacity`; insufficient capacity (including NULL/0 length queries) leaves
 *    `output` byte-for-byte untouched.
 *  - Active leases (`acquire_lease_v1` / `release_lease_v1`) pin a token.
 *    `release_v1` returns `9` (BUSY) while a lease is held; BUSY means retain
 *    and retry, NEVER free.
 *  - `begin_close_v1` transitions the store to CLOSING, rejects any new
 *    `validate_v1` acquisitions with `10` (CLOSED), cancels pending epoch work,
 *    and drains unpinned tokens. If any in-flight validation or active lease
 *    remains, `begin_close_v1` and `drain_v1` return `9` (BUSY) until all
 *    in-flight validations finish and existing leases are released, then `0` (OK).
 *  - Rust panics and C++ exceptions are caught at every ABI boundary.
 */

#ifdef __cplusplus
extern "C" {
#endif

#define NARWHAL_TRA_ABI_VERSION 1u

/* Status codes */
#define NARWHAL_TRA_STATUS_OK 0
#define NARWHAL_TRA_STATUS_REFUSED 1
#define NARWHAL_TRA_STATUS_ABSENT 2
#define NARWHAL_TRA_STATUS_INVALID 3
#define NARWHAL_TRA_STATUS_LIMIT 5
#define NARWHAL_TRA_STATUS_CORRUPT 6
#define NARWHAL_TRA_STATUS_PANIC 7
#define NARWHAL_TRA_STATUS_POISONED 8
#define NARWHAL_TRA_STATUS_BUSY 9
#define NARWHAL_TRA_STATUS_CLOSED 10
#define NARWHAL_TRA_STATUS_CANCELLED 11
#define NARWHAL_TRA_STATUS_STALE 14

/* Table dispositions */
#define NARWHAL_TRA_DISP_UNKNOWN 0u
#define NARWHAL_TRA_DISP_PERSISTED 1u
#define NARWHAL_TRA_DISP_SDK_DERIVED 2u
#define NARWHAL_TRA_DISP_NONWRITTEN 3u

/* Manifest slot states */
#define NARWHAL_TRA_SLOT_LIVE 1u
#define NARWHAL_TRA_SLOT_DELETED 2u
#define NARWHAL_TRA_SLOT_SDK_SYSTEM_CONSTANT 3u

/* Reference kinds */
#define NARWHAL_TRA_REF_INDEX 1u
#define NARWHAL_TRA_REF_UUID 2u
#define NARWHAL_TRA_REF_SDK_SYSTEM_CONSTANT_UUID 3u

/* Flags */
#define NARWHAL_TRA_FLAG_STRICT_NONWRITTEN 1u
#define NARWHAL_TRA_REF_ALLOW_MINUS_ONE 1u

/* Diagnostic reason codes */
#define NARWHAL_TRA_REASON_DELETED_SLOT 1u
#define NARWHAL_TRA_REASON_MISSING_SLOT 2u
#define NARWHAL_TRA_REASON_NEGATIVE_INDEX 3u
#define NARWHAL_TRA_REASON_MISSING_UUID 4u
#define NARWHAL_TRA_REASON_NIL_UUID 5u
#define NARWHAL_TRA_REASON_SELF_REFERENCE 6u
#define NARWHAL_TRA_REASON_UNKNOWN_TABLE 7u
#define NARWHAL_TRA_REASON_NONWRITTEN_TABLE 8u
#define NARWHAL_TRA_REASON_DISPOSITION_MISMATCH 9u
#define NARWHAL_TRA_REASON_MANIFEST_MISMATCH 10u
#define NARWHAL_TRA_REASON_INVALID_SYSTEM_CONSTANT 11u

/* Store lifecycle states */
#define NARWHAL_TRA_STATE_OPEN 0u
#define NARWHAL_TRA_STATE_CLOSING 1u
#define NARWHAL_TRA_STATE_CLOSED 2u

typedef struct narwhal_table_reference_admission_request_v1 {
  uint32_t abi_version;   /* must be 1 */
  uint32_t record_size;   /* must be sizeof(this struct) */
  uint32_t flags;         /* bit 0: strict nonwritten refusal */
  uint32_t reserved;      /* must be 0 */
  const uint8_t *records; /* NWTR01\0\0 stream bytes */
  uint64_t records_len;   /* must be > 0 */
  const uint8_t *archive_bytes; /* optional NWMRC01 stream bytes, or NULL */
  uint64_t archive_len;   /* 0 when archive_bytes is absent */
  uint64_t expected_epoch; /* 0 = any open epoch; nonzero must match current */
} narwhal_table_reference_admission_request_v1_t;

uint32_t narwhal_table_reference_admission_abi(void); /* 1 */

int32_t narwhal_table_reference_admission_validate_v1(
    const narwhal_table_reference_admission_request_v1_t *request,
    uint64_t *token);

int64_t narwhal_table_reference_admission_read_diagnostics_v1(
    uint64_t token,
    uint8_t *output,
    size_t capacity);

int32_t narwhal_table_reference_admission_release_v1(uint64_t token);

/* Lifecycle / lease / close-and-drain controls */
int32_t narwhal_table_reference_admission_acquire_lease_v1(uint64_t token);
int32_t narwhal_table_reference_admission_release_lease_v1(uint64_t token);
int32_t narwhal_table_reference_admission_begin_close_v1(void);
int32_t narwhal_table_reference_admission_drain_v1(void);
int32_t narwhal_table_reference_admission_reset_v1(void);
int32_t narwhal_table_reference_admission_cancel_v1(uint64_t expected_epoch);
int32_t narwhal_table_reference_admission_stats_v1(
    uint64_t *epoch,
    uint64_t *active_tokens,
    uint64_t *active_leases,
    uint32_t *state);

/* C++ SDK admission wrappers (defined in table_reference_admission.cpp) */
int32_t narwhal_table_reference_admission_validate_3dm_buffer_v1(
    const uint8_t *buffer,
    size_t len,
    uint32_t flags,
    uint64_t *token);

#ifdef __cplusplus
}

class ONX_Model;
extern "C" int32_t narwhal_table_reference_admission_validate_model_v1(
    const ONX_Model *model,
    uint32_t flags,
    uint64_t *token);
#endif

#endif
