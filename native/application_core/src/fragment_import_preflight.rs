//! 3DM fragment import resource/remap preflight (#684, OURS policy).
//!
//! Pure read-only preflight over caller-owned source table/object records and
//! destination layer names. Computes used layers/materials/groups, unused
//! named resources, new-layer render-material carry policy (case-insensitive
//! match against existing destination layers), explicit ByLayer object
//! linetype normalization, original save-name preservation (blank stays blank),
//! and typed diagnostic reasons without activating unsupported tables or
//! mutating any revision or Undo history.

use crate::master_store;
use std::{
    borrow::Cow,
    collections::{BTreeSet, HashMap, HashSet},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Mutex, OnceLock},
};

pub const ABI_VERSION: u32 = 1;
pub const MISSING_LAYER: i32 = 15;

// Input record kinds & fixed sizes.
pub const INPUT_KIND_HEADER: u32 = 1;
pub const INPUT_KIND_LAYER: u32 = 2;
pub const INPUT_KIND_MATERIAL: u32 = 3;
pub const INPUT_KIND_GROUP: u32 = 4;
pub const INPUT_KIND_DEST_LAYER: u32 = 5;
pub const INPUT_KIND_OBJECT: u32 = 6;
pub const INPUT_KIND_NAMED_ENTRY: u32 = 7;

pub const INPUT_HEADER_SIZE: usize = 104;
pub const INPUT_LAYER_PREFIX_SIZE: usize = 56;
pub const INPUT_MATERIAL_PREFIX_SIZE: usize = 32;
pub const INPUT_GROUP_PREFIX_SIZE: usize = 32;
pub const INPUT_DEST_LAYER_PREFIX_SIZE: usize = 24;
pub const INPUT_OBJECT_PREFIX_SIZE: usize = 64;
pub const INPUT_NAMED_ENTRY_PREFIX_SIZE: usize = 24;

// Input object flags.
pub const OBJ_FLAG_INSTANCE_REFERENCE: u32 = 1 << 0;
pub const OBJ_FLAG_INSTANCE_DEFINITION_MEMBER: u32 = 1 << 1;
pub const OBJ_FLAG_MATERIAL_FROM_OBJECT: u32 = 1 << 2;
pub const OBJ_FLAG_LINETYPE_FROM_OBJECT: u32 = 1 << 3;
pub const OBJ_FLAG_HAS_APP_NAME: u32 = 1 << 4;
pub const OBJ_FLAG_CARRIED_PICTURE: u32 = 1 << 5;
const OBJ_FLAGS_KNOWN: u32 = 0x3F;

// Input named entry table_kind.
pub const NAMED_KIND_INSTANCE_DEF: u32 = 1;
pub const NAMED_KIND_RENDER_CONTENT: u32 = 2;
pub const NAMED_KIND_NAMED_VIEW: u32 = 3;
pub const NAMED_KIND_DOC_USER_TEXT: u32 = 4;
pub const NAMED_KIND_EMBEDDED_FILE: u32 = 5;

// Output record kinds & fixed sizes.
pub const OUT_HEADER_SIZE: usize = 88;
pub const OUT_KIND_OBJECT_PLAN: u32 = 1;
pub const OUT_KIND_USED_LAYER: u32 = 2;
pub const OUT_KIND_USED_MATERIAL: u32 = 3;
pub const OUT_KIND_USED_GROUP: u32 = 4;
pub const OUT_KIND_UNUSED_RESOURCE: u32 = 5;
pub const OUT_KIND_DIAGNOSTIC: u32 = 6;

pub const OUT_OBJECT_PLAN_PREFIX_SIZE: usize = 64;
pub const OUT_USED_LAYER_PREFIX_SIZE: usize = 32;
pub const OUT_USED_MATERIAL_PREFIX_SIZE: usize = 24;
pub const OUT_USED_GROUP_PREFIX_SIZE: usize = 24;
pub const OUT_UNUSED_RESOURCE_PREFIX_SIZE: usize = 24;
pub const OUT_DIAGNOSTIC_PREFIX_SIZE: usize = 24;

// Output object flags.
pub const OUT_OBJ_HAS_MATERIAL_KEY: u32 = 1 << 0;
pub const OUT_OBJ_LINETYPE_FORCED_BY_LAYER: u32 = 1 << 1;
pub const OUT_OBJ_ORIGINAL_NAME_FROM_APP_NAMES: u32 = 1 << 2;

// Output layer flags.
pub const OUT_LAYER_EXISTS_IN_DEST: u32 = 1 << 0;
pub const OUT_LAYER_HAS_MATERIAL_KEY: u32 = 1 << 1;

// Output unused resource table kinds.
pub const TABLE_KIND_LAYER: u32 = 1;
pub const TABLE_KIND_MATERIAL: u32 = 2;
pub const TABLE_KIND_GROUP: u32 = 3;

// Output linetype policy constants (explicit ByLayer).
pub const LINETYPE_SOURCE_BY_LAYER: u32 = 0;
pub const LINETYPE_INDEX_BY_LAYER: i32 = -1;

// Typed diagnostic reasons.
pub const DIAG_OBJECT_LINETYPE_FORCED_BY_LAYER: u32 = 1;
pub const DIAG_LAYER_SUBLAYER_FLATTENED: u32 = 2;
pub const DIAG_LAYER_LINETYPE_FORCED_CONTINUOUS: u32 = 3;
pub const DIAG_LAYER_USER_TEXT_DROPPED: u32 = 4;
pub const DIAG_GROUP_USER_TEXT_DROPPED: u32 = 5;
pub const DIAG_UNUSED_LAYER_NAMED: u32 = 6;
pub const DIAG_UNUSED_MATERIAL_NAMED: u32 = 7;
pub const DIAG_UNUSED_GROUP_NAMED: u32 = 8;
pub const DIAG_INSTANCE_DEFINITIONS_UNSUPPORTED: u32 = 9;
pub const DIAG_BLOCK_INSTANCE_SKIPPED: u32 = 10;
pub const DIAG_LINETYPE_TABLE_UNSUPPORTED: u32 = 11;
pub const DIAG_UNUSED_EMBEDDED_FILE_NAMED: u32 = 12;
pub const DIAG_RENDER_CONTENT_UNSUPPORTED: u32 = 13;
pub const DIAG_NAMED_VIEW_UNSUPPORTED: u32 = 14;
pub const DIAG_DOCUMENT_USER_TEXT_UNSUPPORTED: u32 = 15;
pub const DIAG_INVALID_GROUP_MEMBERSHIP_SKIPPED: u32 = 16;
pub const DIAG_INVALID_MATERIAL_REF_IGNORED: u32 = 17;

// OURS: admission bounds for this preflight API only.
const MAX_PLANS: usize = 4096;
const MAX_TOTAL_PLAN_BYTES: usize = 256 * 1024 * 1024;
const MAX_PAYLOAD_BYTES: u64 = 64 * 1024 * 1024;
const MAX_OUTPUT_BYTES: u64 = 256 * 1024 * 1024;
const MAX_TABLE_ENTRIES: u64 = 1_000_000;
const MAX_OBJECT_GROUPS: u32 = 65_536;

#[repr(C)]
pub struct FragmentImportPreflightPrepareV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub payload: *const u8,
    pub payload_len: u64,
    pub flags: u64,
}

// SAFETY: plain C descriptor; raw pointer is borrowed strictly within `prepare_v1`.
unsafe impl Send for FragmentImportPreflightPrepareV1 {}
unsafe impl Sync for FragmentImportPreflightPrepareV1 {}

