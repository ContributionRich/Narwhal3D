// SPDX-License-Identifier: GPL-3.0-or-later
//! A1 IO: Exact selected-object 3DM dependency-closure writer policy & C ABI (#665, OURS).
//!
//! Owns UUID/reference/representation admission, transitive dependency-closure planning
//! (selected objects + referenced layers/parents/materials/groups/linetypes/dimstyles/
//! block definitions/members, excluding unselected/unreferenced entries), index remapping,
//! immutable diagnostics, generation-tagged handle lifecycle with close-and-drain `BUSY`
//! enforcement, and atomic destination file publication.
//!
//! OpenNURBS SDK object serialization (`ONX_Model`, `ON_Read/Write3dmBufferArchive`) stays
//! in `selected_archive.cpp`; no host callbacks are ever invoked under Rust locks.

use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub const ABI_VERSION: u32 = 1;

// Status codes matching `include/narwhal_selected_archive.h`.
pub const OK: i32 = 0;
pub const ABSENT: i32 = 1;
pub const REFUSED: i32 = 2;
pub const INVALID: i32 = 3;
pub const LIMIT: i32 = 5;
pub const CORRUPT: i32 = 6;
pub const PANIC: i32 = 7;
pub const POISONED: i32 = 8;
pub const STALE: i32 = 14;
pub const BUSY: i32 = 15;
pub const CANCELLED: i32 = 16;
pub const IO_ERROR: i32 = 17;

// Object representations.
pub const REPR_SDK_GEOMETRY: u32 = 1;
pub const REPR_MASTER_PROXY: u32 = 2;
pub const REPR_MESH_PROXY_ONLY: u32 = 3;

// Geometry authority kinds.
pub const AUTHORITY_NONE: u32 = 0;
pub const AUTHORITY_SDK_ARCHIVE: u32 = 1;
pub const AUTHORITY_BINTOOLS_ONLY: u32 = 2;
pub const AUTHORITY_EXACT_3DM_SOLID: u32 = 3;

// Object input flags.
pub const OBJ_IS_IDEF_MEMBER: u32 = 1 << 0;
pub const OBJ_HAS_DIMSTYLE_OVERRIDE: u32 = 1 << 1;
pub const OBJ_IS_SYSTEM_DIMSTYLE: u32 = 1 << 2;
pub const OBJ_HAS_VALID_RECIPE: u32 = 1 << 3;
pub const OBJ_HAS_UNRESOLVED_RECIPE_REF: u32 = 1 << 4;
pub const OBJ_HAS_PROXY_MARKER: u32 = 1 << 5;
pub const OBJ_HAS_AUTHORITY_SHA256: u32 = 1 << 6;

// Component table kinds.
pub const TABLE_RENDER_MATERIAL: u32 = 1;
pub const TABLE_GROUP: u32 = 2;
pub const TABLE_LINE_PATTERN: u32 = 3;
pub const TABLE_DIM_STYLE: u32 = 4;
pub const TABLE_INSTANCE_DEFINITION: u32 = 5;
pub const TABLE_TEXT_STYLE: u32 = 6;
pub const TABLE_HATCH_PATTERN: u32 = 7;
pub const TABLE_IMAGE: u32 = 8;
pub const TABLE_TEXTURE_MAPPING: u32 = 9;
pub const TABLE_SECTION_STYLE: u32 = 10;
pub const TABLE_RENDER_CONTENT: u32 = 11;
pub const TABLE_EMBEDDED_FILE: u32 = 12;
pub const TABLE_LAYER: u32 = 13;

// Write flags.
pub const WRITE_CHECK_REVISION: u32 = 1 << 0;

// Serialized record kinds.
pub const REC_REFUSED: u32 = 1;
pub const REC_LAYER: u32 = 2;
pub const REC_COMPONENT: u32 = 3;
pub const REC_OBJECT: u32 = 4;

// Refusal reason codes.
pub const REASON_UNKNOWN_SELECTION: u32 = 1;
pub const REASON_MISSING_MASTER: u32 = 2;
pub const REASON_BINTOOLS_ONLY: u32 = 3;
pub const REASON_INVALID_PAIRING: u32 = 4;
pub const REASON_PROXY_MARKER: u32 = 5;
pub const REASON_UNRESOLVED_RECIPE: u32 = 6;
pub const REASON_UNSUPPORTED_REPR: u32 = 7;
pub const REASON_CORRUPT_REF: u32 = 8;
pub const REASON_CYCLE: u32 = 9;

// Outcome flags in REC_OBJECT.
pub const OUT_HAS_AUTHORITY: u32 = 1 << 0;
pub const OUT_KEEP_RECIPE: u32 = 1 << 1;
pub const OUT_IS_IDEF_MEMBER: u32 = 1 << 2;
pub const OUT_HAS_DIMSTYLE_OVERRIDE: u32 = 1 << 3;

const HEADER_SIZE: usize = 64;
const LAYER_REC_SIZE: usize = 48;
const COMPONENT_REC_SIZE: usize = 48;
const REFUSED_PREFIX_SIZE: usize = 40;
const OBJECT_PREFIX_SIZE: usize = 88;

// OURS: bounded admission limits for selected-archive closure and output.
const MAX_SELECTED: usize = 200_000;
const MAX_OBJECTS: usize = 200_000;
const MAX_LAYERS: usize = 100_000;
const MAX_COMPONENTS: usize = 200_000;
const MAX_EDGES: usize = 1_000_000;
const MAX_STRING_BYTES: usize = 16 * 1024 * 1024;
const MAX_AUTHORITY_BYTES: usize = 256 * 1024 * 1024;
const MAX_PLAN_BYTES: usize = 512 * 1024 * 1024;
const MAX_ARCHIVE_BYTES: usize = 512 * 1024 * 1024;
const MAX_ARCHIVES: usize = 4096;
const SIGNATURE_3DM: &[u8; 24] = b"3D Geometry File Format ";

pub type Uuid16 = [u8; 16];
const NIL_UUID: Uuid16 = [0u8; 16];

// ---------------------------------------------------------------- C ABI Structs

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ObjectInputV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub uuid: Uuid16,
    pub layer_uuid: Uuid16,
    pub material_uuid: Uuid16,
    pub linetype_uuid: Uuid16,
    pub dimstyle_uuid: Uuid16,
    pub instance_def_uuid: Uuid16,
    pub hatch_pattern_uuid: Uuid16,
    pub texture_mapping_uuid: Uuid16,
    pub section_style_uuid: Uuid16,
    pub source_layer_index: i32,
    pub source_material_index: i32,
    pub source_linetype_index: i32,
    pub representation: u32,
    pub authority_kind: u32,
    pub flags: u32,
    pub master_generation: u64,
    pub paired_object_uuid: Uuid16,
    pub authority_sha256: [u8; 32],
    pub master_key: *const u8,
    pub master_key_len: u64,
    pub recipe_json: *const u8,
    pub recipe_json_len: u64,
    pub authority_bytes: *const u8,
    pub authority_bytes_len: u64,
    pub user_strings_utf8: *const u8,
    pub user_strings_len: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct LayerInputV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub uuid: Uuid16,
    pub parent_layer_uuid: Uuid16,
    pub material_uuid: Uuid16,
    pub linetype_uuid: Uuid16,
    pub section_style_uuid: Uuid16,
    pub source_index: i32,
    pub source_linetype_index: i32,
    pub name_utf8: *const u8,
    pub name_len: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ComponentInputV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub table_kind: u32,
    pub source_index: i32,
    pub uuid: Uuid16,
    pub parent_uuid: Uuid16,
    pub extra_uuid: Uuid16,
    pub name_utf8: *const u8,
    pub name_len: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ObjectGroupV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub object_uuid: Uuid16,
    pub group_uuid: Uuid16,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IdefMemberV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub instance_def_uuid: Uuid16,
    pub member_object_uuid: Uuid16,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PrepareRequestV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub source_revision: u64,
    pub selected_uuids: *const u8,
    pub selected_count: u64,
    pub selected_byte_len: u64,
    pub objects: *const ObjectInputV1,
    pub object_count: u64,
    pub object_byte_len: u64,
    pub layers: *const LayerInputV1,
    pub layer_count: u64,
    pub layer_byte_len: u64,
    pub components: *const ComponentInputV1,
    pub component_count: u64,
    pub component_byte_len: u64,
    pub object_groups: *const ObjectGroupV1,
    pub object_group_count: u64,
    pub object_group_byte_len: u64,
    pub idef_members: *const IdefMemberV1,
    pub idef_member_count: u64,
    pub idef_member_byte_len: u64,
}

pub type SinkFn =
    Option<unsafe extern "C" fn(sink_ctx: *mut u8, bytes: *const u8, len: usize) -> i32>;
pub type EmitFn = Option<
    unsafe extern "C" fn(
        emitter_ctx: *mut u8,
        plan_bytes: *const u8,
        plan_len: usize,
        sink: SinkFn,
        sink_ctx: *mut u8,
    ) -> i32,
>;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WriteRequestV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub expected_source_revision: u64,
    pub flags: u32,
    pub reserved: u32,
    pub destination_path: *const u8,
    pub destination_path_len: u64,
    pub archive_bytes: *const u8,
    pub archive_bytes_len: u64,
    pub emitter: EmitFn,
    pub emitter_ctx: *mut u8,
}

// SAFETY: POD pointers/handles are copied and dereferenced strictly under caller ABI lifetimes.
unsafe impl Send for ObjectInputV1 {}
unsafe impl Sync for ObjectInputV1 {}
unsafe impl Send for LayerInputV1 {}
unsafe impl Sync for LayerInputV1 {}
unsafe impl Send for ComponentInputV1 {}
unsafe impl Sync for ComponentInputV1 {}
unsafe impl Send for ObjectGroupV1 {}
unsafe impl Sync for ObjectGroupV1 {}
unsafe impl Send for IdefMemberV1 {}
unsafe impl Sync for IdefMemberV1 {}
unsafe impl Send for PrepareRequestV1 {}
unsafe impl Sync for PrepareRequestV1 {}
unsafe impl Send for WriteRequestV1 {}
unsafe impl Sync for WriteRequestV1 {}

