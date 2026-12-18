#ifndef NARWHAL_FRAGMENT_IMPORT_PREFLIGHT_H
#define NARWHAL_FRAGMENT_IMPORT_PREFLIGHT_H
#include <stddef.h>
#include <stdint.h>
/* 3DM fragment import resource/remap preflight ABI v1 (#684, OURS policy).
 *
 * Pure read-only preflight over caller-owned source table/object records and
 * destination layer names. Computes validated layer/material/group used sets,
 * unused named resources, new-layer material carry rules (Unicode case-folded
 * match against destination layers), explicit ByLayer object linetype
 * normalization, original save-name preservation (blank stays blank), and
 * typed diagnostic reasons without activating unsupported tables or mutating
 * any revision or Undo history.
 *
 * Ownership, caller buffer obligations, and lifetime:
 *  - Caller buffer obligations: descriptor checks (null, alignment, span
 *    overflow, and overlap) cannot validate arbitrary dangling pointers or
 *    prevent concurrent modification. Callers MUST ensure `request` and the
 *    entire `request->payload` span remain valid, initialized, unchanged for
 *    the duration of prepare_v1, and that `request->payload` lies within a
 *    single allocation. Callers MUST provide exclusive writable storage for
 *    `token` in prepare_v1 and for `output` in read_v1.
 *  - prepare_v1 borrows `request` and `request->payload` only for the call,
 *    writes a nonzero uint64_t token to `*token` on success, and leaves `*token`
 *    untouched with no stored plan on any failure. Admission bounds: at most
 *    4096 live tokens (5), 64 MiB input payload (5), 256 MiB single serialized
 *    result (5), and 256 MiB total retained bytes across all live plans (5).
 *  - read_v1 copies the immutable little-endian result into `output` ONLY when
 *    `required <= capacity`. Insufficient capacity (including `output == NULL`
 *    with `capacity == 0` for a length query) leaves `output` bytes untouched
 *    and returns the required byte length. Unknown/released token -> -1.
 *  - release_v1 frees the token's plan and refunds its retained byte budget
 *    exactly once; subsequent read_v1 or release_v1 calls report absent
 *    (-1 / 1). Token 0 is never valid.
 *
 * Statuses (prepare_v1 / release_v1):
 *   0  OK
 *   1  ABSENT (unknown, 0, or already-released token)
 *   3  INVALID (null/misaligned/overlapping pointers, ABI version/record_size
 *      mismatch, bad UTF-8, truncated/trailing bytes, nil/duplicate UUID,
 *      unknown flags/kinds, or out-of-order source table indices)
 *   5  LIMIT (count/size overflow, >4096 live plans, >64 MiB input, >256 MiB
 *      single result, or >256 MiB total retained live-plan bytes)
 *   7  PANIC (caught unwind at ABI)
 *   8  POISONED (internal lock poisoned)
 *  15  MISSING_LAYER (admitted object references layer_index outside 0..layers)
 *
 * Every binary input and output record is little-endian and begins with:
 *   { uint32_t abi_version (= 1); uint32_t record_size; uint32_t kind; ... }
 * (except the output header, which begins with { abi_version=1, record_size=88 }).
 *
 * Input payload layout (contiguous records):
 *   InputHeader (104):
 *     0 abi=1, 4 size=104, 8 kind=1, 12 flags=0,
 *     16 layer_count u64, 24 material_count u64, 32 group_count u64,
 *     40 dest_layer_count u64, 48 object_count u64, 56 linetype_table_count u64,
 *     64 instance_def_count u64, 72 render_content_count u64,
 *     80 named_view_count u64, 88 doc_user_text_count u64,
 *     96 embedded_file_count u64.
 *   InputLayer (56 + name_len + full_path_len), kind=2, sequential index:
 *     0 abi, 4 size, 8 kind=2, 12 flags=0, 16 source_index u32,
 *     20 render_material_index i32, 24 linetype_index i32,
 *     28 user_string_count u32, 32 parent_layer_id[16],
 *     48 name_len u32, 52 full_path_len u32, 56 name + full_path (UTF-8).
 *   InputMaterial (32 + name_len + bitmap_len), kind=3, sequential index:
 *     0 abi, 4 size, 8 kind=3, 12 flags=0, 16 source_index u32,
 *     20 name_len u32, 24 bitmap_filename_len u32, 28 reserved=0,
 *     32 name + bitmap_filename (UTF-8).
 *   InputGroup (32 + name_len), kind=4, sequential index:
 *     0 abi, 4 size, 8 kind=4, 12 flags=0, 16 source_index u32,
 *     20 user_string_count u32, 24 name_len u32, 28 reserved=0, 32 name (UTF-8).
 *   InputDestLayer (24 + name_len), kind=5:
 *     0 abi, 4 size, 8 kind=5, 12 flags=0, 16 name_len u32, 20 reserved=0,
 *     24 name (UTF-8).
 *   InputObject (64 + 4*group_count + attrs_name_len + app_name_len + type_name_len), kind=6:
 *     0 abi, 4 size, 8 kind=6, 12 flags (bit0: InstanceReference,
 *     bit1: InstanceDefinitionObject, bit2: MaterialFromObject,
 *     bit3: LinetypeFromObject, bit4: HasAppName, bit5: CarriedPicture),
 *     16 object_id[16], 32 layer_index i32, 36 material_index i32,
 *     40 linetype_index i32, 44 group_count u32, 48 attrs_name_len u32,
 *     52 app_name_len u32, 56 type_name_len u32, 60 reserved=0,
 *     64 group_indices[group_count] i32 + attrs_name + app_name + type_name.
 *   InputNamedEntry (24 + primary_len + secondary_len), kind=7:
 *     0 abi, 4 size, 8 kind=7, 12 table_kind (1=InstanceDef, 2=RenderContent,
 *     3=NamedView, 4=DocUserText, 5=EmbeddedFile), 16 primary_len u32,
 *     20 secondary_len u32 (MUST be 0 for every table_kind except
 *     RenderContent=2; nonzero secondary_len for other kinds -> INVALID),
 *     24 primary + secondary (UTF-8).
 *
 * Output buffer layout (contiguous records):
 *   OutHeader (88):
 *     0 abi=1, 4 size=88, 8 token u64, 16 object_plan_count u64,
 *     24 used_layer_count u64, 32 used_material_count u64,
 *     40 used_group_count u64, 48 unused_layer_count u64,
 *     56 unused_material_count u64, 64 unused_group_count u64,
 *     72 diagnostic_count u64, 80 skipped_block_count u32,
 *     84 definition_member_count u32.
 *   OutObjectPlan (64 + 4*group_count + save_name_len + display_name_len), kind=1:
 *     0 abi, 4 size, 8 kind=1, 12 flags (bit0: HasMaterialKey,
 *     bit1: LinetypeForcedByLayer, bit2: OriginalNameFromAppNames),
 *     16 object_id[16], 32 source_layer_index i32, 36 source_material_index i32,
 *     40 effective_linetype_source u32 (always 0 = ByLayer),
 *     44 effective_linetype_index i32 (always -1),
 *     48 group_count u32, 52 save_name_len u32, 56 display_name_len u32,
 *     60 reserved=0, 64 group_indices[group_count] i32 + save_name + display_name.
 *   OutUsedLayer (32 + name_len), kind=2:
 *     0 abi, 4 size, 8 kind=2, 12 flags (bit0: ExistsInDest, bit1: HasMaterialKey),
 *     16 source_layer_index u32, 20 effective_material_index i32,
 *     24 name_len u32, 28 reserved=0, 32 name (UTF-8).
 *   OutUsedMaterial (24 + name_len), kind=3:
 *     0 abi, 4 size, 8 kind=3, 12 flags=0, 16 source_material_index u32,
 *     20 name_len u32, 24 name (UTF-8).
 *   OutUsedGroup (24 + name_len), kind=4:
 *     0 abi, 4 size, 8 kind=4, 12 flags=0, 16 source_group_index u32,
 *     20 name_len u32, 24 name (UTF-8).
 *   OutUnusedResource (24 + name_len), kind=5:
 *     0 abi, 4 size, 8 kind=5, 12 table_kind (1=Layer, 2=Material, 3=Group),
 *     16 source_index u32, 20 name_len u32, 24 name (UTF-8).
 *   OutDiagnostic (24 + subject_len), kind=6:
 *     0 abi, 4 size, 8 kind=6, 12 reason u32, 16 source_index u32,
 *     20 subject_len u32, 24 subject (UTF-8).
 *
 * Diagnostic reason codes and `source_index` semantics:
 *   1  ObjectLinetypeForcedByLayer      (source_index = input object ordinal; subject = attrs_name)
 *   2  LayerSublayerFlattened           (source_index = source layer index; subject = full_path or name)
 *   3  LayerLinetypeForcedContinuous    (source_index = source layer index; subject = layer name)
 *   4  LayerUserTextDropped             (source_index = source layer index; subject = layer name)
 *   5  GroupUserTextDropped             (source_index = source group index; subject = group name)
 *   6  UnusedLayerNamed                 (source_index = source layer index; subject = layer name)
 *   7  UnusedMaterialNamed              (source_index = source material index; subject = material name)
 *   8  UnusedGroupNamed                 (source_index = source group index; subject = group name)
 *   9  InstanceDefinitionsUnsupported   (source_index = instance definition ordinal; subject = def name)
 *  10  BlockInstanceSkipped             (source_index = input object ordinal; subject = attrs_name)
 *  11  LinetypeTableUnsupported         (source_index = linetype table entry count; subject = empty)
 *  12  UnusedEmbeddedFileNamed          (source_index = embedded file ordinal; subject = basename)
 *  13  RenderContentUnsupported         (source_index = render content ordinal; subject = "kind name")
 *  14  NamedViewUnsupported             (source_index = named view ordinal; subject = view name)
 *  15  DocumentUserTextUnsupported      (source_index = doc user text ordinal; subject = key)
 *  16  InvalidGroupMembershipSkipped    (source_index = invalid group index or UINT32_MAX if < 0; subject = attrs_name)
 *  17  InvalidMaterialReferenceIgnored  (source_index = invalid material index; subject = attrs_name)
 */