const PREPARE_SIZE: u32 = std::mem::size_of::<FragmentImportPreflightPrepareV1>() as u32;

struct PreparedPlan {
    bytes: Arc<[u8]>,
}

struct PlanStore {
    next_token: u64,
    total_bytes: usize,
    plans: HashMap<u64, PreparedPlan>,
}

static PLANS: OnceLock<Mutex<PlanStore>> = OnceLock::new();

fn plans() -> Result<std::sync::MutexGuard<'static, PlanStore>, i32> {
    PLANS
        .get_or_init(|| {
            Mutex::new(PlanStore {
                next_token: 1,
                total_bytes: 0,
                plans: HashMap::new(),
            })
        })
        .lock()
        .map_err(|_| master_store::POISONED)
}

fn span_is_valid<T>(pointer: *const T, count: usize) -> bool {
    if count == 0 {
        return true;
    }
    if pointer.is_null() || !(pointer as usize).is_multiple_of(std::mem::align_of::<T>()) {
        return false;
    }
    let Some(bytes) = count.checked_mul(std::mem::size_of::<T>()) else {
        return false;
    };
    bytes <= isize::MAX as usize && (pointer as usize).checked_add(bytes).is_some()
}

fn ranges_overlap(first: usize, first_len: usize, second: usize, second_len: usize) -> bool {
    first_len != 0
        && second_len != 0
        && first < second.saturating_add(second_len)
        && second < first.saturating_add(first_len)
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.pos)
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], i32> {
        let end = self.pos.checked_add(len).ok_or(master_store::INVALID)?;
        let slice = self.bytes.get(self.pos..end).ok_or(master_store::INVALID)?;
        self.pos = end;
        Ok(slice)
    }

    fn u32(&mut self) -> Result<u32, i32> {
        let b = self.take(4)?;
        let arr: [u8; 4] = b.try_into().map_err(|_| master_store::INVALID)?;
        Ok(u32::from_le_bytes(arr))
    }

    fn i32(&mut self) -> Result<i32, i32> {
        let b = self.take(4)?;
        let arr: [u8; 4] = b.try_into().map_err(|_| master_store::INVALID)?;
        Ok(i32::from_le_bytes(arr))
    }

    fn u64(&mut self) -> Result<u64, i32> {
        let b = self.take(8)?;
        let arr: [u8; 8] = b.try_into().map_err(|_| master_store::INVALID)?;
        Ok(u64::from_le_bytes(arr))
    }

    fn uuid(&mut self) -> Result<[u8; 16], i32> {
        let b = self.take(16)?;
        b.try_into().map_err(|_| master_store::INVALID)
    }

    fn utf8(&mut self, len: u32) -> Result<&'a str, i32> {
        let slice = self.take(len as usize)?;
        std::str::from_utf8(slice).map_err(|_| master_store::INVALID)
    }
}

fn read_record_prefix<'a>(
    reader: &mut Reader<'a>,
    expected_kind: u32,
) -> Result<(usize, u32), i32> {
    let start = reader.pos;
    let abi = reader.u32()?;
    let size = reader.u32()? as usize;
    let kind = reader.u32()?;
    let flags = reader.u32()?;
    if abi != ABI_VERSION || kind != expected_kind || size < 16 {
        return Err(master_store::INVALID);
    }
    if start
        .checked_add(size)
        .is_none_or(|end| end > reader.bytes.len())
    {
        return Err(master_store::INVALID);
    }
    Ok((start + size, flags))
}

struct InputHeader {
    layer_count: usize,
    material_count: usize,
    group_count: usize,
    dest_layer_count: usize,
    object_count: usize,
    linetype_table_count: u64,
    instance_def_count: usize,
    render_content_count: usize,
    named_view_count: usize,
    doc_user_text_count: usize,
    embedded_file_count: usize,
}

fn checked_table_count(v: u64) -> Result<usize, i32> {
    if v > MAX_TABLE_ENTRIES {
        return Err(master_store::LIMIT);
    }
    usize::try_from(v).map_err(|_| master_store::LIMIT)
}

fn parse_header(reader: &mut Reader<'_>) -> Result<InputHeader, i32> {
    let (end, flags) = read_record_prefix(reader, INPUT_KIND_HEADER)?;
    if flags != 0 || end - (reader.pos - 16) != INPUT_HEADER_SIZE {
        return Err(master_store::INVALID);
    }
    let layer_count = checked_table_count(reader.u64()?)?;
    let material_count = checked_table_count(reader.u64()?)?;
    let group_count = checked_table_count(reader.u64()?)?;
    let dest_layer_count = checked_table_count(reader.u64()?)?;
    let object_count = checked_table_count(reader.u64()?)?;
    let linetype_table_count = reader.u64()?;
    if linetype_table_count > MAX_TABLE_ENTRIES {
        return Err(master_store::LIMIT);
    }
    let instance_def_count = checked_table_count(reader.u64()?)?;
    let render_content_count = checked_table_count(reader.u64()?)?;
    let named_view_count = checked_table_count(reader.u64()?)?;
    let doc_user_text_count = checked_table_count(reader.u64()?)?;
    let embedded_file_count = checked_table_count(reader.u64()?)?;
    if reader.pos != end {
        return Err(master_store::INVALID);
    }
    Ok(InputHeader {
        layer_count,
        material_count,
        group_count,
        dest_layer_count,
        object_count,
        linetype_table_count,
        instance_def_count,
        render_content_count,
        named_view_count,
        doc_user_text_count,
        embedded_file_count,
    })
}

struct SourceLayer<'a> {
    render_material_index: i32,
    linetype_index: i32,
    user_string_count: u32,
    parent_layer_id: [u8; 16],
    name: &'a str,
    full_path: &'a str,
}

struct SourceMaterial<'a> {
    name: &'a str,
    bitmap_filename: &'a str,
}

struct SourceGroup<'a> {
    user_string_count: u32,
    name: &'a str,
}

struct SourceObject<'a> {
    flags: u32,
    object_id: [u8; 16],
    layer_index: i32,
    material_index: i32,
    linetype_index: i32,
    group_indices: Vec<i32>,
    attrs_name: &'a str,
    app_name: &'a str,
    type_name: &'a str,
}

struct NamedEntry<'a> {
    table_kind: u32,
    primary: &'a str,
    secondary: &'a str,
}

