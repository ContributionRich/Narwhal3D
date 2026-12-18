#ifndef NARWHAL_DXF_EXPORT_PLAN_H
#define NARWHAL_DXF_EXPORT_PLAN_H
#include <stddef.h>
#include <stdint.h>
/* DXF export layer/unit/diagnostic plan ABI v1 (#679, OURS admission/lifetime policy).
 *
 * Builds a deterministic DXF export plan over already classified entity records:
 *   - deterministic first-seen layer table with packed 0x1000000 + 0xRRGGBB colors;
 *   - resolved per-item layer index/name and display true_color (0x000000..0xFFFFFF);
 *   - model unit header ($INSUNITS / $MEASUREMENT) with coord_scale == 1.0 (no
 *     coordinate scaling);
 *   - per-item exact vs approximate/skipped/refused diagnostics carrying 16-byte
 *     UUID, explicit name, and approximation tolerance (0.0 for non-approximate);
 *   - formatted summary or refusal message matching _export_dxf contracts.
 *
 * Curve classification and approximation remain separately owned by the caller /
 * dxf_approx; SDK operations stay in C++ glue.
 *
 * Ownership, lifecycle, and close-and-drain semantics:
 *   - All input structs and pointed-to byte spans are borrowed for the duration of
 *     narwhal_dxf_export_plan_prepare_v1 only, validated before any state mutation,
 *     and copied into the owned plan. No caller or SDK pointer is retained.
 *   - prepare_v1 succeeds with a nonzero uint64_t token written to *token. On any
 *     failure, *token is left untouched and no plan is stored. Bounds: at most
 *     4096 live plans, 1,000,000 items, 64 MiB serialized plan bytes.
 *   - read_v1 uses caller-capacity/query-required-length semantics:
 *       * Returns >= 0: total serialized byte length required.
 *       * Copies into output ONLY when capacity >= required_len (when required_len > 0,
 *         output must be non-null).
 *       * When capacity < required_len (including output == NULL && capacity == 0 as
 *         a length query), output bytes are left byte-for-byte untouched.
 *       * Returns < 0 (negated status code) on error (e.g., -1 absent/closing,
 *         -3 invalid output/capacity span, -7 panic, -8 poisoned).
 *   - release_v1 is the sole release route (no foreign free). Closing a token
 *     marks it closing immediately so new read_v1 acquisitions are rejected (-1).
 *     If one or more read_v1 leases are currently in flight, release_v1 retains
 *     the plan and returns NARWHAL_DXF_PLAN_BUSY (2) — caller must retain/retry
 *     rather than freeing early. Once all active leases drain, release_v1 frees
 *     the plan and returns NARWHAL_DXF_PLAN_OK (0). A second release or unknown/0
 *     token returns NARWHAL_DXF_PLAN_ABSENT (1).
 *
 * Status codes (int32_t):
 *   0  NARWHAL_DXF_PLAN_OK       - success
 *   1  NARWHAL_DXF_PLAN_ABSENT   - unknown, 0, closing, or already-released token
 *   2  NARWHAL_DXF_PLAN_BUSY     - closing with active read lease; retain and retry
 *   3  NARWHAL_DXF_PLAN_INVALID  - null/misaligned/overlapping span, bad abi_version
 *                                  or record_size, bad UTF-8/NUL/newline, bad flags,
 *                                  nil/duplicate UUID, nonfinite/nonpositive tol,
 *                                  invalid color or item fields
 *   5  NARWHAL_DXF_PLAN_LIMIT    - count/byte overflow or admission cap exceeded
 *   7  NARWHAL_DXF_PLAN_PANIC    - Rust panic caught at ABI boundary
 *   8  NARWHAL_DXF_PLAN_POISONED - internal store mutex poisoned
 *
 * Input item kinds:
 *   1  NARWHAL_DXF_ITEM_WRITTEN  - curve entity batch (exact=0|1, entity_count>=1)
 *   2  NARWHAL_DXF_ITEM_SKIPPED  - non-curve object (not written to DXF)
 *   3  NARWHAL_DXF_ITEM_REFUSED  - curve refused by approximation (reason required)
 *
 * Serialized output layout (little-endian). Every record begins with
 * {uint32_t abi_version=1, uint32_t record_size}:
 *   PlanHeader (80 bytes):
 *     0:  uint32_t abi_version (=1)
 *     4:  uint32_t record_size (=80)
 *     8:  uint64_t token
 *     16: int64_t  insunits (0..17)
 *     24: int64_t  measurement (-1 none, 0 imperial, 1 metric)
 *     32: double   coord_scale (=1.0, model units unchanged)
 *     40: double   tolerance
 *     48: uint32_t exportable (1 if total_entities > 0, else 0)
 *     52: uint32_t reserved (=0)
 *     56: uint64_t total_entities
 *     64: uint32_t layer_count
 *     68: uint32_t item_plan_count
 *     72: uint32_t diag_count
 *     76: uint32_t summary_count (=1)
 *   Followed in order by:
 *     layer_count * LayerRecord (kind=1, 24 + layer_name_len):
 *       0: abi_version(=1), 4: record_size, 8: kind(=1), 12: flags(=0),
 *       16: uint32_t layer_color (0x1000000 + 0xRRGGBB),
 *       20: uint32_t layer_name_len, 24: layer_name UTF-8 bytes
 *     item_plan_count * ItemPlanRecord (kind=2, 48 + layer_name_len):
 *       0: abi_version(=1), 4: record_size, 8: kind(=2),
 *       12: uint32_t flags (bit0 = exact), 16: uint8_t uuid[16],
 *       32: uint32_t input_index, 36: uint32_t layer_index,
 *       40: uint32_t true_color (0x000000..0xFFFFFF),
 *       44: uint32_t layer_name_len, 48: layer_name UTF-8 bytes
 *     diag_count * DiagnosticRecord (kind=3, 56 + name_len + reason_len):
 *       0: abi_version(=1), 4: record_size, 8: kind(=3),
 *       12: uint32_t diag_kind (1=EXACT, 2=APPROXIMATE, 3=SKIPPED, 4=REFUSED),
 *       16: uint8_t uuid[16], 32: uint64_t entity_count,
 *       40: double tolerance (export tolerance for APPROXIMATE, else 0.0),
 *       48: uint32_t name_len, 52: uint32_t reason_len,
 *       56: name UTF-8 bytes, then reason UTF-8 bytes
 *     summary_count * SummaryMessageRecord (kind=4, 24 + unit_len + message_len):
 *       0: abi_version(=1), 4: record_size, 8: kind(=4),
 *       12: uint32_t exportable (0|1),
 *       16: uint32_t unit_len, 20: uint32_t message_len,
 *       24: unit_lower UTF-8 bytes, then message UTF-8 bytes
 */