#ifdef __cplusplus
extern "C" {
#endif
typedef enum narwhal_fragment_import_preflight_diag_reason_v1 {
  NARWHAL_PREFLIGHT_DIAG_OBJECT_LINETYPE_FORCED_BY_LAYER = 1,
  NARWHAL_PREFLIGHT_DIAG_LAYER_SUBLAYER_FLATTENED = 2,
  NARWHAL_PREFLIGHT_DIAG_LAYER_LINETYPE_FORCED_CONTINUOUS = 3,
  NARWHAL_PREFLIGHT_DIAG_LAYER_USER_TEXT_DROPPED = 4,
  NARWHAL_PREFLIGHT_DIAG_GROUP_USER_TEXT_DROPPED = 5,
  NARWHAL_PREFLIGHT_DIAG_UNUSED_LAYER_NAMED = 6,
  NARWHAL_PREFLIGHT_DIAG_UNUSED_MATERIAL_NAMED = 7,
  NARWHAL_PREFLIGHT_DIAG_UNUSED_GROUP_NAMED = 8,
  NARWHAL_PREFLIGHT_DIAG_INSTANCE_DEFINITIONS_UNSUPPORTED = 9,
  NARWHAL_PREFLIGHT_DIAG_BLOCK_INSTANCE_SKIPPED = 10,
  NARWHAL_PREFLIGHT_DIAG_LINETYPE_TABLE_UNSUPPORTED = 11,
  NARWHAL_PREFLIGHT_DIAG_UNUSED_EMBEDDED_FILE_NAMED = 12,
  NARWHAL_PREFLIGHT_DIAG_RENDER_CONTENT_UNSUPPORTED = 13,
  NARWHAL_PREFLIGHT_DIAG_NAMED_VIEW_UNSUPPORTED = 14,
  NARWHAL_PREFLIGHT_DIAG_DOCUMENT_USER_TEXT_UNSUPPORTED = 15,
  NARWHAL_PREFLIGHT_DIAG_INVALID_GROUP_MEMBERSHIP_SKIPPED = 16,
  NARWHAL_PREFLIGHT_DIAG_INVALID_MATERIAL_REF_IGNORED = 17
} narwhal_fragment_import_preflight_diag_reason_v1_t;

typedef struct narwhal_fragment_import_preflight_prepare_v1 {
  uint32_t abi_version; /* must be 1 */
  uint32_t record_size; /* must be sizeof(this struct) */
  const uint8_t *payload;
  uint64_t payload_len;
  uint64_t flags; /* must be 0 */
} narwhal_fragment_import_preflight_prepare_v1_t;

uint32_t narwhal_fragment_import_preflight_abi(void); /* 1 */
int32_t narwhal_fragment_import_preflight_prepare_v1(
    const narwhal_fragment_import_preflight_prepare_v1_t *request,
    uint64_t *token);
int64_t narwhal_fragment_import_preflight_read_v1(uint64_t token,
                                                  uint8_t *output,
                                                  size_t capacity);
int32_t narwhal_fragment_import_preflight_release_v1(uint64_t token);
#ifdef __cplusplus
}
#endif
#endif