// Full Unicode CaseFolding (C + F) deltas relative to `char::to_lowercase()`,
// matching Python `str.casefold()` (e.g. 'Σ' / 'ς' -> 'σ', 'ß' / 'ẞ' -> "ss").
const CASEFOLD_EXCEPTIONS: &[(u32, &str)] = &[
    (0x00B5, "\u{3BC}"),
    (0x00DF, "\u{73}\u{73}"),
    (0x0149, "\u{2BC}\u{6E}"),
    (0x017F, "\u{73}"),
    (0x01F0, "\u{6A}\u{30C}"),
    (0x0345, "\u{3B9}"),
    (0x0390, "\u{3B9}\u{308}\u{301}"),
    (0x03B0, "\u{3C5}\u{308}\u{301}"),
    (0x03C2, "\u{3C3}"),
    (0x03D0, "\u{3B2}"),
    (0x03D1, "\u{3B8}"),
    (0x03D5, "\u{3C6}"),
    (0x03D6, "\u{3C0}"),
    (0x03F0, "\u{3BA}"),
    (0x03F1, "\u{3C1}"),
    (0x03F5, "\u{3B5}"),
    (0x0587, "\u{565}\u{582}"),
    (0x1C80, "\u{432}"),
    (0x1C81, "\u{434}"),
    (0x1C82, "\u{43E}"),
    (0x1C83, "\u{441}"),
    (0x1C84, "\u{442}"),
    (0x1C85, "\u{442}"),
    (0x1C86, "\u{44A}"),
    (0x1C87, "\u{463}"),
    (0x1C88, "\u{A64B}"),
    (0x1E96, "\u{68}\u{331}"),
    (0x1E97, "\u{74}\u{308}"),
    (0x1E98, "\u{77}\u{30A}"),
    (0x1E99, "\u{79}\u{30A}"),
    (0x1E9A, "\u{61}\u{2BE}"),
    (0x1E9B, "\u{1E61}"),
    (0x1E9E, "\u{73}\u{73}"),
    (0x1F50, "\u{3C5}\u{313}"),
    (0x1F52, "\u{3C5}\u{313}\u{300}"),
    (0x1F54, "\u{3C5}\u{313}\u{301}"),
    (0x1F56, "\u{3C5}\u{313}\u{342}"),
    (0x1F80, "\u{1F00}\u{3B9}"),
    (0x1F81, "\u{1F01}\u{3B9}"),
    (0x1F82, "\u{1F02}\u{3B9}"),
    (0x1F83, "\u{1F03}\u{3B9}"),
    (0x1F84, "\u{1F04}\u{3B9}"),
    (0x1F85, "\u{1F05}\u{3B9}"),
    (0x1F86, "\u{1F06}\u{3B9}"),
    (0x1F87, "\u{1F07}\u{3B9}"),
    (0x1F88, "\u{1F00}\u{3B9}"),
    (0x1F89, "\u{1F01}\u{3B9}"),
    (0x1F8A, "\u{1F02}\u{3B9}"),
    (0x1F8B, "\u{1F03}\u{3B9}"),
    (0x1F8C, "\u{1F04}\u{3B9}"),
    (0x1F8D, "\u{1F05}\u{3B9}"),
    (0x1F8E, "\u{1F06}\u{3B9}"),
    (0x1F8F, "\u{1F07}\u{3B9}"),
    (0x1F90, "\u{1F20}\u{3B9}"),
    (0x1F91, "\u{1F21}\u{3B9}"),
    (0x1F92, "\u{1F22}\u{3B9}"),
    (0x1F93, "\u{1F23}\u{3B9}"),
    (0x1F94, "\u{1F24}\u{3B9}"),
    (0x1F95, "\u{1F25}\u{3B9}"),
    (0x1F96, "\u{1F26}\u{3B9}"),
    (0x1F97, "\u{1F27}\u{3B9}"),
    (0x1F98, "\u{1F20}\u{3B9}"),
    (0x1F99, "\u{1F21}\u{3B9}"),
    (0x1F9A, "\u{1F22}\u{3B9}"),
    (0x1F9B, "\u{1F23}\u{3B9}"),
    (0x1F9C, "\u{1F24}\u{3B9}"),
    (0x1F9D, "\u{1F25}\u{3B9}"),
    (0x1F9E, "\u{1F26}\u{3B9}"),
    (0x1F9F, "\u{1F27}\u{3B9}"),
    (0x1FA0, "\u{1F60}\u{3B9}"),
    (0x1FA1, "\u{1F61}\u{3B9}"),
    (0x1FA2, "\u{1F62}\u{3B9}"),
    (0x1FA3, "\u{1F63}\u{3B9}"),
    (0x1FA4, "\u{1F64}\u{3B9}"),
    (0x1FA5, "\u{1F65}\u{3B9}"),
    (0x1FA6, "\u{1F66}\u{3B9}"),
    (0x1FA7, "\u{1F67}\u{3B9}"),
    (0x1FA8, "\u{1F60}\u{3B9}"),
    (0x1FA9, "\u{1F61}\u{3B9}"),
    (0x1FAA, "\u{1F62}\u{3B9}"),
    (0x1FAB, "\u{1F63}\u{3B9}"),
    (0x1FAC, "\u{1F64}\u{3B9}"),
    (0x1FAD, "\u{1F65}\u{3B9}"),
    (0x1FAE, "\u{1F66}\u{3B9}"),
    (0x1FAF, "\u{1F67}\u{3B9}"),
    (0x1FB2, "\u{1F70}\u{3B9}"),
    (0x1FB3, "\u{3B1}\u{3B9}"),
    (0x1FB4, "\u{3AC}\u{3B9}"),
    (0x1FB6, "\u{3B1}\u{342}"),
    (0x1FB7, "\u{3B1}\u{342}\u{3B9}"),
    (0x1FBC, "\u{3B1}\u{3B9}"),
    (0x1FBE, "\u{3B9}"),
    (0x1FC2, "\u{1F74}\u{3B9}"),
    (0x1FC3, "\u{3B7}\u{3B9}"),
    (0x1FC4, "\u{3AE}\u{3B9}"),
    (0x1FC6, "\u{3B7}\u{342}"),
    (0x1FC7, "\u{3B7}\u{342}\u{3B9}"),
    (0x1FCC, "\u{3B7}\u{3B9}"),
    (0x1FD2, "\u{3B9}\u{308}\u{300}"),
    (0x1FD3, "\u{3B9}\u{308}\u{301}"),
    (0x1FD6, "\u{3B9}\u{342}"),
    (0x1FD7, "\u{3B9}\u{308}\u{342}"),
    (0x1FE2, "\u{3C5}\u{308}\u{300}"),
    (0x1FE3, "\u{3C5}\u{308}\u{301}"),
    (0x1FE4, "\u{3C1}\u{313}"),
    (0x1FE6, "\u{3C5}\u{342}"),
    (0x1FE7, "\u{3C5}\u{308}\u{342}"),
    (0x1FF2, "\u{1F7C}\u{3B9}"),
    (0x1FF3, "\u{3C9}\u{3B9}"),
    (0x1FF4, "\u{3CE}\u{3B9}"),
    (0x1FF6, "\u{3C9}\u{342}"),
    (0x1FF7, "\u{3C9}\u{342}\u{3B9}"),
    (0x1FFC, "\u{3C9}\u{3B9}"),
    (0xFB00, "\u{66}\u{66}"),
    (0xFB01, "\u{66}\u{69}"),
    (0xFB02, "\u{66}\u{6C}"),
    (0xFB03, "\u{66}\u{66}\u{69}"),
    (0xFB04, "\u{66}\u{66}\u{6C}"),
    (0xFB05, "\u{73}\u{74}"),
    (0xFB06, "\u{73}\u{74}"),
    (0xFB13, "\u{574}\u{576}"),
    (0xFB14, "\u{574}\u{565}"),
    (0xFB15, "\u{574}\u{56B}"),
    (0xFB16, "\u{57E}\u{576}"),
    (0xFB17, "\u{574}\u{56D}"),
];

fn fold_case(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        let cp = ch as u32;
        if (0x13A0..=0x13F5).contains(&cp) {
            out.push(ch);
        } else if (0x13F8..=0x13FD).contains(&cp) {
            if let Some(folded) = char::from_u32(cp - 8) {
                out.push(folded);
            }
        } else if (0xAB70..=0xABBF).contains(&cp) {
            if let Some(folded) = char::from_u32(cp - 0x97D0) {
                out.push(folded);
            }
        } else if let Ok(idx) = CASEFOLD_EXCEPTIONS.binary_search_by_key(&cp, |(code, _)| *code)
            && let Some((_, folded)) = CASEFOLD_EXCEPTIONS.get(idx)
        {
            out.push_str(folded);
        } else {
            for lower in ch.to_lowercase() {
                out.push(lower);
            }
        }
    }
    out
}