const OBJECT_INPUT_SIZE: u32 = std::mem::size_of::<ObjectInputV1>() as u32;
const LAYER_INPUT_SIZE: u32 = std::mem::size_of::<LayerInputV1>() as u32;
const COMPONENT_INPUT_SIZE: u32 = std::mem::size_of::<ComponentInputV1>() as u32;
const OBJECT_GROUP_SIZE: u32 = std::mem::size_of::<ObjectGroupV1>() as u32;
const IDEF_MEMBER_SIZE: u32 = std::mem::size_of::<IdefMemberV1>() as u32;
const PREPARE_REQUEST_SIZE: u32 = std::mem::size_of::<PrepareRequestV1>() as u32;
const WRITE_REQUEST_SIZE: u32 = std::mem::size_of::<WriteRequestV1>() as u32;

// ---------------------------------------------------------------- Safe Rust Domain Types

#[derive(Clone, Debug)]
pub struct ObjectSpec {
    pub uuid: Uuid16,
    pub layer_uuid: Uuid16,
    pub material_uuid: Uuid16,
    pub linetype_uuid: Uuid16,
    pub dimstyle_uuid: Uuid16,
    pub instance_def_uuid: Uuid16,
    pub hatch_pattern_uuid: Uuid16,
    pub texture_mapping_uuid: Uuid16,
    pub section_style_uuid: Uuid16,
    pub source_layer_index: i32,
    pub source_material_index: i32,
    pub source_linetype_index: i32,
    pub representation: u32,
    pub authority_kind: u32,
    pub flags: u32,
    pub master_generation: u64,
    pub paired_object_uuid: Uuid16,
    pub authority_sha256: [u8; 32],
    pub master_key: String,
    pub recipe_json: String,
    pub authority_bytes: Vec<u8>,
    pub user_strings_utf8: String,
}

#[derive(Clone, Debug)]
pub struct LayerSpec {
    pub uuid: Uuid16,
    pub parent_layer_uuid: Uuid16,
    pub material_uuid: Uuid16,
    pub linetype_uuid: Uuid16,
    pub section_style_uuid: Uuid16,
    pub source_index: i32,
    pub source_linetype_index: i32,
    pub name: String,
}

#[derive(Clone, Debug)]
pub struct ComponentSpec {
    pub table_kind: u32,
    pub source_index: i32,
    pub uuid: Uuid16,
    pub parent_uuid: Uuid16,
    pub extra_uuid: Uuid16,
    pub name: String,
}