#ifdef __cplusplus
extern "C" {
#endif

enum narwhal_dxf_export_plan_status {
    NARWHAL_DXF_PLAN_OK = 0,
    NARWHAL_DXF_PLAN_ABSENT = 1,
    NARWHAL_DXF_PLAN_BUSY = 2,
    NARWHAL_DXF_PLAN_INVALID = 3,
    NARWHAL_DXF_PLAN_LIMIT = 5,
    NARWHAL_DXF_PLAN_PANIC = 7,
    NARWHAL_DXF_PLAN_POISONED = 8
};

enum narwhal_dxf_export_item_kind {
    NARWHAL_DXF_ITEM_WRITTEN = 1,
    NARWHAL_DXF_ITEM_SKIPPED = 2,
    NARWHAL_DXF_ITEM_REFUSED = 3
};

enum narwhal_dxf_export_diag_kind {
    NARWHAL_DXF_DIAG_EXACT = 1,
    NARWHAL_DXF_DIAG_APPROXIMATE = 2,
    NARWHAL_DXF_DIAG_SKIPPED = 3,
    NARWHAL_DXF_DIAG_REFUSED = 4
};

enum narwhal_dxf_export_record_kind {
    NARWHAL_DXF_REC_LAYER = 1,
    NARWHAL_DXF_REC_ITEM_PLAN = 2,
    NARWHAL_DXF_REC_DIAGNOSTIC = 3,
    NARWHAL_DXF_REC_SUMMARY = 4
};

typedef struct narwhal_dxf_export_item_v1 {
    uint32_t abi_version;   /* must be 1 */
    uint32_t record_size;   /* must be sizeof(narwhal_dxf_export_item_v1_t) == 120 */
    uint8_t uuid[16];       /* non-nil, unique within request */
    uint32_t kind;          /* narwhal_dxf_export_item_kind */
    uint32_t exact;         /* WRITTEN: 0|1; SKIPPED/REFUSED: 0 */
    uint64_t entity_count;  /* WRITTEN: >= 1; SKIPPED/REFUSED: 0 */
    const uint8_t *name;
    uint64_t name_len;
    const uint8_t *layer;
    uint64_t layer_len;
    uint8_t layer_rgb[4];   /* [r, g, b, pad(=0)] */
    uint32_t reserved;      /* must be 0 */
    double display_rgb[3];  /* finite in [0.0, 1.0] */
    const uint8_t *reason;  /* REFUSED: required non-empty UTF-8; else len==0 */
    uint64_t reason_len;
} narwhal_dxf_export_item_v1_t;

typedef struct narwhal_dxf_export_plan_prepare_v1 {
    uint32_t abi_version;   /* must be 1 */
    uint32_t record_size;   /* must be sizeof(narwhal_dxf_export_plan_prepare_v1_t) == 80 */
    const narwhal_dxf_export_item_v1_t *items;
    uint64_t item_count;
    uint64_t items_byte_len; /* must equal item_count * sizeof(narwhal_dxf_export_item_v1_t) */
    const uint8_t *unit;
    uint64_t unit_len;
    uint8_t unit_mode;      /* 0 = legacy default, 1 = explicit unit name */
    uint8_t reserved[7];    /* must be zero */
    double tolerance;       /* finite > 0.0 */
    const uint8_t *path;
    uint64_t path_len;
} narwhal_dxf_export_plan_prepare_v1_t;

int32_t narwhal_dxf_export_plan_prepare_v1(
    const narwhal_dxf_export_plan_prepare_v1_t *request,
    uint64_t *token);

int64_t narwhal_dxf_export_plan_read_v1(
    uint64_t token,
    uint8_t *output,
    size_t capacity);

int32_t narwhal_dxf_export_plan_release_v1(uint64_t token);

#ifdef __cplusplus
}
#endif
#endif