fn basename(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

fn parse_layers<'a>(reader: &mut Reader<'a>, count: usize) -> Result<Vec<SourceLayer<'a>>, i32> {
    let mut layers = Vec::with_capacity(count.min(4096));
    for expected_index in 0..count {
        let start = reader.pos;
        let (end, flags) = read_record_prefix(reader, INPUT_KIND_LAYER)?;
        if flags != 0 || end - start < INPUT_LAYER_PREFIX_SIZE {
            return Err(master_store::INVALID);
        }
        let source_index = reader.u32()? as usize;
        if source_index != expected_index {
            return Err(master_store::INVALID);
        }
        let render_material_index = reader.i32()?;
        let linetype_index = reader.i32()?;
        let user_string_count = reader.u32()?;
        let parent_layer_id = reader.uuid()?;
        let name_len = reader.u32()?;
        let full_path_len = reader.u32()?;
        let expected_end = start
            .checked_add(INPUT_LAYER_PREFIX_SIZE)
            .and_then(|n| n.checked_add(name_len as usize))
            .and_then(|n| n.checked_add(full_path_len as usize))
            .ok_or(master_store::INVALID)?;
        if expected_end != end {
            return Err(master_store::INVALID);
        }
        let name = reader.utf8(name_len)?;
        let full_path = reader.utf8(full_path_len)?;
        layers.push(SourceLayer {
            render_material_index,
            linetype_index,
            user_string_count,
            parent_layer_id,
            name,
            full_path,
        });
    }
    Ok(layers)
}

fn parse_materials<'a>(
    reader: &mut Reader<'a>,
    count: usize,
) -> Result<Vec<SourceMaterial<'a>>, i32> {
    let mut materials = Vec::with_capacity(count.min(4096));
    for expected_index in 0..count {
        let start = reader.pos;
        let (end, flags) = read_record_prefix(reader, INPUT_KIND_MATERIAL)?;
        if flags != 0 || end - start < INPUT_MATERIAL_PREFIX_SIZE {
            return Err(master_store::INVALID);
        }
        let source_index = reader.u32()? as usize;
        if source_index != expected_index {
            return Err(master_store::INVALID);
        }
        let name_len = reader.u32()?;
        let bitmap_len = reader.u32()?;
        let reserved = reader.u32()?;
        if reserved != 0 {
            return Err(master_store::INVALID);
        }
        let expected_end = start
            .checked_add(INPUT_MATERIAL_PREFIX_SIZE)
            .and_then(|n| n.checked_add(name_len as usize))
            .and_then(|n| n.checked_add(bitmap_len as usize))
            .ok_or(master_store::INVALID)?;
        if expected_end != end {
            return Err(master_store::INVALID);
        }
        let name = reader.utf8(name_len)?;
        let bitmap_filename = reader.utf8(bitmap_len)?;
        materials.push(SourceMaterial {
            name,
            bitmap_filename,
        });
    }
    Ok(materials)
}

fn parse_groups<'a>(reader: &mut Reader<'a>, count: usize) -> Result<Vec<SourceGroup<'a>>, i32> {
    let mut groups = Vec::with_capacity(count.min(4096));
    for expected_index in 0..count {
        let start = reader.pos;
        let (end, flags) = read_record_prefix(reader, INPUT_KIND_GROUP)?;
        if flags != 0 || end - start < INPUT_GROUP_PREFIX_SIZE {
            return Err(master_store::INVALID);
        }
        let source_index = reader.u32()? as usize;
        if source_index != expected_index {
            return Err(master_store::INVALID);
        }
        let user_string_count = reader.u32()?;
        let name_len = reader.u32()?;
        let reserved = reader.u32()?;
        if reserved != 0 {
            return Err(master_store::INVALID);
        }
        let expected_end = start
            .checked_add(INPUT_GROUP_PREFIX_SIZE)
            .and_then(|n| n.checked_add(name_len as usize))
            .ok_or(master_store::INVALID)?;
        if expected_end != end {
            return Err(master_store::INVALID);
        }
        let name = reader.utf8(name_len)?;
        groups.push(SourceGroup {
            user_string_count,
            name,
        });
    }
    Ok(groups)
}

fn parse_dest_layers(reader: &mut Reader<'_>, count: usize) -> Result<HashSet<String>, i32> {
    let mut existing = HashSet::with_capacity(count.min(4096));
    for _ in 0..count {
        let start = reader.pos;
        let (end, flags) = read_record_prefix(reader, INPUT_KIND_DEST_LAYER)?;
        if flags != 0 || end - start < INPUT_DEST_LAYER_PREFIX_SIZE {
            return Err(master_store::INVALID);
        }
        let name_len = reader.u32()?;
        let reserved = reader.u32()?;
        if reserved != 0 {
            return Err(master_store::INVALID);
        }
        let expected_end = start
            .checked_add(INPUT_DEST_LAYER_PREFIX_SIZE)
            .and_then(|n| n.checked_add(name_len as usize))
            .ok_or(master_store::INVALID)?;
        if expected_end != end {
            return Err(master_store::INVALID);
        }
        let name = reader.utf8(name_len)?;
        existing.insert(fold_case(name));
    }
    Ok(existing)
}

fn parse_objects<'a>(reader: &mut Reader<'a>, count: usize) -> Result<Vec<SourceObject<'a>>, i32> {
    let mut objects = Vec::with_capacity(count.min(4096));
    let mut seen_ids = HashSet::with_capacity(count.min(4096));
    for _ in 0..count {
        let start = reader.pos;
        let (end, flags) = read_record_prefix(reader, INPUT_KIND_OBJECT)?;
        if (flags & !OBJ_FLAGS_KNOWN) != 0 || end - start < INPUT_OBJECT_PREFIX_SIZE {
            return Err(master_store::INVALID);
        }
        let object_id = reader.uuid()?;
        if object_id == [0; 16] || !seen_ids.insert(object_id) {
            return Err(master_store::INVALID);
        }
        let layer_index = reader.i32()?;
        let material_index = reader.i32()?;
        let linetype_index = reader.i32()?;
        let group_count = reader.u32()?;
        if group_count > MAX_OBJECT_GROUPS {
            return Err(master_store::LIMIT);
        }
        let attrs_name_len = reader.u32()?;
        let app_name_len = reader.u32()?;
        let type_name_len = reader.u32()?;
        let reserved = reader.u32()?;
        if reserved != 0 {
            return Err(master_store::INVALID);
        }
        if (flags & OBJ_FLAG_HAS_APP_NAME) == 0 && app_name_len != 0 {
            return Err(master_store::INVALID);
        }
        let group_bytes = (group_count as usize)
            .checked_mul(4)
            .ok_or(master_store::LIMIT)?;
        let expected_end = start
            .checked_add(INPUT_OBJECT_PREFIX_SIZE)
            .and_then(|n| n.checked_add(group_bytes))
            .and_then(|n| n.checked_add(attrs_name_len as usize))
            .and_then(|n| n.checked_add(app_name_len as usize))
            .and_then(|n| n.checked_add(type_name_len as usize))
            .ok_or(master_store::INVALID)?;
        if expected_end != end {
            return Err(master_store::INVALID);
        }
        let mut group_indices = Vec::with_capacity((group_count as usize).min(64));
        for _ in 0..group_count {
            group_indices.push(reader.i32()?);
        }
        let attrs_name = reader.utf8(attrs_name_len)?;
        let app_name = reader.utf8(app_name_len)?;
        let type_name = reader.utf8(type_name_len)?;
        objects.push(SourceObject {
            flags,
            object_id,
            layer_index,
            material_index,
            linetype_index,
            group_indices,
            attrs_name,
            app_name,
            type_name,
        });
    }
    Ok(objects)
}