#[derive(Clone, Debug)]
pub struct PrepareSpec {
    pub source_revision: u64,
    pub selected_uuids: Vec<Uuid16>,
    pub objects: Vec<ObjectSpec>,
    pub layers: Vec<LayerSpec>,
    pub components: Vec<ComponentSpec>,
    pub object_groups: Vec<(Uuid16, Uuid16)>,
    pub idef_members: Vec<(Uuid16, Uuid16)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub reason_code: u32,
    pub uuid: Uuid16,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedLayer {
    pub source_index: i32,
    pub uuid: Uuid16,
    pub remapped_index: i32,
    pub remapped_parent_index: i32,
    pub remapped_material_index: i32,
    pub remapped_linetype_index: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedComponent {
    pub table_kind: u32,
    pub uuid: Uuid16,
    pub source_index: i32,
    pub remapped_index: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedObject {
    pub flags: u32,
    pub uuid: Uuid16,
    pub representation: u32,
    pub authority_kind: u32,
    pub remapped_layer_index: i32,
    pub remapped_material_index: i32,
    pub remapped_linetype_index: i32,
    pub remapped_groups: Vec<i32>,
    pub master_generation: u64,
    pub master_key: Vec<u8>,
    pub recipe_json: Vec<u8>,
    pub authority_bytes: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClosurePlan {
    pub source_revision: u64,
    pub layers: Vec<PlannedLayer>,
    pub components: Vec<PlannedComponent>,
    pub objects: Vec<PlannedObject>,
}

#[derive(Debug)]
pub struct PrepareOutcome {
    pub token: u64,
    pub diagnostics_bytes: Vec<u8>,
}

#[derive(Debug)]
pub struct PrepareError {
    pub status: i32,
    pub diagnostics_bytes: Vec<u8>,
}

// ---------------------------------------------------------------- Internal State & Lifetimes

struct LeaseState {
    active_leases: usize,
    closing: bool,
}

struct ArchiveEntry {
    source_revision: u64,
    plan_bytes: Arc<Vec<u8>>,
    cancelled: AtomicBool,
    state: Mutex<LeaseState>,
}

struct Store {
    next_token: u64,
    entries: HashMap<u64, Arc<ArchiveEntry>>,
}

static STORE: OnceLock<Mutex<Store>> = OnceLock::new();
static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

fn store() -> Result<std::sync::MutexGuard<'static, Store>, i32> {
    STORE
        .get_or_init(|| {
            Mutex::new(Store {
                next_token: 1,
                entries: HashMap::new(),
            })
        })
        .lock()
        .map_err(|_| POISONED)
}

struct LeaseGuard {
    entry: Arc<ArchiveEntry>,
}

impl Drop for LeaseGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.entry.state.lock() {
            guard.active_leases = guard.active_leases.saturating_sub(1);
        }
    }
}

// ---------------------------------------------------------------- Validation & Closure

pub fn format_uuid(u: &Uuid16) -> String {
    let [u0, u1, u2, u3, u4, u5, u6, u7, u8, u9, u10, u11, u12, u13, u14, u15] = *u;
    format!(
        "{u0:02x}{u1:02x}{u2:02x}{u3:02x}-{u4:02x}{u5:02x}-{u6:02x}{u7:02x}-{u8:02x}{u9:02x}-{u10:02x}{u11:02x}{u12:02x}{u13:02x}{u14:02x}{u15:02x}"
    )
}

fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

fn valid_table_kind(kind: u32) -> bool {
    (TABLE_RENDER_MATERIAL..=TABLE_EMBEDDED_FILE).contains(&kind)
}

fn is_indexed_table(kind: u32) -> bool {
    matches!(
        kind,
        TABLE_RENDER_MATERIAL
            | TABLE_GROUP
            | TABLE_LINE_PATTERN
            | TABLE_DIM_STYLE
            | TABLE_INSTANCE_DEFINITION
            | TABLE_TEXT_STYLE
            | TABLE_HATCH_PATTERN
            | TABLE_IMAGE
            | TABLE_TEXTURE_MAPPING
            | TABLE_SECTION_STYLE
            | TABLE_RENDER_CONTENT
            | TABLE_EMBEDDED_FILE
    )
}

fn push_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn push_i32(out: &mut Vec<u8>, v: i32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn push_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn serialize_diagnostics(
    token: u64,
    status: i32,
    source_revision: u64,
    plan: Option<&ClosurePlan>,
    refusals: &[Refusal],
) -> Result<Vec<u8>, i32> {
    let (n_obj, n_layer, n_comp) = match plan {
        Some(p) => (p.objects.len(), p.layers.len(), p.components.len()),
        None => (0, 0, 0),
    };
    let mut total: usize = HEADER_SIZE;
    for r in refusals {
        let rec = REFUSED_PREFIX_SIZE
            .checked_add(r.reason.len())
            .ok_or(LIMIT)?;
        if rec > u32::MAX as usize {
            return Err(LIMIT);
        }
        total = total.checked_add(rec).ok_or(LIMIT)?;
    }
    if let Some(p) = plan {
        let layers_bytes = p.layers.len().checked_mul(LAYER_REC_SIZE).ok_or(LIMIT)?;
        let comps_bytes = p
            .components
            .len()
            .checked_mul(COMPONENT_REC_SIZE)
            .ok_or(LIMIT)?;
        total = total
            .checked_add(layers_bytes)
            .and_then(|n| n.checked_add(comps_bytes))
            .ok_or(LIMIT)?;
        for obj in &p.objects {
            let grp_bytes = obj.remapped_groups.len().checked_mul(4).ok_or(LIMIT)?;
            let rec = OBJECT_PREFIX_SIZE
                .checked_add(grp_bytes)
                .and_then(|n| n.checked_add(obj.master_key.len()))
                .and_then(|n| n.checked_add(obj.recipe_json.len()))
                .and_then(|n| n.checked_add(obj.authority_bytes.len()))
                .ok_or(LIMIT)?;
            if rec > u32::MAX as usize {
                return Err(LIMIT);
            }
            total = total.checked_add(rec).ok_or(LIMIT)?;
        }
    }
    if total > MAX_PLAN_BYTES {
        return Err(LIMIT);
    }

    let mut out = Vec::with_capacity(total);
    // Header (64 bytes)
    push_u32(&mut out, ABI_VERSION);
    push_u32(&mut out, HEADER_SIZE as u32);
    push_u64(&mut out, token);
    push_i32(&mut out, status);
    push_u32(&mut out, 0);
    push_u64(&mut out, source_revision);
    push_u64(&mut out, n_obj as u64);
    push_u64(&mut out, n_layer as u64);
    push_u64(&mut out, n_comp as u64);
    push_u64(&mut out, refusals.len() as u64);

    for r in refusals {
        let rec_size = (REFUSED_PREFIX_SIZE + r.reason.len()) as u32;
        push_u32(&mut out, ABI_VERSION);
        push_u32(&mut out, rec_size);
        push_u32(&mut out, REC_REFUSED);
        push_u32(&mut out, r.reason_code);
        out.extend_from_slice(&r.uuid);
        push_u64(&mut out, r.reason.len() as u64);
        out.extend_from_slice(r.reason.as_bytes());
    }

    if let Some(p) = plan {
        for layer in &p.layers {
            push_u32(&mut out, ABI_VERSION);
            push_u32(&mut out, LAYER_REC_SIZE as u32);
            push_u32(&mut out, REC_LAYER);
            push_i32(&mut out, layer.source_index);
            out.extend_from_slice(&layer.uuid);
            push_i32(&mut out, layer.remapped_index);
            push_i32(&mut out, layer.remapped_parent_index);
            push_i32(&mut out, layer.remapped_material_index);
            push_i32(&mut out, layer.remapped_linetype_index);
        }
        for comp in &p.components {
            push_u32(&mut out, ABI_VERSION);
            push_u32(&mut out, COMPONENT_REC_SIZE as u32);
            push_u32(&mut out, REC_COMPONENT);
            push_u32(&mut out, comp.table_kind);
            out.extend_from_slice(&comp.uuid);
            push_i32(&mut out, comp.source_index);
            push_i32(&mut out, comp.remapped_index);
            push_u64(&mut out, 0);
        }
        for obj in &p.objects {
            let rec_size = (OBJECT_PREFIX_SIZE
                + obj.remapped_groups.len() * 4
                + obj.master_key.len()
                + obj.recipe_json.len()
                + obj.authority_bytes.len()) as u32;
            push_u32(&mut out, ABI_VERSION);
            push_u32(&mut out, rec_size);
            push_u32(&mut out, REC_OBJECT);
            push_u32(&mut out, obj.flags);
            out.extend_from_slice(&obj.uuid);
            push_u32(&mut out, obj.representation);
            push_u32(&mut out, obj.authority_kind);
            push_i32(&mut out, obj.remapped_layer_index);
            push_i32(&mut out, obj.remapped_material_index);
            push_i32(&mut out, obj.remapped_linetype_index);
            push_u32(&mut out, obj.remapped_groups.len() as u32);
            push_u64(&mut out, obj.master_generation);
            push_u64(&mut out, obj.master_key.len() as u64);
            push_u64(&mut out, obj.recipe_json.len() as u64);
            push_u64(&mut out, obj.authority_bytes.len() as u64);
            for g in &obj.remapped_groups {
                push_i32(&mut out, *g);
            }
            out.extend_from_slice(&obj.master_key);
            out.extend_from_slice(&obj.recipe_json);
            out.extend_from_slice(&obj.authority_bytes);
        }
    }

    Ok(out)
}

fn build_refusal_error(status: i32, source_revision: u64, refusals: Vec<Refusal>) -> PrepareError {
    let diagnostics_bytes =
        serialize_diagnostics(0, status, source_revision, None, &refusals).unwrap_or_default();
    PrepareError {
        status,
        diagnostics_bytes,
    }
}

fn admit_object_representation(obj: &ObjectSpec) -> Result<(u32, bool, bool), Refusal> {
    let id_str = format_uuid(&obj.uuid);
    match obj.representation {
        REPR_SDK_GEOMETRY => {
            if (obj.flags & OBJ_HAS_PROXY_MARKER) != 0 {
                return Err(Refusal {
                    reason_code: REASON_PROXY_MARKER,
                    uuid: obj.uuid,
                    reason: format!(
                        "object {id_str} refused: SDK_GEOMETRY carries proxy/master marker"
                    ),
                });
            }
            if obj.authority_kind == AUTHORITY_BINTOOLS_ONLY {
                return Err(Refusal {
                    reason_code: REASON_BINTOOLS_ONLY,
                    uuid: obj.uuid,
                    reason: format!(
                        "object {id_str} refused: BinTools bytes without qualified exact 3DM conversion"
                    ),
                });
            }
            if (obj.flags & OBJ_HAS_UNRESOLVED_RECIPE_REF) != 0 {
                return Err(Refusal {
                    reason_code: REASON_UNRESOLVED_RECIPE,
                    uuid: obj.uuid,
                    reason: format!(
                        "object {id_str} refused: unresolved native_master_ref without carried authority"
                    ),
                });
            }
            let has_authority = !obj.authority_bytes.is_empty()
                && matches!(
                    obj.authority_kind,
                    AUTHORITY_SDK_ARCHIVE | AUTHORITY_EXACT_3DM_SOLID
                );
            if has_authority && (obj.flags & OBJ_HAS_AUTHORITY_SHA256) != 0 {
                let actual = sha256_bytes(&obj.authority_bytes);
                if actual != obj.authority_sha256 {
                    return Err(Refusal {
                        reason_code: REASON_INVALID_PAIRING,
                        uuid: obj.uuid,
                        reason: format!(
                            "object {id_str} refused: authority SHA-256 digest mismatch"
                        ),
                    });
                }
            }
            let keep_recipe =
                (obj.flags & OBJ_HAS_VALID_RECIPE) != 0 && !obj.recipe_json.is_empty();
            let mut out_flags = 0u32;
            if has_authority {
                out_flags |= OUT_HAS_AUTHORITY;
            }
            if keep_recipe {
                out_flags |= OUT_KEEP_RECIPE;
            }
            Ok((out_flags, has_authority, keep_recipe))
        }
        REPR_MASTER_PROXY => {
            if obj.authority_kind == AUTHORITY_NONE {
                return Err(Refusal {
                    reason_code: REASON_MISSING_MASTER,
                    uuid: obj.uuid,
                    reason: format!(
                        "object {id_str} refused: master-backed proxy has unavailable exact master"
                    ),
                });
            }
            if obj.authority_kind == AUTHORITY_BINTOOLS_ONLY {
                return Err(Refusal {
                    reason_code: REASON_BINTOOLS_ONLY,
                    uuid: obj.uuid,
                    reason: format!(
                        "object {id_str} refused: BinTools bytes alone do not establish a qualified exact 3DM conversion"
                    ),
                });
            }
            if obj.authority_kind != AUTHORITY_EXACT_3DM_SOLID {
                return Err(Refusal {
                    reason_code: REASON_UNSUPPORTED_REPR,
                    uuid: obj.uuid,
                    reason: format!(
                        "object {id_str} refused: unsupported authority kind {} for master-backed proxy",
                        obj.authority_kind
                    ),
                });
            }
            if obj.master_key.is_empty()
                || obj.master_generation == 0
                || obj.paired_object_uuid != obj.uuid
                || obj.authority_bytes.is_empty()
                || obj.authority_sha256 == [0u8; 32]
            {
                return Err(Refusal {
                    reason_code: REASON_INVALID_PAIRING,
                    uuid: obj.uuid,
                    reason: format!(
                        "object {id_str} refused: exact 3DM authority payload lacks valid UUID/key/generation pairing"
                    ),
                });
            }
            if sha256_bytes(&obj.authority_bytes) != obj.authority_sha256 {
                return Err(Refusal {
                    reason_code: REASON_INVALID_PAIRING,
                    uuid: obj.uuid,
                    reason: format!(
                        "object {id_str} refused: exact 3DM authority payload SHA-256 mismatch"
                    ),
                });
            }
            let keep_recipe =
                (obj.flags & OBJ_HAS_VALID_RECIPE) != 0 && !obj.recipe_json.is_empty();
            let mut out_flags = OUT_HAS_AUTHORITY;
            if keep_recipe {
                out_flags |= OUT_KEEP_RECIPE;
            }
            Ok((out_flags, true, keep_recipe))
        }
        _ => Err(Refusal {
            reason_code: REASON_UNSUPPORTED_REPR,
            uuid: obj.uuid,
            reason: format!(
                "object {id_str} refused: unsupported representation {}",
                obj.representation
            ),
        }),
    }
}

/// Pure-Rust dependency closure computation & representation admission.
pub fn plan_closure(spec: &PrepareSpec) -> Result<ClosurePlan, PrepareError> {
    if spec.selected_uuids.is_empty() {
        return Err(build_refusal_error(
            INVALID,
            spec.source_revision,
            Vec::new(),
        ));
    }
    if spec.selected_uuids.len() > MAX_SELECTED
        || spec.objects.len() > MAX_OBJECTS
        || spec.layers.len() > MAX_LAYERS
        || spec.components.len() > MAX_COMPONENTS
        || spec.object_groups.len() > MAX_EDGES
        || spec.idef_members.len() > MAX_EDGES
    {
        return Err(build_refusal_error(LIMIT, spec.source_revision, Vec::new()));
    }

    // Index all input tables & validate uniqueness / non-nil UUIDs.
    let mut selected_set = HashSet::with_capacity(spec.selected_uuids.len());
    for u in &spec.selected_uuids {
        if *u == NIL_UUID || !selected_set.insert(*u) {
            return Err(build_refusal_error(
                INVALID,
                spec.source_revision,
                Vec::new(),
            ));
        }
    }

    let mut obj_by_uuid: HashMap<Uuid16, usize> = HashMap::with_capacity(spec.objects.len());
    for (idx, obj) in spec.objects.iter().enumerate() {
        if obj.uuid == NIL_UUID || obj_by_uuid.insert(obj.uuid, idx).is_some() {
            return Err(build_refusal_error(
                INVALID,
                spec.source_revision,
                Vec::new(),
            ));
        }
    }

    let mut layer_by_uuid: HashMap<Uuid16, usize> = HashMap::with_capacity(spec.layers.len());
    for (idx, layer) in spec.layers.iter().enumerate() {
        if layer.uuid == NIL_UUID || layer_by_uuid.insert(layer.uuid, idx).is_some() {
            return Err(build_refusal_error(
                INVALID,
                spec.source_revision,
                Vec::new(),
            ));
        }
    }

    let mut comp_by_key: HashMap<(u32, Uuid16), usize> =
        HashMap::with_capacity(spec.components.len());
    for (idx, comp) in spec.components.iter().enumerate() {
        if !valid_table_kind(comp.table_kind)
            || comp.uuid == NIL_UUID
            || comp_by_key
                .insert((comp.table_kind, comp.uuid), idx)
                .is_some()
        {
            return Err(build_refusal_error(
                INVALID,
                spec.source_revision,
                Vec::new(),
            ));
        }
    }

    let mut groups_by_obj: HashMap<Uuid16, Vec<Uuid16>> = HashMap::new();
    let mut seen_group_edges: HashSet<(Uuid16, Uuid16)> = HashSet::new();
    for &(obj_uuid, grp_uuid) in &spec.object_groups {
        if obj_uuid == NIL_UUID || grp_uuid == NIL_UUID {
            return Err(build_refusal_error(
                INVALID,
                spec.source_revision,
                Vec::new(),
            ));
        }
        if !obj_by_uuid.contains_key(&obj_uuid)
            || !comp_by_key.contains_key(&(TABLE_GROUP, grp_uuid))
        {
            return Err(build_refusal_error(
                CORRUPT,
                spec.source_revision,
                vec![Refusal {
                    reason_code: REASON_CORRUPT_REF,
                    uuid: obj_uuid,
                    reason: format!(
                        "object {} references missing group {}",
                        format_uuid(&obj_uuid),
                        format_uuid(&grp_uuid)
                    ),
                }],
            ));
        }
        if seen_group_edges.insert((obj_uuid, grp_uuid)) {
            groups_by_obj.entry(obj_uuid).or_default().push(grp_uuid);
        }
    }

    let mut members_by_idef: HashMap<Uuid16, Vec<Uuid16>> = HashMap::new();
    let mut seen_idef_edges: HashSet<(Uuid16, Uuid16)> = HashSet::new();
    for &(idef_uuid, member_uuid) in &spec.idef_members {
        if idef_uuid == NIL_UUID || member_uuid == NIL_UUID {
            return Err(build_refusal_error(
                INVALID,
                spec.source_revision,
                Vec::new(),
            ));
        }
        if !comp_by_key.contains_key(&(TABLE_INSTANCE_DEFINITION, idef_uuid))
            || !obj_by_uuid.contains_key(&member_uuid)
        {
            return Err(build_refusal_error(
                CORRUPT,
                spec.source_revision,
                vec![Refusal {
                    reason_code: REASON_CORRUPT_REF,
                    uuid: idef_uuid,
                    reason: format!(
                        "instance definition {} references missing member {}",
                        format_uuid(&idef_uuid),
                        format_uuid(&member_uuid)
                    ),
                }],
            ));
        }
        if seen_idef_edges.insert((idef_uuid, member_uuid)) {
            members_by_idef
                .entry(idef_uuid)
                .or_default()
                .push(member_uuid);
        }
    }

    // 1. Validate all selected UUIDs exist.
    let mut missing_refusals = Vec::new();
    for sel in &spec.selected_uuids {
        if !obj_by_uuid.contains_key(sel) {
            missing_refusals.push(Refusal {
                reason_code: REASON_UNKNOWN_SELECTION,
                uuid: *sel,
                reason: format!(
                    "selected object {} not found in source model",
                    format_uuid(sel)
                ),
            });
        }
    }
    if !missing_refusals.is_empty() {
        return Err(build_refusal_error(
            REFUSED,
            spec.source_revision,
            missing_refusals,
        ));
    }

    // 2. Transitive object + instance-definition dependency closure (BFS with cycle detection).
    let mut included_obj_indices: BTreeSet<usize> = BTreeSet::new();
    let mut included_comp_keys: BTreeSet<(u32, Uuid16)> = BTreeSet::new();
    let mut included_layer_uuids: BTreeSet<Uuid16> = BTreeSet::new();
    let mut obj_queue: VecDeque<usize> = VecDeque::new();
    let mut active_idef_stack: HashSet<Uuid16> = HashSet::new();
    let mut visited_idefs: HashSet<Uuid16> = HashSet::new();

    for sel in &spec.selected_uuids {
        if let Some(&idx) = obj_by_uuid.get(sel) {
            if included_obj_indices.insert(idx) {
                obj_queue.push_back(idx);
            }
        }
    }

    // Helper for checking component existence & queuing.
    let require_comp = |table: u32,
                        uuid: Uuid16,
                        holder: Uuid16,
                        comp_set: &mut BTreeSet<(u32, Uuid16)>|
     -> Result<(), PrepareError> {
        if uuid == NIL_UUID {
            return Ok(());
        }
        if !comp_by_key.contains_key(&(table, uuid)) {
            return Err(build_refusal_error(
                CORRUPT,
                spec.source_revision,
                vec![Refusal {
                    reason_code: REASON_CORRUPT_REF,
                    uuid: holder,
                    reason: format!(
                        "object {} references missing component {} in table {}",
                        format_uuid(&holder),
                        format_uuid(&uuid),
                        table
                    ),
                }],
            ));
        }
        comp_set.insert((table, uuid));
        Ok(())
    };

    // Walk objects + nested InstanceDefinitions iteratively; use an explicit DFS for
    // InstanceDefinition cycles when expanding an idef.
    while let Some(obj_idx) = obj_queue.pop_front() {
        let Some(obj) = spec.objects.get(obj_idx) else {
            return Err(build_refusal_error(
                CORRUPT,
                spec.source_revision,
                Vec::new(),
            ));
        };

        // Layer reference is required on every object.
        if obj.layer_uuid == NIL_UUID || !layer_by_uuid.contains_key(&obj.layer_uuid) {
            return Err(build_refusal_error(
                CORRUPT,
                spec.source_revision,
                vec![Refusal {
                    reason_code: REASON_CORRUPT_REF,
                    uuid: obj.uuid,
                    reason: format!(
                        "object {} references missing layer {}",
                        format_uuid(&obj.uuid),
                        format_uuid(&obj.layer_uuid)
                    ),
                }],
            ));
        }
        included_layer_uuids.insert(obj.layer_uuid);

        require_comp(
            TABLE_RENDER_MATERIAL,
            obj.material_uuid,
            obj.uuid,
            &mut included_comp_keys,
        )?;
        require_comp(
            TABLE_LINE_PATTERN,
            obj.linetype_uuid,
            obj.uuid,
            &mut included_comp_keys,
        )?;
        if obj.dimstyle_uuid != NIL_UUID {
            if comp_by_key.contains_key(&(TABLE_DIM_STYLE, obj.dimstyle_uuid)) {
                included_comp_keys.insert((TABLE_DIM_STYLE, obj.dimstyle_uuid));
            } else if (obj.flags & OBJ_IS_SYSTEM_DIMSTYLE) == 0 {
                return Err(build_refusal_error(
                    CORRUPT,
                    spec.source_revision,
                    vec![Refusal {
                        reason_code: REASON_CORRUPT_REF,
                        uuid: obj.uuid,
                        reason: format!(
                            "object {} references missing dimstyle {}",
                            format_uuid(&obj.uuid),
                            format_uuid(&obj.dimstyle_uuid)
                        ),
                    }],
                ));
            }
        }
        require_comp(
            TABLE_HATCH_PATTERN,
            obj.hatch_pattern_uuid,
            obj.uuid,
            &mut included_comp_keys,
        )?;
        require_comp(
            TABLE_TEXTURE_MAPPING,
            obj.texture_mapping_uuid,
            obj.uuid,
            &mut included_comp_keys,
        )?;
        require_comp(
            TABLE_SECTION_STYLE,
            obj.section_style_uuid,
            obj.uuid,
            &mut included_comp_keys,
        )?;

        if let Some(grps) = groups_by_obj.get(&obj.uuid) {
            for &grp_uuid in grps {
                included_comp_keys.insert((TABLE_GROUP, grp_uuid));
            }
        }

        if obj.instance_def_uuid != NIL_UUID {
            require_comp(
                TABLE_INSTANCE_DEFINITION,
                obj.instance_def_uuid,
                obj.uuid,
                &mut included_comp_keys,
            )?;
            if !visited_idefs.contains(&obj.instance_def_uuid) {
                // Check idef nesting graph for cycles & collect all reachable members.
                let mut stack: Vec<(Uuid16, bool)> = vec![(obj.instance_def_uuid, false)];
                while let Some((idef_id, exiting)) = stack.pop() {
                    if exiting {
                        active_idef_stack.remove(&idef_id);
                        visited_idefs.insert(idef_id);
                        continue;
                    }
                    if visited_idefs.contains(&idef_id) {
                        continue;
                    }
                    if !active_idef_stack.insert(idef_id) {
                        return Err(build_refusal_error(
                            CORRUPT,
                            spec.source_revision,
                            vec![Refusal {
                                reason_code: REASON_CYCLE,
                                uuid: idef_id,
                                reason: format!(
                                    "cyclic instance definition nesting detected at {}",
                                    format_uuid(&idef_id)
                                ),
                            }],
                        ));
                    }
                    stack.push((idef_id, true));
                    if let Some(members) = members_by_idef.get(&idef_id) {
                        for &member_uuid in members {
                            let Some(&m_idx) = obj_by_uuid.get(&member_uuid) else {
                                return Err(build_refusal_error(
                                    CORRUPT,
                                    spec.source_revision,
                                    Vec::new(),
                                ));
                            };
                            if included_obj_indices.insert(m_idx) {
                                obj_queue.push_back(m_idx);
                            }
                            if let Some(member_obj) = spec.objects.get(m_idx) {
                                if member_obj.instance_def_uuid != NIL_UUID {
                                    require_comp(
                                        TABLE_INSTANCE_DEFINITION,
                                        member_obj.instance_def_uuid,
                                        member_obj.uuid,
                                        &mut included_comp_keys,
                                    )?;
                                    if active_idef_stack.contains(&member_obj.instance_def_uuid) {
                                        return Err(build_refusal_error(
                                            CORRUPT,
                                            spec.source_revision,
                                            vec![Refusal {
                                                reason_code: REASON_CYCLE,
                                                uuid: member_obj.instance_def_uuid,
                                                reason: format!(
                                                    "cyclic instance definition nesting detected at {}",
                                                    format_uuid(&member_obj.instance_def_uuid)
                                                ),
                                            }],
                                        ));
                                    }
                                    if !visited_idefs.contains(&member_obj.instance_def_uuid) {
                                        stack.push((member_obj.instance_def_uuid, false));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // 3. Transitive layer parent closure + layer component dependencies (O(N), cycle-checked).
    let mut layer_queue: VecDeque<Uuid16> = included_layer_uuids.iter().copied().collect();
    let mut completed_layers: HashSet<Uuid16> = HashSet::new();
    while let Some(layer_uuid) = layer_queue.pop_front() {
        if completed_layers.contains(&layer_uuid) {
            continue;
        }
        let mut chain_seen: HashSet<Uuid16> = HashSet::new();
        let mut chain_nodes: Vec<Uuid16> = Vec::new();
        let mut cur = layer_uuid;
        while cur != NIL_UUID {
            if !chain_seen.insert(cur) {
                return Err(build_refusal_error(
                    CORRUPT,
                    spec.source_revision,
                    vec![Refusal {
                        reason_code: REASON_CYCLE,
                        uuid: cur,
                        reason: format!("cyclic layer parent chain at {}", format_uuid(&cur)),
                    }],
                ));
            }
            if completed_layers.contains(&cur) {
                break;
            }
            let Some(&l_idx) = layer_by_uuid.get(&cur) else {
                return Err(build_refusal_error(
                    CORRUPT,
                    spec.source_revision,
                    vec![Refusal {
                        reason_code: REASON_CORRUPT_REF,
                        uuid: cur,
                        reason: format!("missing parent layer {}", format_uuid(&cur)),
                    }],
                ));
            };
            let Some(layer) = spec.layers.get(l_idx) else {
                return Err(build_refusal_error(
                    CORRUPT,
                    spec.source_revision,
                    Vec::new(),
                ));
            };
            chain_nodes.push(cur);
            if included_layer_uuids.insert(cur) {
                layer_queue.push_back(cur);
            }
            require_comp(
                TABLE_RENDER_MATERIAL,
                layer.material_uuid,
                layer.uuid,
                &mut included_comp_keys,
            )?;
            require_comp(
                TABLE_LINE_PATTERN,
                layer.linetype_uuid,
                layer.uuid,
                &mut included_comp_keys,
            )?;
            require_comp(
                TABLE_SECTION_STYLE,
                layer.section_style_uuid,
                layer.uuid,
                &mut included_comp_keys,
            )?;
            cur = layer.parent_layer_uuid;
        }
        for node in chain_nodes {
            completed_layers.insert(node);
        }
    }

    // 4. Transitive component dependencies (e.g. child DimStyle -> parent DimStyle,
    // RenderMaterial -> RenderContent / Image / EmbeddedFile) with missing-target and cycle rejection.
    let initial_comps: Vec<(u32, Uuid16)> = included_comp_keys.iter().copied().collect();
    let mut active_comp_stack: HashSet<(u32, Uuid16)> = HashSet::new();
    let mut completed_comps: HashSet<(u32, Uuid16)> = HashSet::new();
    for root_key in initial_comps {
        if completed_comps.contains(&root_key) {
            continue;
        }
        let mut stack: Vec<((u32, Uuid16), bool)> = vec![(root_key, false)];
        while let Some((key, exiting)) = stack.pop() {
            if exiting {
                active_comp_stack.remove(&key);
                completed_comps.insert(key);
                continue;
            }
            if completed_comps.contains(&key) {
                continue;
            }
            if !active_comp_stack.insert(key) {
                return Err(build_refusal_error(
                    CORRUPT,
                    spec.source_revision,
                    vec![Refusal {
                        reason_code: REASON_CYCLE,
                        uuid: key.1,
                        reason: format!(
                            "cyclic component dependency detected at table {} component {}",
                            key.0,
                            format_uuid(&key.1)
                        ),
                    }],
                ));
            }
            stack.push((key, true));
            let Some(&c_idx) = comp_by_key.get(&key) else {
                continue;
            };
            let Some(comp) = spec.components.get(c_idx) else {
                continue;
            };
            let mut dep_keys: Vec<(u32, Uuid16)> = Vec::new();
            if comp.parent_uuid != NIL_UUID {
                let parent_key = match comp.table_kind {
                    TABLE_RENDER_MATERIAL => (TABLE_RENDER_CONTENT, comp.parent_uuid),
                    TABLE_RENDER_CONTENT => (TABLE_IMAGE, comp.parent_uuid),
                    other => (other, comp.parent_uuid),
                };
                dep_keys.push(parent_key);
            }
            if comp.extra_uuid != NIL_UUID {
                let extra_key = match comp.table_kind {
                    TABLE_RENDER_MATERIAL | TABLE_RENDER_CONTENT | TABLE_IMAGE => {
                        (TABLE_EMBEDDED_FILE, comp.extra_uuid)
                    }
                    other => (other, comp.extra_uuid),
                };
                dep_keys.push(extra_key);
            }
            for dep in dep_keys {
                if !comp_by_key.contains_key(&dep) {
                    return Err(build_refusal_error(
                        CORRUPT,
                        spec.source_revision,
                        vec![Refusal {
                            reason_code: REASON_CORRUPT_REF,
                            uuid: comp.uuid,
                            reason: format!(
                                "component {} (table {}) references missing dependency {} (table {})",
                                format_uuid(&comp.uuid),
                                comp.table_kind,
                                format_uuid(&dep.1),
                                dep.0
                            ),
                        }],
                    ));
                }
                if active_comp_stack.contains(&dep) {
                    return Err(build_refusal_error(
                        CORRUPT,
                        spec.source_revision,
                        vec![Refusal {
                            reason_code: REASON_CYCLE,
                            uuid: dep.1,
                            reason: format!(
                                "cyclic component dependency detected at table {} component {}",
                                dep.0,
                                format_uuid(&dep.1)
                            ),
                        }],
                    ));
                }
                included_comp_keys.insert(dep);
                if !completed_comps.contains(&dep) {
                    stack.push((dep, false));
                }
            }
        }
    }

    // 5. Representation & authority admission for EVERY object in the closure.
    let mut admission_refusals = Vec::new();
    let mut admitted_meta: HashMap<usize, u32> = HashMap::with_capacity(included_obj_indices.len());
    for &obj_idx in &included_obj_indices {
        let Some(obj) = spec.objects.get(obj_idx) else {
            return Err(build_refusal_error(
                CORRUPT,
                spec.source_revision,
                Vec::new(),
            ));
        };
        match admit_object_representation(obj) {
            Ok((mut out_flags, _, _)) => {
                if (obj.flags & OBJ_IS_IDEF_MEMBER) != 0 {
                    out_flags |= OUT_IS_IDEF_MEMBER;
                }
                if (obj.flags & OBJ_HAS_DIMSTYLE_OVERRIDE) != 0 {
                    out_flags |= OUT_HAS_DIMSTYLE_OVERRIDE;
                }
                admitted_meta.insert(obj_idx, out_flags);
            }
            Err(refusal) => admission_refusals.push(refusal),
        }
    }
    if !admission_refusals.is_empty() {
        return Err(build_refusal_error(
            REFUSED,
            spec.source_revision,
            admission_refusals,
        ));
    }

    // 6. Compute deterministic remapped slots per table.
    let mut ordered_layers: Vec<&LayerSpec> = included_layer_uuids
        .iter()
        .filter_map(|u| layer_by_uuid.get(u).and_then(|&i| spec.layers.get(i)))
        .collect();
    ordered_layers.sort_by_key(|l| (l.source_index, l.uuid));

    let mut remapped_layer_idx: HashMap<Uuid16, i32> = HashMap::with_capacity(ordered_layers.len());
    for (slot, layer) in ordered_layers.iter().enumerate() {
        remapped_layer_idx.insert(layer.uuid, slot as i32);
    }

    // Group components by table_kind and assign contiguous 0..K-1 slots for indexed tables.
    let mut comps_by_table: BTreeMap<u32, Vec<&ComponentSpec>> = BTreeMap::new();
    for &key in &included_comp_keys {
        if let Some(&idx) = comp_by_key.get(&key) {
            if let Some(comp) = spec.components.get(idx) {
                comps_by_table
                    .entry(comp.table_kind)
                    .or_default()
                    .push(comp);
            }
        }
    }
    let mut remapped_comp_idx: HashMap<(u32, Uuid16), i32> = HashMap::new();
    let mut planned_components: Vec<PlannedComponent> = Vec::new();
    for (table_kind, mut list) in comps_by_table {
        list.sort_by_key(|c| (c.source_index, c.uuid));
        let indexed = is_indexed_table(table_kind);
        let mut next_slot = 0i32;
        for comp in list {
            let slot = if indexed {
                let s = next_slot;
                next_slot += 1;
                s
            } else {
                -1
            };
            remapped_comp_idx.insert((table_kind, comp.uuid), slot);
            planned_components.push(PlannedComponent {
                table_kind,
                uuid: comp.uuid,
                source_index: comp.source_index,
                remapped_index: slot,
            });
        }
    }

    let mut planned_layers: Vec<PlannedLayer> = Vec::with_capacity(ordered_layers.len());
    for layer in ordered_layers {
        let remapped_index = remapped_layer_idx.get(&layer.uuid).copied().unwrap_or(-1);
        let remapped_parent_index = if layer.parent_layer_uuid == NIL_UUID {
            -1
        } else {
            remapped_layer_idx
                .get(&layer.parent_layer_uuid)
                .copied()
                .unwrap_or(-1)
        };
        let remapped_material_index = if layer.material_uuid == NIL_UUID {
            -1
        } else {
            remapped_comp_idx
                .get(&(TABLE_RENDER_MATERIAL, layer.material_uuid))
                .copied()
                .unwrap_or(-1)
        };
        let remapped_linetype_index = if layer.linetype_uuid == NIL_UUID {
            if layer.source_linetype_index < -1 {
                layer.source_linetype_index
            } else {
                -1
            }
        } else {
            remapped_comp_idx
                .get(&(TABLE_LINE_PATTERN, layer.linetype_uuid))
                .copied()
                .unwrap_or(-1)
        };
        planned_layers.push(PlannedLayer {
            source_index: layer.source_index,
            uuid: layer.uuid,
            remapped_index,
            remapped_parent_index,
            remapped_material_index,
            remapped_linetype_index,
        });
    }

    let mut planned_objects: Vec<PlannedObject> = Vec::with_capacity(included_obj_indices.len());
    for &obj_idx in &included_obj_indices {
        let Some(obj) = spec.objects.get(obj_idx) else {
            return Err(build_refusal_error(
                CORRUPT,
                spec.source_revision,
                Vec::new(),
            ));
        };
        let out_flags = admitted_meta.get(&obj_idx).copied().unwrap_or(0);
        let remapped_layer_index = remapped_layer_idx
            .get(&obj.layer_uuid)
            .copied()
            .unwrap_or(-1);
        let remapped_material_index = if obj.material_uuid == NIL_UUID {
            -1
        } else {
            remapped_comp_idx
                .get(&(TABLE_RENDER_MATERIAL, obj.material_uuid))
                .copied()
                .unwrap_or(-1)
        };
        let remapped_linetype_index = if obj.linetype_uuid == NIL_UUID {
            if obj.source_linetype_index < -1 {
                obj.source_linetype_index
            } else {
                -1
            }
        } else {
            remapped_comp_idx
                .get(&(TABLE_LINE_PATTERN, obj.linetype_uuid))
                .copied()
                .unwrap_or(-1)
        };
        let mut remapped_groups = Vec::new();
        if let Some(grps) = groups_by_obj.get(&obj.uuid) {
            for &grp_uuid in grps {
                if let Some(&slot) = remapped_comp_idx.get(&(TABLE_GROUP, grp_uuid)) {
                    remapped_groups.push(slot);
                }
            }
        }
        let has_authority = (out_flags & OUT_HAS_AUTHORITY) != 0;
        let keep_recipe = (out_flags & OUT_KEEP_RECIPE) != 0;
        planned_objects.push(PlannedObject {
            flags: out_flags,
            uuid: obj.uuid,
            representation: obj.representation,
            authority_kind: obj.authority_kind,
            remapped_layer_index,
            remapped_material_index,
            remapped_linetype_index,
            remapped_groups,
            master_generation: if has_authority {
                obj.master_generation
            } else {
                0
            },
            master_key: if has_authority {
                obj.master_key.as_bytes().to_vec()
            } else {
                Vec::new()
            },
            recipe_json: if keep_recipe {
                obj.recipe_json.as_bytes().to_vec()
            } else {
                Vec::new()
            },
            authority_bytes: if has_authority {
                obj.authority_bytes.clone()
            } else {
                Vec::new()
            },
        });
    }

    Ok(ClosurePlan {
        source_revision: spec.source_revision,
        layers: planned_layers,
        components: planned_components,
        objects: planned_objects,
    })
}

/// Safe Rust API: prepare an immutable selected-archive handle and diagnostics.
pub fn prepare(spec: &PrepareSpec) -> Result<PrepareOutcome, PrepareError> {
    let plan = plan_closure(spec)?;
    let mut s =
        store().map_err(|status| build_refusal_error(status, spec.source_revision, Vec::new()))?;
    if s.entries.len() >= MAX_ARCHIVES {
        return Err(build_refusal_error(LIMIT, spec.source_revision, Vec::new()));
    }
    let mut token = s.next_token;
    while token == 0 || s.entries.contains_key(&token) {
        token = token
            .checked_add(1)
            .ok_or_else(|| build_refusal_error(LIMIT, spec.source_revision, Vec::new()))?;
    }
    let diagnostics_bytes =
        serialize_diagnostics(token, OK, spec.source_revision, Some(&plan), &[])
            .map_err(|status| build_refusal_error(status, spec.source_revision, Vec::new()))?;
    s.next_token = token
        .checked_add(1)
        .ok_or_else(|| build_refusal_error(LIMIT, spec.source_revision, Vec::new()))?;
    let entry = Arc::new(ArchiveEntry {
        source_revision: spec.source_revision,
        plan_bytes: Arc::new(diagnostics_bytes.clone()),
        cancelled: AtomicBool::new(false),
        state: Mutex::new(LeaseState {
            active_leases: 0,
            closing: false,
        }),
    });
    s.entries.insert(token, entry);
    Ok(PrepareOutcome {
        token,
        diagnostics_bytes,
    })
}

fn diagnostics_arc(token: u64) -> Result<Arc<Vec<u8>>, i32> {
    if token == 0 {
        return Err(ABSENT);
    }
    let entry = {
        let s = store()?;
        s.entries.get(&token).cloned().ok_or(ABSENT)?
    };
    let state = entry.state.lock().map_err(|_| POISONED)?;
    if state.closing || entry.cancelled.load(Ordering::Acquire) {
        return Err(CANCELLED);
    }
    Ok(Arc::clone(&entry.plan_bytes))
}

/// Safe Rust API: query immutable diagnostics/plan bytes for `token`.
pub fn diagnostics(token: u64) -> Result<Vec<u8>, i32> {
    diagnostics_arc(token).map(|bytes| (*bytes).clone())
}

/// Safe Rust API: release/close `token` with close-and-drain `BUSY` semantics.
pub fn release(token: u64) -> i32 {
    if token == 0 {
        return ABSENT;
    }
    // Never hold STORE across `entry.state.lock()` so stalled writes on one
    // token cannot block operations on unrelated tokens.
    let entry = {
        let s = match store() {
            Ok(guard) => guard,
            Err(status) => return status,
        };
        let Some(entry) = s.entries.get(&token).cloned() else {
            return ABSENT;
        };
        entry
    };
    let active = {
        let Ok(mut state) = entry.state.lock() else {
            return POISONED;
        };
        state.closing = true;
        entry.cancelled.store(true, Ordering::Release);
        state.active_leases
    };
    if active > 0 {
        return BUSY;
    }
    let mut s = match store() {
        Ok(guard) => guard,
        Err(status) => return status,
    };
    if s.entries
        .get(&token)
        .is_some_and(|cur| Arc::ptr_eq(cur, &entry))
    {
        s.entries.remove(&token);
    }
    OK
}

fn validate_dest_path(path_str: &str) -> Result<&Path, i32> {
    if path_str.is_empty() || path_str.bytes().any(|b| b == 0) {
        return Err(INVALID);
    }
    let path = Path::new(path_str);
    if path.as_os_str().is_empty() {
        return Err(INVALID);
    }
    Ok(path)
}

fn validate_3dm_bytes(bytes: &[u8]) -> Result<(), i32> {
    if bytes.len() < 32 || bytes.len() > MAX_ARCHIVE_BYTES {
        return Err(CORRUPT);
    }
    if !bytes.starts_with(SIGNATURE_3DM) {
        return Err(CORRUPT);
    }
    Ok(())
}

fn temp_path_for(dest: &Path, token: u64) -> PathBuf {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let tmp_name = format!(".nwsa-tmp-{pid}-{token}-{seq}");
    match dest.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(tmp_name),
        _ => PathBuf::from(tmp_name),
    }
}

fn write_atomic_3dm(
    entry: &ArchiveEntry,
    token: u64,
    dest: &Path,
    bytes: &[u8],
) -> Result<(), i32> {
    validate_3dm_bytes(bytes)?;
    if entry.cancelled.load(Ordering::Acquire) {
        return Err(CANCELLED);
    }
    let tmp = temp_path_for(dest, token);
    let Ok(mut f) = OpenOptions::new().write(true).create_new(true).open(&tmp) else {
        // Do not unlink `tmp` when `create_new` fails (e.g. if path somehow already existed).
        return Err(IO_ERROR);
    };
    let write_res = (|| -> std::io::Result<()> {
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        Ok(())
    })();
    if write_res.is_err() {
        let _ = fs::remove_file(&tmp);
        return Err(IO_ERROR);
    }
    let Ok(state) = entry.state.lock() else {
        let _ = fs::remove_file(&tmp);
        return Err(POISONED);
    };
    if state.closing || entry.cancelled.load(Ordering::Acquire) {
        drop(state);
        let _ = fs::remove_file(&tmp);
        return Err(CANCELLED);
    }
    if fs::rename(&tmp, dest).is_err() {
        drop(state);
        let _ = fs::remove_file(&tmp);
        return Err(IO_ERROR);
    }
    Ok(())
}

/// Safe Rust API: write pre-built 3DM bytes atomically under an active token lease.
pub fn write_bytes(
    token: u64,
    dest_path: &str,
    archive_bytes: &[u8],
    check_revision: Option<u64>,
) -> Result<(), i32> {
    if token == 0 {
        return Err(ABSENT);
    }
    let dest = validate_dest_path(dest_path)?;
    let entry = {
        let s = store()?;
        s.entries.get(&token).cloned().ok_or(ABSENT)?
    };
    let _lease = {
        let mut state = entry.state.lock().map_err(|_| POISONED)?;
        if state.closing || entry.cancelled.load(Ordering::Acquire) {
            return Err(CANCELLED);
        }
        if let Some(expected) = check_revision {
            if expected != entry.source_revision {
                return Err(STALE);
            }
        }
        state.active_leases = state.active_leases.checked_add(1).ok_or(LIMIT)?;
        LeaseGuard {
            entry: Arc::clone(&entry),
        }
    };
    write_atomic_3dm(&entry, token, dest, archive_bytes)
}

// ---------------------------------------------------------------- C ABI Validation Helpers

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

fn mut_span_is_valid(pointer: *mut u8, count: usize) -> bool {
    if count == 0 {
        return true;
    }
    if pointer.is_null() {
        return false;
    }
    count <= isize::MAX as usize && (pointer as usize).checked_add(count).is_some()
}

fn ranges_overlap(a: usize, a_len: usize, b: usize, b_len: usize) -> bool {
    a_len != 0 && b_len != 0 && a < b.saturating_add(b_len) && b < a.saturating_add(a_len)
}

fn check_array_span<T>(
    ptr: *const T,
    count: u64,
    byte_len: u64,
    max_count: usize,
) -> Result<usize, i32> {
    let elem_size = std::mem::size_of::<T>() as u64;
    let Some(expected_bytes) = count.checked_mul(elem_size) else {
        return Err(LIMIT);
    };
    if expected_bytes != byte_len {
        return Err(INVALID);
    }
    let Ok(n) = usize::try_from(count) else {
        return Err(LIMIT);
    };
    if n > max_count {
        return Err(LIMIT);
    }
    if !span_is_valid(ptr, n) {
        return Err(INVALID);
    }
    Ok(n)
}

fn read_bytes<'a>(ptr: *const u8, len: u64, max_len: usize) -> Result<&'a [u8], i32> {
    let Ok(n) = usize::try_from(len) else {
        return Err(LIMIT);
    };
    if n > max_len {
        return Err(LIMIT);
    }
    if !span_is_valid(ptr, n) {
        return Err(INVALID);
    }
    if n == 0 {
        return Ok(&[]);
    }
    // SAFETY: `span_is_valid` checked non-null, bounds, and non-wrap.
    Ok(unsafe { std::slice::from_raw_parts(ptr, n) })
}

fn read_utf8(ptr: *const u8, len: u64, max_len: usize) -> Result<String, i32> {
    let bytes = read_bytes(ptr, len, max_len)?;
    std::str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|_| INVALID)
}

fn collect_input_spans_and_spec(
    req: &PrepareRequestV1,
    write_spans: &[(usize, usize)],
) -> Result<PrepareSpec, i32> {
    let check_no_alias = |addr: usize, len: usize| -> Result<(), i32> {
        for &(w_addr, w_len) in write_spans {
            if ranges_overlap(addr, len, w_addr, w_len) {
                return Err(INVALID);
            }
        }
        Ok(())
    };

    // Selected UUIDs (16 bytes each)
    let Some(sel_bytes) = req.selected_count.checked_mul(16) else {
        return Err(LIMIT);
    };
    if sel_bytes != req.selected_byte_len {
        return Err(INVALID);
    }
    let Ok(sel_count) = usize::try_from(req.selected_count) else {
        return Err(LIMIT);
    };
    if sel_count > MAX_SELECTED {
        return Err(LIMIT);
    }
    let sel_byte_len = sel_count.checked_mul(16).ok_or(LIMIT)?;
    if !span_is_valid(req.selected_uuids, sel_byte_len) {
        return Err(INVALID);
    }
    check_no_alias(req.selected_uuids as usize, sel_byte_len)?;

    let obj_count = check_array_span(
        req.objects,
        req.object_count,
        req.object_byte_len,
        MAX_OBJECTS,
    )?;
    check_no_alias(
        req.objects as usize,
        obj_count * std::mem::size_of::<ObjectInputV1>(),
    )?;

    let layer_count =
        check_array_span(req.layers, req.layer_count, req.layer_byte_len, MAX_LAYERS)?;
    check_no_alias(
        req.layers as usize,
        layer_count * std::mem::size_of::<LayerInputV1>(),
    )?;

    let comp_count = check_array_span(
        req.components,
        req.component_count,
        req.component_byte_len,
        MAX_COMPONENTS,
    )?;
    check_no_alias(
        req.components as usize,
        comp_count * std::mem::size_of::<ComponentInputV1>(),
    )?;

    let grp_count = check_array_span(
        req.object_groups,
        req.object_group_count,
        req.object_group_byte_len,
        MAX_EDGES,
    )?;
    check_no_alias(
        req.object_groups as usize,
        grp_count * std::mem::size_of::<ObjectGroupV1>(),
    )?;

    let idef_count = check_array_span(
        req.idef_members,
        req.idef_member_count,
        req.idef_member_byte_len,
        MAX_EDGES,
    )?;
    check_no_alias(
        req.idef_members as usize,
        idef_count * std::mem::size_of::<IdefMemberV1>(),
    )?;

    let mut selected_uuids = Vec::with_capacity(sel_count);
    if sel_byte_len > 0 {
        // SAFETY: validated span above.
        let raw = unsafe { std::slice::from_raw_parts(req.selected_uuids, sel_byte_len) };
        for chunk in raw.chunks_exact(16) {
            let id: Uuid16 = chunk.try_into().map_err(|_| INVALID)?;
            selected_uuids.push(id);
        }
    }

    let mut total_input_bytes: usize = 0;
    let mut charge_budget = |bytes: usize| -> Result<(), i32> {
        total_input_bytes = total_input_bytes
            .checked_add(bytes)
            .filter(|&n| n <= MAX_PLAN_BYTES)
            .ok_or(LIMIT)?;
        Ok(())
    };

    let mut objects = Vec::with_capacity(obj_count);
    if obj_count > 0 {
        // SAFETY: validated span above.
        let raw_objs = unsafe { std::slice::from_raw_parts(req.objects, obj_count) };
        for o in raw_objs {
            if o.abi_version != ABI_VERSION || o.record_size != OBJECT_INPUT_SIZE {
                return Err(INVALID);
            }
            let mk_len = usize::try_from(o.master_key_len).map_err(|_| LIMIT)?;
            let rc_len = usize::try_from(o.recipe_json_len).map_err(|_| LIMIT)?;
            let auth_len = usize::try_from(o.authority_bytes_len).map_err(|_| LIMIT)?;
            let us_len = usize::try_from(o.user_strings_len).map_err(|_| LIMIT)?;
            check_no_alias(o.master_key as usize, mk_len)?;
            check_no_alias(o.recipe_json as usize, rc_len)?;
            check_no_alias(o.authority_bytes as usize, auth_len)?;
            check_no_alias(o.user_strings_utf8 as usize, us_len)?;

            charge_budget(mk_len)?;
            charge_budget(rc_len)?;
            charge_budget(auth_len)?;
            charge_budget(us_len)?;

            let master_key = read_utf8(o.master_key, o.master_key_len, MAX_STRING_BYTES)?;
            let recipe_json = read_utf8(o.recipe_json, o.recipe_json_len, MAX_STRING_BYTES)?;
            let authority_bytes = read_bytes(
                o.authority_bytes,
                o.authority_bytes_len,
                MAX_AUTHORITY_BYTES,
            )?
            .to_vec();
            let user_strings_utf8 =
                read_utf8(o.user_strings_utf8, o.user_strings_len, MAX_STRING_BYTES)?;

            objects.push(ObjectSpec {
                uuid: o.uuid,
                layer_uuid: o.layer_uuid,
                material_uuid: o.material_uuid,
                linetype_uuid: o.linetype_uuid,
                dimstyle_uuid: o.dimstyle_uuid,
                instance_def_uuid: o.instance_def_uuid,
                hatch_pattern_uuid: o.hatch_pattern_uuid,
                texture_mapping_uuid: o.texture_mapping_uuid,
                section_style_uuid: o.section_style_uuid,
                source_layer_index: o.source_layer_index,
                source_material_index: o.source_material_index,
                source_linetype_index: o.source_linetype_index,
                representation: o.representation,
                authority_kind: o.authority_kind,
                flags: o.flags,
                master_generation: o.master_generation,
                paired_object_uuid: o.paired_object_uuid,
                authority_sha256: o.authority_sha256,
                master_key,
                recipe_json,
                authority_bytes,
                user_strings_utf8,
            });
        }
    }

    let mut layers = Vec::with_capacity(layer_count);
    if layer_count > 0 {
        // SAFETY: validated span above.
        let raw_layers = unsafe { std::slice::from_raw_parts(req.layers, layer_count) };
        for l in raw_layers {
            if l.abi_version != ABI_VERSION || l.record_size != LAYER_INPUT_SIZE {
                return Err(INVALID);
            }
            let name_len = usize::try_from(l.name_len).map_err(|_| LIMIT)?;
            check_no_alias(l.name_utf8 as usize, name_len)?;
            charge_budget(name_len)?;
            let name = read_utf8(l.name_utf8, l.name_len, MAX_STRING_BYTES)?;
            layers.push(LayerSpec {
                uuid: l.uuid,
                parent_layer_uuid: l.parent_layer_uuid,
                material_uuid: l.material_uuid,
                linetype_uuid: l.linetype_uuid,
                section_style_uuid: l.section_style_uuid,
                source_index: l.source_index,
                source_linetype_index: l.source_linetype_index,
                name,
            });
        }
    }

    let mut components = Vec::with_capacity(comp_count);
    if comp_count > 0 {
        // SAFETY: validated span above.
        let raw_comps = unsafe { std::slice::from_raw_parts(req.components, comp_count) };
        for c in raw_comps {
            if c.abi_version != ABI_VERSION || c.record_size != COMPONENT_INPUT_SIZE {
                return Err(INVALID);
            }
            let name_len = usize::try_from(c.name_len).map_err(|_| LIMIT)?;
            check_no_alias(c.name_utf8 as usize, name_len)?;
            charge_budget(name_len)?;
            let name = read_utf8(c.name_utf8, c.name_len, MAX_STRING_BYTES)?;
            components.push(ComponentSpec {
                table_kind: c.table_kind,
                source_index: c.source_index,
                uuid: c.uuid,
                parent_uuid: c.parent_uuid,
                extra_uuid: c.extra_uuid,
                name,
            });
        }
    }

    let mut object_groups = Vec::with_capacity(grp_count);
    if grp_count > 0 {
        // SAFETY: validated span above.
        let raw_grps = unsafe { std::slice::from_raw_parts(req.object_groups, grp_count) };
        for g in raw_grps {
            if g.abi_version != ABI_VERSION || g.record_size != OBJECT_GROUP_SIZE {
                return Err(INVALID);
            }
            object_groups.push((g.object_uuid, g.group_uuid));
        }
    }

    let mut idef_members = Vec::with_capacity(idef_count);
    if idef_count > 0 {
        // SAFETY: validated span above.
        let raw_idefs = unsafe { std::slice::from_raw_parts(req.idef_members, idef_count) };
        for m in raw_idefs {
            if m.abi_version != ABI_VERSION || m.record_size != IDEF_MEMBER_SIZE {
                return Err(INVALID);
            }
            idef_members.push((m.instance_def_uuid, m.member_object_uuid));
        }
    }

    Ok(PrepareSpec {
        source_revision: req.source_revision,
        selected_uuids,
        objects,
        layers,
        components,
        object_groups,
        idef_members,
    })
}

fn write_diag_output(
    diag_bytes: &[u8],
    diag_output: *mut u8,
    diag_capacity: usize,
    diag_required: *mut usize,
) {
    if !diag_required.is_null() {
        // SAFETY: caller provided aligned non-overlapping `diag_required`.
        unsafe { *diag_required = diag_bytes.len() };
    }
    if !diag_output.is_null() && diag_bytes.len() <= diag_capacity {
        // SAFETY: capacity and non-overlap validated before prepare ran.
        unsafe {
            std::ptr::copy_nonoverlapping(diag_bytes.as_ptr(), diag_output, diag_bytes.len())
        };
    }
}

struct SinkState<'a> {
    entry: &'a ArchiveEntry,
    buffer: Vec<u8>,
    error: i32,
}

unsafe extern "C" fn sink_trampoline(sink_ctx: *mut u8, bytes: *const u8, len: usize) -> i32 {
    if sink_ctx.is_null() {
        return INVALID;
    }
    let state = &mut *(sink_ctx as *mut SinkState<'_>);
    if state.entry.cancelled.load(Ordering::Acquire) {
        state.error = CANCELLED;
        return CANCELLED;
    }
    if len == 0 {
        return OK;
    }
    if bytes.is_null() {
        state.error = INVALID;
        return INVALID;
    }
    let Some(new_len) = state.buffer.len().checked_add(len) else {
        state.error = LIMIT;
        return LIMIT;
    };
    if new_len > MAX_ARCHIVE_BYTES {
        state.error = LIMIT;
        return LIMIT;
    }
    let res = catch_unwind(AssertUnwindSafe(|| {
        let slice = std::slice::from_raw_parts(bytes, len);
        state.buffer.extend_from_slice(slice);
    }));
    if res.is_err() {
        state.error = PANIC;
        return PANIC;
    }
    OK
}

// ---------------------------------------------------------------- C ABI Exports

/// Prepare an immutable selected-archive closure token and diagnostics.
///
/// # Safety
/// Caller owns `request`, `token`, optional `diag_output[..diag_capacity]`, and
/// optional `diag_required` with no aliasing across inputs and outputs.
#[no_mangle]
pub unsafe extern "C" fn narwhal_selected_archive_prepare_v1(
    request: *const PrepareRequestV1,
    token: *mut u64,
    diag_output: *mut u8,
    diag_capacity: usize,
    diag_required: *mut usize,
) -> i32 {
    if request.is_null() || token.is_null() {
        return INVALID;
    }
    if !(request as usize).is_multiple_of(std::mem::align_of::<PrepareRequestV1>())
        || !(token as usize).is_multiple_of(std::mem::align_of::<u64>())
    {
        return INVALID;
    }
    if !mut_span_is_valid(diag_output, diag_capacity) {
        return INVALID;
    }
    if !diag_required.is_null()
        && !(diag_required as usize).is_multiple_of(std::mem::align_of::<usize>())
    {
        return INVALID;
    }

    let (abi_version, record_size) = (
        std::ptr::read_unaligned(request.cast::<u32>()),
        std::ptr::read_unaligned(request.cast::<u32>().add(1)),
    );
    if abi_version != ABI_VERSION || record_size != PREPARE_REQUEST_SIZE {
        return INVALID;
    }
    let req = std::ptr::read(request);

    let mut write_spans = vec![(token as usize, std::mem::size_of::<u64>())];
    if !diag_output.is_null() && diag_capacity > 0 {
        write_spans.push((diag_output as usize, diag_capacity));
    }
    if !diag_required.is_null() {
        write_spans.push((diag_required as usize, std::mem::size_of::<usize>()));
    }
    // Check write-write aliasing and request-write aliasing.
    for (i, &(addr, len)) in write_spans.iter().enumerate() {
        if ranges_overlap(request as usize, PREPARE_REQUEST_SIZE as usize, addr, len) {
            return INVALID;
        }
        if let Some(rest) = write_spans.get(i + 1..) {
            for &(other_addr, other_len) in rest {
                if ranges_overlap(addr, len, other_addr, other_len) {
                    return INVALID;
                }
            }
        }
    }

    if !diag_required.is_null() {
        *diag_required = 0;
    }

    let spec = match catch_unwind(AssertUnwindSafe(|| {
        collect_input_spans_and_spec(&req, &write_spans)
    })) {
        Ok(Ok(spec)) => spec,
        Ok(Err(status)) => return status,
        Err(_) => return PANIC,
    };

    let res = catch_unwind(AssertUnwindSafe(|| prepare(&spec)));

    match res {
        Ok(Ok(outcome)) => {
            write_diag_output(
                &outcome.diagnostics_bytes,
                diag_output,
                diag_capacity,
                diag_required,
            );
            *token = outcome.token;
            OK
        }
        Ok(Err(err)) => {
            if !err.diagnostics_bytes.is_empty() {
                write_diag_output(
                    &err.diagnostics_bytes,
                    diag_output,
                    diag_capacity,
                    diag_required,
                );
            }
            err.status
        }
        Err(_) => PANIC,
    }
}

/// Write an admitted selected archive atomically to `request.destination_path`.
///
/// # Safety
/// `request` and its borrowed spans must remain valid for the duration of the call;
/// `emitter` (if non-null) is invoked strictly outside Rust locks.
#[no_mangle]
pub unsafe extern "C" fn narwhal_selected_archive_write_v1(
    token: u64,
    request: *const WriteRequestV1,
) -> i32 {
    if token == 0 {
        return ABSENT;
    }
    if request.is_null()
        || !(request as usize).is_multiple_of(std::mem::align_of::<WriteRequestV1>())
    {
        return INVALID;
    }
    let (abi_version, record_size) = (
        std::ptr::read_unaligned(request.cast::<u32>()),
        std::ptr::read_unaligned(request.cast::<u32>().add(1)),
    );
    if abi_version != ABI_VERSION || record_size != WRITE_REQUEST_SIZE {
        return INVALID;
    }
    let req = std::ptr::read(request);

    let res = catch_unwind(AssertUnwindSafe(|| -> Result<(), i32> {
        let dest_str = read_utf8(
            req.destination_path,
            req.destination_path_len,
            MAX_STRING_BYTES,
        )?;
        let dest = validate_dest_path(&dest_str)?;
        let check_rev = if (req.flags & WRITE_CHECK_REVISION) != 0 {
            Some(req.expected_source_revision)
        } else {
            None
        };

        let has_emitter = req.emitter.is_some();
        let has_bytes = req.archive_bytes_len > 0 || !req.archive_bytes.is_null();
        if has_emitter && has_bytes {
            return Err(INVALID);
        }
        if !has_emitter && req.archive_bytes_len == 0 {
            return Err(INVALID);
        }

        let prebuilt = if !has_emitter {
            read_bytes(req.archive_bytes, req.archive_bytes_len, MAX_ARCHIVE_BYTES)?.to_vec()
        } else {
            Vec::new()
        };

        let entry = {
            let s = store()?;
            s.entries.get(&token).cloned().ok_or(ABSENT)?
        };

        let _lease = {
            let mut state = entry.state.lock().map_err(|_| POISONED)?;
            if state.closing || entry.cancelled.load(Ordering::Acquire) {
                return Err(CANCELLED);
            }
            if let Some(expected) = check_rev {
                if expected != entry.source_revision {
                    return Err(STALE);
                }
            }
            state.active_leases = state.active_leases.checked_add(1).ok_or(LIMIT)?;
            LeaseGuard {
                entry: Arc::clone(&entry),
            }
        };

        let payload = if let Some(emit) = req.emitter {
            let plan = Arc::clone(&entry.plan_bytes);
            let mut sink_state = SinkState {
                entry: &entry,
                buffer: Vec::new(),
                error: OK,
            };
            let rc = emit(
                req.emitter_ctx,
                plan.as_ptr(),
                plan.len(),
                Some(sink_trampoline),
                (&mut sink_state as *mut SinkState<'_>).cast::<u8>(),
            );
            if entry.cancelled.load(Ordering::Acquire) || sink_state.error == CANCELLED {
                return Err(CANCELLED);
            }
            if rc != OK {
                return Err(rc);
            }
            if sink_state.error != OK {
                return Err(sink_state.error);
            }
            sink_state.buffer
        } else {
            prebuilt
        };

        write_atomic_3dm(&entry, token, dest, &payload)
    }));

    match res {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Read immutable closure diagnostics/plan bytes for `token`.
///
/// # Safety
/// `output` addresses `capacity` writable bytes (or is null with `capacity == 0`).
#[no_mangle]
pub unsafe extern "C" fn narwhal_selected_archive_diagnostics_v1(
    token: u64,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if !mut_span_is_valid(output, capacity) {
        return -(INVALID as i64);
    }
    let res = catch_unwind(AssertUnwindSafe(|| diagnostics_arc(token)));
    match res {
        Ok(Ok(bytes)) => {
            if bytes.len() <= capacity && !output.is_null() {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
            }
            bytes.len() as i64
        }
        Ok(Err(status)) => -(status as i64),
        Err(_) => -(PANIC as i64),
    }
}

/// Close and drain `token`, freeing it once no active leases remain.
/// Returns `BUSY` (15) without freeing if an active lease is in flight.
#[no_mangle]
pub extern "C" fn narwhal_selected_archive_release_v1(token: u64) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| release(token))) {
        Ok(status) => status,
        Err(_) => PANIC,
    }
}