fn parse_named_entries<'a>(
    reader: &mut Reader<'a>,
    header: &InputHeader,
) -> Result<Vec<NamedEntry<'a>>, i32> {
    let total = header
        .instance_def_count
        .checked_add(header.render_content_count)
        .and_then(|n| n.checked_add(header.named_view_count))
        .and_then(|n| n.checked_add(header.doc_user_text_count))
        .and_then(|n| n.checked_add(header.embedded_file_count))
        .ok_or(master_store::LIMIT)?;
    if total as u64 > MAX_TABLE_ENTRIES {
        return Err(master_store::LIMIT);
    }
    let mut entries = Vec::with_capacity(total.min(4096));
    let mut counts = [0usize; 5];
    for _ in 0..total {
        let start = reader.pos;
        let (end, table_kind) = read_record_prefix(reader, INPUT_KIND_NAMED_ENTRY)?;
        if end - start < INPUT_NAMED_ENTRY_PREFIX_SIZE {
            return Err(master_store::INVALID);
        }
        let slot = usize::try_from(table_kind.wrapping_sub(1)).ok();
        let Some(slot_ref) = slot.and_then(|idx| counts.get_mut(idx)) else {
            return Err(master_store::INVALID);
        };
        *slot_ref += 1;
        let primary_len = reader.u32()?;
        let secondary_len = reader.u32()?;
        if table_kind != NAMED_KIND_RENDER_CONTENT && secondary_len != 0 {
            return Err(master_store::INVALID);
        }
        let expected_end = start
            .checked_add(INPUT_NAMED_ENTRY_PREFIX_SIZE)
            .and_then(|n| n.checked_add(primary_len as usize))
            .and_then(|n| n.checked_add(secondary_len as usize))
            .ok_or(master_store::INVALID)?;
        if expected_end != end {
            return Err(master_store::INVALID);
        }
        let primary = reader.utf8(primary_len)?;
        let secondary = reader.utf8(secondary_len)?;
        entries.push(NamedEntry {
            table_kind,
            primary,
            secondary,
        });
    }
    if counts
        != [
            header.instance_def_count,
            header.render_content_count,
            header.named_view_count,
            header.doc_user_text_count,
            header.embedded_file_count,
        ]
    {
        return Err(master_store::INVALID);
    }
    Ok(entries)
}

struct ObjectPlan<'a> {
    flags: u32,
    object_id: [u8; 16],
    source_layer_index: i32,
    source_material_index: i32,
    group_indices: Vec<i32>,
    save_name: &'a str,
    display_name: &'a str,
}

struct UsedLayerPlan<'a> {
    flags: u32,
    source_layer_index: u32,
    effective_material_index: i32,
    name: &'a str,
}

struct UnusedResource<'a> {
    table_kind: u32,
    source_index: u32,
    name: &'a str,
}

struct Diagnostic<'a> {
    reason: u32,
    source_index: u32,
    subject: Cow<'a, str>,
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_i32(out: &mut Vec<u8>, value: i32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn check_out_len(out_len: usize, extra: usize) -> Result<usize, i32> {
    let next = out_len.checked_add(extra).ok_or(master_store::LIMIT)?;
    if next as u64 > MAX_OUTPUT_BYTES {
        return Err(master_store::LIMIT);
    }
    Ok(next)
}

fn charge_record(budget: &mut usize, prefix_len: usize, body_len: usize) -> Result<(), i32> {
    let record_len = prefix_len
        .checked_add(body_len)
        .ok_or(master_store::LIMIT)?;
    if u32::try_from(record_len).is_err() {
        return Err(master_store::LIMIT);
    }
    *budget = check_out_len(*budget, record_len)?;
    Ok(())
}

fn push_diagnostic<'a>(
    diagnostics: &mut Vec<Diagnostic<'a>>,
    budget: &mut usize,
    reason: u32,
    source_index: u32,
    subject: Cow<'a, str>,
) -> Result<(), i32> {
    charge_record(budget, OUT_DIAGNOSTIC_PREFIX_SIZE, subject.len())?;
    diagnostics.push(Diagnostic {
        reason,
        source_index,
        subject,
    });
    Ok(())
}

fn execute_preflight(payload: &[u8], token: u64) -> Result<Arc<[u8]>, i32> {
    let mut reader = Reader::new(payload);
    let header = parse_header(&mut reader)?;
    let layers = parse_layers(&mut reader, header.layer_count)?;
    let materials = parse_materials(&mut reader, header.material_count)?;
    let groups = parse_groups(&mut reader, header.group_count)?;
    let existing_dest = parse_dest_layers(&mut reader, header.dest_layer_count)?;
    let objects = parse_objects(&mut reader, header.object_count)?;
    let named_entries = parse_named_entries(&mut reader, &header)?;
    if reader.remaining() != 0 {
        return Err(master_store::INVALID);
    }

    let mut budget = check_out_len(0, OUT_HEADER_SIZE)?;
    let mut used_layers: BTreeSet<u32> = BTreeSet::new();
    let mut used_materials: BTreeSet<u32> = BTreeSet::new();
    let mut used_groups: BTreeSet<u32> = BTreeSet::new();
    let mut picture_files: HashSet<String> = HashSet::new();
    let mut object_plans: Vec<ObjectPlan<'_>> = Vec::new();
    let mut diagnostics: Vec<Diagnostic<'_>> = Vec::new();
    let mut skipped_blocks: u32 = 0;
    let mut definition_members: u32 = 0;

    for (obj_ordinal, obj) in objects.iter().enumerate() {
        let ordinal_u32 = u32::try_from(obj_ordinal).map_err(|_| master_store::LIMIT)?;
        if (obj.flags & OBJ_FLAG_INSTANCE_REFERENCE) != 0 {
            skipped_blocks = skipped_blocks.checked_add(1).ok_or(master_store::LIMIT)?;
            push_diagnostic(
                &mut diagnostics,
                &mut budget,
                DIAG_BLOCK_INSTANCE_SKIPPED,
                ordinal_u32,
                Cow::Borrowed(obj.attrs_name),
            )?;
            continue;
        }
        if (obj.flags & OBJ_FLAG_INSTANCE_DEFINITION_MEMBER) != 0 {
            definition_members = definition_members
                .checked_add(1)
                .ok_or(master_store::LIMIT)?;
            continue;
        }

        let Some(layer_idx_u32) = u32::try_from(obj.layer_index)
            .ok()
            .filter(|&idx| (idx as usize) < layers.len())
        else {
            return Err(MISSING_LAYER);
        };
        used_layers.insert(layer_idx_u32);

        if (obj.flags & OBJ_FLAG_CARRIED_PICTURE) != 0 {
            if let Ok(mat_idx) = usize::try_from(obj.material_index)
                && let Some(mat) = materials.get(mat_idx)
                && !mat.bitmap_filename.is_empty()
            {
                picture_files.insert(basename(mat.bitmap_filename).to_owned());
            }
            if let Some(layer) = layers.get(layer_idx_u32 as usize)
                && let Ok(mat_idx) = usize::try_from(layer.render_material_index)
                && let Some(mat) = materials.get(mat_idx)
                && !mat.bitmap_filename.is_empty()
            {
                picture_files.insert(basename(mat.bitmap_filename).to_owned());
            }
        }

        let mut plan_flags = 0u32;
        let mut source_material_index = -1i32;
        if (obj.flags & OBJ_FLAG_MATERIAL_FROM_OBJECT) != 0 {
            if let Ok(mat_idx_u32) = u32::try_from(obj.material_index)
                && (mat_idx_u32 as usize) < materials.len()
            {
                plan_flags |= OUT_OBJ_HAS_MATERIAL_KEY;
                source_material_index = obj.material_index;
                used_materials.insert(mat_idx_u32);
            } else if obj.material_index >= 0 {
                push_diagnostic(
                    &mut diagnostics,
                    &mut budget,
                    DIAG_INVALID_MATERIAL_REF_IGNORED,
                    u32::try_from(obj.material_index).unwrap_or(u32::MAX),
                    Cow::Borrowed(obj.attrs_name),
                )?;
            }
        }

        if (obj.flags & OBJ_FLAG_LINETYPE_FROM_OBJECT) != 0 || obj.linetype_index >= 0 {
            plan_flags |= OUT_OBJ_LINETYPE_FORCED_BY_LAYER;
            push_diagnostic(
                &mut diagnostics,
                &mut budget,
                DIAG_OBJECT_LINETYPE_FORCED_BY_LAYER,
                ordinal_u32,
                Cow::Borrowed(obj.attrs_name),
            )?;
        }

        let mut valid_groups: Vec<i32> = Vec::new();
        let mut seen_obj_groups: HashSet<i32> = HashSet::new();
        for &g in &obj.group_indices {
            if let Ok(g_u32) = u32::try_from(g)
                && (g_u32 as usize) < groups.len()
            {
                if seen_obj_groups.insert(g) {
                    valid_groups.push(g);
                }
                used_groups.insert(g_u32);
            } else {
                push_diagnostic(
                    &mut diagnostics,
                    &mut budget,
                    DIAG_INVALID_GROUP_MEMBERSHIP_SKIPPED,
                    u32::try_from(g).unwrap_or(u32::MAX),
                    Cow::Borrowed(obj.attrs_name),
                )?;
            }
        }

        // Preserve original blank name as blank "" in the save-name map.
        let save_name = if (obj.flags & OBJ_FLAG_HAS_APP_NAME) != 0 {
            plan_flags |= OUT_OBJ_ORIGINAL_NAME_FROM_APP_NAMES;
            obj.app_name
        } else {
            obj.attrs_name
        };
        let display_name = if !obj.attrs_name.is_empty() {
            obj.attrs_name
        } else if !obj.type_name.is_empty() {
            obj.type_name
        } else {
            "Object"
        };

        let body_len = valid_groups
            .len()
            .checked_mul(4)
            .and_then(|n| n.checked_add(save_name.len()))
            .and_then(|n| n.checked_add(display_name.len()))
            .ok_or(master_store::LIMIT)?;
        charge_record(&mut budget, OUT_OBJECT_PLAN_PREFIX_SIZE, body_len)?;
        object_plans.push(ObjectPlan {
            flags: plan_flags,
            object_id: obj.object_id,
            source_layer_index: obj.layer_index,
            source_material_index,
            group_indices: valid_groups,
            save_name,
            display_name,
        });
    }

    let mut used_layer_plans: Vec<UsedLayerPlan<'_>> = Vec::with_capacity(used_layers.len());
    for &layer_idx in &used_layers {
        let Some(layer) = layers.get(layer_idx as usize) else {
            return Err(MISSING_LAYER);
        };
        let exists_in_dest = existing_dest.contains(&fold_case(layer.name));
        let mut layer_flags = if exists_in_dest {
            OUT_LAYER_EXISTS_IN_DEST
        } else {
            0
        };
        let mut effective_material_index = -1i32;
        if !exists_in_dest
            && let Ok(mat_u32) = u32::try_from(layer.render_material_index)
            && (mat_u32 as usize) < materials.len()
        {
            layer_flags |= OUT_LAYER_HAS_MATERIAL_KEY;
            effective_material_index = layer.render_material_index;
            used_materials.insert(mat_u32);
        }
        if layer.parent_layer_id != [0; 16] {
            let subject = if layer.full_path.is_empty() {
                layer.name
            } else {
                layer.full_path
            };
            push_diagnostic(
                &mut diagnostics,
                &mut budget,
                DIAG_LAYER_SUBLAYER_FLATTENED,
                layer_idx,
                Cow::Borrowed(subject),
            )?;
        }
        if layer.linetype_index >= 0 {
            push_diagnostic(
                &mut diagnostics,
                &mut budget,
                DIAG_LAYER_LINETYPE_FORCED_CONTINUOUS,
                layer_idx,
                Cow::Borrowed(layer.name),
            )?;
        }
        if layer.user_string_count > 0 {
            push_diagnostic(
                &mut diagnostics,
                &mut budget,
                DIAG_LAYER_USER_TEXT_DROPPED,
                layer_idx,
                Cow::Borrowed(layer.name),
            )?;
        }
        charge_record(&mut budget, OUT_USED_LAYER_PREFIX_SIZE, layer.name.len())?;
        used_layer_plans.push(UsedLayerPlan {
            flags: layer_flags,
            source_layer_index: layer_idx,
            effective_material_index,
            name: layer.name,
        });
    }

    for &mat_idx in &used_materials {
        let name_len = materials.get(mat_idx as usize).map_or(0, |m| m.name.len());
        charge_record(&mut budget, OUT_USED_MATERIAL_PREFIX_SIZE, name_len)?;
    }

    for &group_idx in &used_groups {
        let name_len = groups.get(group_idx as usize).map_or(0, |g| g.name.len());
        charge_record(&mut budget, OUT_USED_GROUP_PREFIX_SIZE, name_len)?;
        if let Some(group) = groups.get(group_idx as usize)
            && group.user_string_count > 0
        {
            push_diagnostic(
                &mut diagnostics,
                &mut budget,
                DIAG_GROUP_USER_TEXT_DROPPED,
                group_idx,
                Cow::Borrowed(group.name),
            )?;
        }
    }

    let mut unused_layers: Vec<UnusedResource<'_>> = Vec::new();
    for (idx, layer) in layers.iter().enumerate() {
        let idx_u32 = u32::try_from(idx).map_err(|_| master_store::LIMIT)?;
        if !used_layers.contains(&idx_u32) {
            charge_record(
                &mut budget,
                OUT_UNUSED_RESOURCE_PREFIX_SIZE,
                layer.name.len(),
            )?;
            unused_layers.push(UnusedResource {
                table_kind: TABLE_KIND_LAYER,
                source_index: idx_u32,
                name: layer.name,
            });
            push_diagnostic(
                &mut diagnostics,
                &mut budget,
                DIAG_UNUSED_LAYER_NAMED,
                idx_u32,
                Cow::Borrowed(layer.name),
            )?;
        }
    }

    let mut unused_materials: Vec<UnusedResource<'_>> = Vec::new();
    for (idx, material) in materials.iter().enumerate() {
        let idx_u32 = u32::try_from(idx).map_err(|_| master_store::LIMIT)?;
        if !used_materials.contains(&idx_u32) {
            charge_record(
                &mut budget,
                OUT_UNUSED_RESOURCE_PREFIX_SIZE,
                material.name.len(),
            )?;
            unused_materials.push(UnusedResource {
                table_kind: TABLE_KIND_MATERIAL,
                source_index: idx_u32,
                name: material.name,
            });
            push_diagnostic(
                &mut diagnostics,
                &mut budget,
                DIAG_UNUSED_MATERIAL_NAMED,
                idx_u32,
                Cow::Borrowed(material.name),
            )?;
        }
    }

    let mut unused_groups: Vec<UnusedResource<'_>> = Vec::new();
    for (idx, group) in groups.iter().enumerate() {
        let idx_u32 = u32::try_from(idx).map_err(|_| master_store::LIMIT)?;
        if !used_groups.contains(&idx_u32) {
            charge_record(
                &mut budget,
                OUT_UNUSED_RESOURCE_PREFIX_SIZE,
                group.name.len(),
            )?;
            unused_groups.push(UnusedResource {
                table_kind: TABLE_KIND_GROUP,
                source_index: idx_u32,
                name: group.name,
            });
            push_diagnostic(
                &mut diagnostics,
                &mut budget,
                DIAG_UNUSED_GROUP_NAMED,
                idx_u32,
                Cow::Borrowed(group.name),
            )?;
        }
    }

    if header.linetype_table_count > 0 {
        let count_u32 = u32::try_from(header.linetype_table_count).unwrap_or(u32::MAX);
        push_diagnostic(
            &mut diagnostics,
            &mut budget,
            DIAG_LINETYPE_TABLE_UNSUPPORTED,
            count_u32,
            Cow::Borrowed(""),
        )?;
    }

    let mut kind_ordinals = [0u32; 5];
    for entry in &named_entries {
        let Some(slot) = usize::try_from(entry.table_kind.wrapping_sub(1))
            .ok()
            .and_then(|idx| kind_ordinals.get_mut(idx))
        else {
            return Err(master_store::INVALID);
        };
        let ord = *slot;
        *slot = ord.checked_add(1).ok_or(master_store::LIMIT)?;
        match entry.table_kind {
            NAMED_KIND_INSTANCE_DEF => push_diagnostic(
                &mut diagnostics,
                &mut budget,
                DIAG_INSTANCE_DEFINITIONS_UNSUPPORTED,
                ord,
                Cow::Borrowed(entry.primary),
            )?,
            NAMED_KIND_RENDER_CONTENT => {
                let subject = if entry.secondary.is_empty() {
                    Cow::Borrowed(entry.primary)
                } else {
                    Cow::Owned(format!("{} {}", entry.secondary, entry.primary))
                };
                push_diagnostic(
                    &mut diagnostics,
                    &mut budget,
                    DIAG_RENDER_CONTENT_UNSUPPORTED,
                    ord,
                    subject,
                )?;
            }
            NAMED_KIND_NAMED_VIEW => push_diagnostic(
                &mut diagnostics,
                &mut budget,
                DIAG_NAMED_VIEW_UNSUPPORTED,
                ord,
                Cow::Borrowed(entry.primary),
            )?,
            NAMED_KIND_DOC_USER_TEXT => push_diagnostic(
                &mut diagnostics,
                &mut budget,
                DIAG_DOCUMENT_USER_TEXT_UNSUPPORTED,
                ord,
                Cow::Borrowed(entry.primary),
            )?,
            NAMED_KIND_EMBEDDED_FILE => {
                let base = basename(entry.primary);
                if !picture_files.contains(base) {
                    push_diagnostic(
                        &mut diagnostics,
                        &mut budget,
                        DIAG_UNUSED_EMBEDDED_FILE_NAMED,
                        ord,
                        Cow::Borrowed(base),
                    )?;
                }
            }
            _ => return Err(master_store::INVALID),
        }
    }

    let total_size = budget;
    let mut out = Vec::with_capacity(total_size);
    put_u32(&mut out, ABI_VERSION);
    put_u32(&mut out, OUT_HEADER_SIZE as u32);
    put_u64(&mut out, token);
    put_u64(&mut out, object_plans.len() as u64);
    put_u64(&mut out, used_layer_plans.len() as u64);
    put_u64(&mut out, used_materials.len() as u64);
    put_u64(&mut out, used_groups.len() as u64);
    put_u64(&mut out, unused_layers.len() as u64);
    put_u64(&mut out, unused_materials.len() as u64);
    put_u64(&mut out, unused_groups.len() as u64);
    put_u64(&mut out, diagnostics.len() as u64);
    put_u32(&mut out, skipped_blocks);
    put_u32(&mut out, definition_members);
    debug_assert_eq!(out.len(), OUT_HEADER_SIZE);

    for plan in &object_plans {
        let record_size = OUT_OBJECT_PLAN_PREFIX_SIZE
            + plan.group_indices.len() * 4
            + plan.save_name.len()
            + plan.display_name.len();
        put_u32(&mut out, ABI_VERSION);
        put_u32(&mut out, record_size as u32);
        put_u32(&mut out, OUT_KIND_OBJECT_PLAN);
        put_u32(&mut out, plan.flags);
        out.extend_from_slice(&plan.object_id);
        put_i32(&mut out, plan.source_layer_index);
        put_i32(&mut out, plan.source_material_index);
        put_u32(&mut out, LINETYPE_SOURCE_BY_LAYER);
        put_i32(&mut out, LINETYPE_INDEX_BY_LAYER);
        put_u32(&mut out, plan.group_indices.len() as u32);
        put_u32(&mut out, plan.save_name.len() as u32);
        put_u32(&mut out, plan.display_name.len() as u32);
        put_u32(&mut out, 0);
        for &g in &plan.group_indices {
            put_i32(&mut out, g);
        }
        out.extend_from_slice(plan.save_name.as_bytes());
        out.extend_from_slice(plan.display_name.as_bytes());
    }

    for layer in &used_layer_plans {
        let record_size = OUT_USED_LAYER_PREFIX_SIZE + layer.name.len();
        put_u32(&mut out, ABI_VERSION);
        put_u32(&mut out, record_size as u32);
        put_u32(&mut out, OUT_KIND_USED_LAYER);
        put_u32(&mut out, layer.flags);
        put_u32(&mut out, layer.source_layer_index);
        put_i32(&mut out, layer.effective_material_index);
        put_u32(&mut out, layer.name.len() as u32);
        put_u32(&mut out, 0);
        out.extend_from_slice(layer.name.as_bytes());
    }

    for &mat_idx in &used_materials {
        let name = materials.get(mat_idx as usize).map_or("", |m| m.name);
        let record_size = OUT_USED_MATERIAL_PREFIX_SIZE + name.len();
        put_u32(&mut out, ABI_VERSION);
        put_u32(&mut out, record_size as u32);
        put_u32(&mut out, OUT_KIND_USED_MATERIAL);
        put_u32(&mut out, 0);
        put_u32(&mut out, mat_idx);
        put_u32(&mut out, name.len() as u32);
        out.extend_from_slice(name.as_bytes());
    }

    for &group_idx in &used_groups {
        let name = groups.get(group_idx as usize).map_or("", |g| g.name);
        let record_size = OUT_USED_GROUP_PREFIX_SIZE + name.len();
        put_u32(&mut out, ABI_VERSION);
        put_u32(&mut out, record_size as u32);
        put_u32(&mut out, OUT_KIND_USED_GROUP);
        put_u32(&mut out, 0);
        put_u32(&mut out, group_idx);
        put_u32(&mut out, name.len() as u32);
        out.extend_from_slice(name.as_bytes());
    }

    for unused in unused_layers
        .iter()
        .chain(unused_materials.iter())
        .chain(unused_groups.iter())
    {
        let record_size = OUT_UNUSED_RESOURCE_PREFIX_SIZE + unused.name.len();
        put_u32(&mut out, ABI_VERSION);
        put_u32(&mut out, record_size as u32);
        put_u32(&mut out, OUT_KIND_UNUSED_RESOURCE);
        put_u32(&mut out, unused.table_kind);
        put_u32(&mut out, unused.source_index);
        put_u32(&mut out, unused.name.len() as u32);
        out.extend_from_slice(unused.name.as_bytes());
    }

    for diag in &diagnostics {
        let record_size = OUT_DIAGNOSTIC_PREFIX_SIZE + diag.subject.len();
        put_u32(&mut out, ABI_VERSION);
        put_u32(&mut out, record_size as u32);
        put_u32(&mut out, OUT_KIND_DIAGNOSTIC);
        put_u32(&mut out, diag.reason);
        put_u32(&mut out, diag.source_index);
        put_u32(&mut out, diag.subject.len() as u32);
        out.extend_from_slice(diag.subject.as_bytes());
    }

    debug_assert_eq!(out.len(), total_size);
    Ok(Arc::from(out))
}

fn prepare(payload: &[u8]) -> Result<u64, i32> {
    let mut store = plans()?;
    if store.plans.len() >= MAX_PLANS {
        return Err(master_store::LIMIT);
    }
    let mut token = store.next_token;
    while token == 0 || store.plans.contains_key(&token) {
        token = token.checked_add(1).ok_or(master_store::LIMIT)?;
    }
    // Execute validation & serialization before committing the token so any
    // failure leaves store.plans, store.total_bytes, and store.next_token untouched.
    let bytes = execute_preflight(payload, token)?;
    let next_total = store
        .total_bytes
        .checked_add(bytes.len())
        .filter(|&n| n <= MAX_TOTAL_PLAN_BYTES)
        .ok_or(master_store::LIMIT)?;
    store.next_token = token.checked_add(1).ok_or(master_store::LIMIT)?;
    store.total_bytes = next_total;
    store.plans.insert(token, PreparedPlan { bytes });
    Ok(token)
}

#[unsafe(no_mangle)]
pub extern "C" fn narwhal_fragment_import_preflight_abi() -> u32 {
    ABI_VERSION
}

/// Prepare an immutable 3DM import resource/remap preflight plan over owned
/// source/destination records. Writes a nonzero token to `*token` on success;
/// leaves `*token` untouched on any failure and changes no revision or Undo.
///
/// # Safety
/// Descriptor validation checks null, alignment, address-space bounds, and
/// overlap, but cannot detect dangling pointers or concurrent mutation.
/// Callers must ensure `request` and the `request.payload` span remain live,
/// initialized, within a single allocation, and unchanged for the call, and
/// that `token` addresses exclusive writable storage for one `u64`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_fragment_import_preflight_prepare_v1(
    request: *const FragmentImportPreflightPrepareV1,
    token: *mut u64,
) -> i32 {
    if request.is_null() || token.is_null() {
        return master_store::INVALID;
    }
    if !(request as usize).is_multiple_of(std::mem::align_of::<FragmentImportPreflightPrepareV1>())
        || !(token as usize).is_multiple_of(std::mem::align_of::<u64>())
    {
        return master_store::INVALID;
    }
    if !span_is_valid(request, 1) || !span_is_valid(token, 1) {
        return master_store::INVALID;
    }
    let request_address = request as usize;
    let token_address = token as usize;
    let token_len = std::mem::size_of::<u64>();
    if ranges_overlap(
        token_address,
        token_len,
        request_address,
        PREPARE_SIZE as usize,
    ) {
        return master_store::INVALID;
    }
    // SAFETY: non-null, valid span; unaligned reads form no typed reference.
    let (abi_version, record_size) = unsafe {
        (
            std::ptr::read_unaligned(request.cast::<u32>()),
            std::ptr::read_unaligned(request.cast::<u32>().add(1)),
        )
    };
    if abi_version != ABI_VERSION || record_size != PREPARE_SIZE {
        return master_store::INVALID;
    }
    // SAFETY: non-null, aligned, valid span, and accepted layout covers struct.
    let request = unsafe { std::ptr::read(request) };
    if request.flags != 0 {
        return master_store::INVALID;
    }
    if request.payload_len > MAX_PAYLOAD_BYTES {
        return master_store::LIMIT;
    }
    let Ok(payload_len) = usize::try_from(request.payload_len) else {
        return master_store::LIMIT;
    };
    if !span_is_valid(request.payload, payload_len) {
        return master_store::INVALID;
    }
    if ranges_overlap(
        token_address,
        token_len,
        request.payload as usize,
        payload_len,
    ) {
        return master_store::INVALID;
    }
    let empty: &[u8] = &[];
    // SAFETY: span_is_valid checked non-null, non-wrapping length <= isize::MAX.
    let payload = if payload_len == 0 {
        empty
    } else {
        unsafe { std::slice::from_raw_parts(request.payload, payload_len) }
    };
    match catch_unwind(AssertUnwindSafe(|| prepare(payload))) {
        Ok(Ok(value)) => {
            // SAFETY: non-null, aligned, valid writable u64 outside input spans.
            unsafe { std::ptr::write(token, value) };
            master_store::OK
        }
        Ok(Err(status)) => status,
        Err(_) => master_store::PANIC,
    }
}

/// Read the prepared preflight result's serialized records. Returns the
/// required byte length, copying only when it fits: insufficient capacity
/// (including `output == NULL && capacity == 0`) leaves `output` untouched.
/// Unknown or released token -> a negated status (-1 absent).
///
/// # Safety
/// When `capacity > 0`, `output` must address `capacity` exclusive, writable
/// bytes within a single allocation for the duration of the call (or `output`
/// may be null only when `capacity == 0` for a length query).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_fragment_import_preflight_read_v1(
    token: u64,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if !span_is_valid(output, capacity) {
        return -(master_store::INVALID as i64);
    }
    struct ReadSlice {
        len: usize,
        bytes: Option<Arc<[u8]>>,
    }
    let result = catch_unwind(AssertUnwindSafe(|| -> Result<ReadSlice, i32> {
        let store = plans()?;
        let plan = store.plans.get(&token).ok_or(master_store::ABSENT)?;
        let len = plan.bytes.len();
        let bytes = (len <= capacity && len != 0).then(|| Arc::clone(&plan.bytes));
        Ok(ReadSlice { len, bytes })
    }));
    match result {
        Ok(Ok(ReadSlice {
            len,
            bytes: Some(bytes),
        })) => {
            // SAFETY: len <= capacity, span validated, Arc pins immutable source outside lock.
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, len);
            }
            len as i64
        }
        Ok(Ok(ReadSlice { len, bytes: None })) => len as i64,
        Ok(Err(status)) => -(status as i64),
        Err(_) => -(master_store::PANIC as i64),
    }
}

/// Release `token`, refund its retained byte budget, and free its prepared plan
/// exactly once. Unknown, 0, or already-released token -> 1 (absent).
///
/// # Safety
/// Caller owns `token`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_fragment_import_preflight_release_v1(token: u64) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| -> Result<(), i32> {
        let mut store = plans()?;
        let removed = store.plans.remove(&token).ok_or(master_store::ABSENT)?;
        store.total_bytes = store.total_bytes.saturating_sub(removed.bytes.len());
        Ok(())
    })) {
        Ok(Ok(())) => master_store::OK,
        Ok(Err(status)) => status,
        Err(_) => master_store::PANIC,
    }
}
