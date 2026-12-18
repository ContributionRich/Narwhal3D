// SPDX-License-Identifier: GPL-3.0-or-later
//! Native STL/OBJ mesh export job admission and file worker (#678, OURS policy).
//!
//! Admits owned Mesh records only: UUID, UTF-8/Latin-1 name, finite vertex
//! coordinates, bounded face arities (3 or 4) and in-range indices, and explicit
//! format/options (`tolerance > 0`, `0 < angle_deg <= 180`). Borrowed arrays and
//! strings are validated and copied (frozen) before `start_v1` returns so callers
//! may immediately drop source buffers.
//!
//! Exact-solid requests (`OBJECT_KIND_EXACT_SOLID`) have no native tessellation
//! service in v1 and refuse by UUID before target replacement, leaving any
//! existing destination file untouched (`KEEP`) with zero Python callbacks or
//! proxy fallbacks. File encoding reuses `narwhal_pure_core_stl_encode_owned` and
//! `narwhal_pure_core_obj_size`/`obj_encode`/`obj_encode_into`.

use crate::master_store;
use narwhal_pure_core::{
    obj::{narwhal_pure_core_obj_encode_into, narwhal_pure_core_obj_size},
    stl::{narwhal_pure_core_stl_encode_owned, narwhal_pure_core_stl_size_owned},
};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{self, Write},
    mem::{align_of, size_of},
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
};

pub const ABI_VERSION: u32 = 1;

pub const FORMAT_STL_BINARY: u32 = 1;
pub const FORMAT_STL_ASCII: u32 = 2;
pub const FORMAT_OBJ: u32 = 3;

pub const OBJECT_KIND_MESH: u32 = 1;
pub const OBJECT_KIND_EXACT_SOLID: u32 = 2;

pub const STATE_PENDING: u32 = 1;
pub const STATE_RUNNING: u32 = 2;
pub const STATE_COMPLETED: u32 = 3;
pub const STATE_FAILED: u32 = 4;
pub const STATE_CANCELLED: u32 = 5;

pub const OK: i32 = master_store::OK;
pub const ABSENT: i32 = master_store::ABSENT;
pub const INVALID: i32 = master_store::INVALID;
pub const LIMIT: i32 = master_store::LIMIT;
pub const PANIC: i32 = master_store::PANIC;
pub const POISONED: i32 = master_store::POISONED;
pub const REFUSED: i32 = 15;
pub const BUSY: i32 = 16;
pub const CANCELLED: i32 = 17;
pub const IO_ERROR: i32 = 18;

pub const RESULT_HEADER_SIZE: usize = 72;

// OURS: admission bounds for this mesh export job worker.
const MAX_JOBS: usize = 256;
const MAX_OBJECTS: usize = 65_536;
const MAX_VERTICES: usize = 2_000_000;
const MAX_FACES: usize = 2_000_000;
const MAX_FACE_INDICES: usize = 8_000_000;
const MAX_TRIANGLES: usize = 2_000_000;
const MAX_NAME_BYTES: usize = 64 * 1024;
const MAX_TOTAL_NAME_BYTES: usize = 4 * 1024 * 1024;
const MAX_PATH_BYTES: usize = 8192;
const MAX_UNIT_BYTES: usize = 64;
const MAX_OUTPUT_BYTES: usize = 512 * 1024 * 1024;
const MAX_TOTAL_RETAINED_BYTES: usize = 512 * 1024 * 1024;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NarwhalMeshExportObjectV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub kind: u32,
    pub flags: u32,
    pub uuid: [u8; 16],
    pub name: *const u8,
    pub name_len: usize,
    pub vertices: *const f64,
    pub vertex_count: usize,
    pub face_arities: *const u32,
    pub face_count: usize,
    pub face_indices: *const i32,
    pub face_index_count: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NarwhalMeshExportJobStartV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub format: u32,
    pub flags: u32,
    pub tolerance: f64,
    pub angle_deg: f64,
    pub output_path: *const u8,
    pub output_path_len: usize,
    pub unit_name: *const u8,
    pub unit_name_len: usize,
    pub objects: *const NarwhalMeshExportObjectV1,
    pub object_count: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NarwhalMeshExportJobStatusV1 {
    pub abi_version: u32,
    pub record_size: u32,
    pub state: u32,
    pub result_status: i32,
    pub closing: u32,
    pub reserved: u32,
    pub object_count: u64,
    pub triangle_count: u64,
    pub refused_count: u64,
    pub payload_bytes: u64,
}

const START_SIZE: u32 = size_of::<NarwhalMeshExportJobStartV1>() as u32;
const OBJECT_SIZE: u32 = size_of::<NarwhalMeshExportObjectV1>() as u32;
const STATUS_SIZE: u32 = size_of::<NarwhalMeshExportJobStatusV1>() as u32;

#[derive(Clone)]
struct FrozenMesh {
    name_latin1: Vec<u8>,
    vertices: Vec<f64>,
    vertex_count: usize,
    face_arities: Vec<u32>,
    face_indices: Vec<i32>,
}

#[derive(Clone)]
enum FrozenObject {
    Mesh(FrozenMesh),
    ExactSolid([u8; 16]),
}

struct FrozenJob {
    token: u64,
    format: u32,
    tolerance: f64,
    angle_deg: f64,
    output_path: Option<PathBuf>,
    unit_name: String,
    objects: Vec<FrozenObject>,
    reserved_budget: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CommitPhase {
    Open,
    Cancelled,
    Committed,
}

struct JobState {
    state: u32,
    result_status: i32,
    object_count: u64,
    triangle_count: u64,
    refused_count: u64,
    payload_bytes: u64,
    active_leases: usize,
    reserved_bytes: usize,
    serialized: Option<Arc<[u8]>>,
    worker: Option<JoinHandle<()>>,
}

struct JobSlot {
    cancelled: AtomicBool,
    closing: AtomicBool,
    commit_gate: Mutex<CommitPhase>,
    inner: Mutex<JobState>,
}

struct JobStore {
    next_token: u64,
    retained_bytes: usize,
    jobs: HashMap<u64, Arc<JobSlot>>,
}

static JOBS: OnceLock<Mutex<JobStore>> = OnceLock::new();
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[cfg(test)]
type PauseHook = Arc<dyn Fn() + Send + Sync>;

#[cfg(test)]
static TEST_WORKER_HOOK: OnceLock<Mutex<Option<PauseHook>>> = OnceLock::new();

#[cfg(test)]
fn run_test_worker_hook() {
    let hook = TEST_WORKER_HOOK
        .get_or_init(|| Mutex::new(None))
        .lock()
        .ok()
        .and_then(|g| g.clone());
    if let Some(h) = hook {
        h();
    }
}

fn jobs() -> Result<std::sync::MutexGuard<'static, JobStore>, i32> {
    JOBS.get_or_init(|| {
        Mutex::new(JobStore {
            next_token: 1,
            retained_bytes: 0,
            jobs: HashMap::new(),
        })
    })
    .lock()
    .map_err(|_| POISONED)
}

fn raw_span_is_valid<T>(ptr: *const T, count: usize) -> bool {
    if count == 0 {
        return true;
    }
    if ptr.is_null() || !(ptr as usize).is_multiple_of(align_of::<T>()) {
        return false;
    }
    let Some(bytes) = count.checked_mul(size_of::<T>()) else {
        return false;
    };
    bytes <= isize::MAX as usize && (ptr as usize).checked_add(bytes).is_some()
}

fn ranges_overlap(first: usize, first_len: usize, second: usize, second_len: usize) -> bool {
    first_len != 0
        && second_len != 0
        && first < second.saturating_add(second_len)
        && second < first.saturating_add(first_len)
}

fn span_bytes_len<T>(count: usize) -> Result<usize, i32> {
    count.checked_mul(size_of::<T>()).ok_or(LIMIT)
}

unsafe fn checked_const_slice<'a, T>(
    ptr: *const T,
    count: usize,
    token_addr: usize,
) -> Result<&'a [T], i32> {
    let bytes = span_bytes_len::<T>(count)?;
    if !raw_span_is_valid(ptr, count) {
        return Err(INVALID);
    }
    if ranges_overlap(token_addr, size_of::<u64>(), ptr as usize, bytes) {
        return Err(INVALID);
    }
    if count == 0 {
        return Ok(&[]);
    }
    // SAFETY: validated non-null, aligned, bounded, non-overlapping with output.
    Ok(unsafe { std::slice::from_raw_parts(ptr, count) })
}

fn encode_latin1_safe(bytes: &[u8], default: &[u8]) -> Result<Vec<u8>, i32> {
    if bytes.len() > MAX_NAME_BYTES {
        return Err(LIMIT);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| INVALID)?;
    if text.chars().any(|c| matches!(c, '\0' | '\r' | '\n')) {
        return Err(INVALID);
    }
    if text.is_empty() {
        return Ok(default.to_vec());
    }
    let mut out = Vec::with_capacity(text.chars().count());
    for ch in text.chars() {
        let code = ch as u32;
        if code > 0xFF {
            return Err(INVALID);
        }
        out.push(code as u8);
    }
    Ok(out)
}

fn parse_unit_name(bytes: &[u8]) -> Result<String, i32> {
    if bytes.len() > MAX_UNIT_BYTES {
        return Err(LIMIT);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| INVALID)?;
    if text.chars().any(|c| c.is_control()) {
        return Err(INVALID);
    }
    if text.is_empty() {
        Ok("Millimeters".to_string())
    } else {
        Ok(text.to_string())
    }
}

fn parse_output_path(bytes: &[u8]) -> Result<Option<PathBuf>, i32> {
    if bytes.is_empty() {
        return Ok(None);
    }
    if bytes.len() > MAX_PATH_BYTES {
        return Err(LIMIT);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| INVALID)?;
    if text.contains('\0') {
        return Err(INVALID);
    }
    let path = PathBuf::from(text);
    let has_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| !n.is_empty());
    if !has_name {
        return Err(INVALID);
    }
    let anchored = if path.is_absolute() {
        path
    } else {
        std::env::current_dir().map_err(|_| IO_ERROR)?.join(path)
    };
    Ok(Some(anchored))
}

fn format_uuid_hex(uuid: &[u8; 16]) -> String {
    let mut out = String::with_capacity(36);
    for (idx, byte) in uuid.iter().enumerate() {
        if matches!(idx, 4 | 6 | 8 | 10) {
            out.push('-');
        }
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn format_g(value: f64) -> String {
    if value == 0.0 {
        return "0".to_string();
    }
    let s = format!("{value:.5e}");
    let Some((mantissa, exp_str)) = s.split_once('e') else {
        return format!("{value}");
    };
    let Ok(exp) = exp_str.parse::<i32>() else {
        return format!("{value}");
    };
    let negative = mantissa.starts_with('-');
    let digits: String = mantissa.chars().filter(|c| c.is_ascii_digit()).collect();
    let mut out = String::new();
    if negative {
        out.push('-');
    }
    if !(-4..6).contains(&exp) {
        let mut frac = digits.get(1..).unwrap_or("").to_string();
        while frac.ends_with('0') {
            frac.pop();
        }
        if let Some(first) = digits.chars().next() {
            out.push(first);
        }
        if !frac.is_empty() {
            out.push('.');
            out.push_str(&frac);
        }
        use std::fmt::Write as _;
        let _ = write!(out, "e{exp:+03}");
        return out;
    }
    let int_len = (exp + 1).max(0) as usize;
    let (int_part, mut frac_part) = if int_len > 0 {
        let split = int_len.min(digits.len());
        let mut ip = digits.get(..split).unwrap_or("").to_string();
        while ip.len() < int_len {
            ip.push('0');
        }
        (ip, digits.get(split..).unwrap_or("").to_string())
    } else {
        let lead = (-exp - 1).max(0) as usize;
        ("0".to_string(), format!("{}{}", "0".repeat(lead), digits))
    };
    while frac_part.ends_with('0') {
        frac_part.pop();
    }
    out.push_str(&int_part);
    if !frac_part.is_empty() {
        out.push('.');
        out.push_str(&frac_part);
    }
    out
}

fn freeze_and_validate(
    req: &NarwhalMeshExportJobStartV1,
    token_addr: usize,
) -> Result<FrozenJob, i32> {
    if !matches!(
        req.format,
        FORMAT_STL_BINARY | FORMAT_STL_ASCII | FORMAT_OBJ
    ) || req.flags != 0
    {
        return Err(INVALID);
    }
    if !req.tolerance.is_finite()
        || req.tolerance <= 0.0
        || !req.angle_deg.is_finite()
        || req.angle_deg <= 0.0
        || req.angle_deg > 180.0
    {
        return Err(INVALID);
    }
    if req.object_count == 0 {
        return Err(INVALID);
    }
    if req.object_count > MAX_OBJECTS {
        return Err(LIMIT);
    }

    // SAFETY: checked span validity & non-overlap with token before slicing.
    let path_bytes =
        unsafe { checked_const_slice(req.output_path, req.output_path_len, token_addr)? };
    let unit_bytes = unsafe { checked_const_slice(req.unit_name, req.unit_name_len, token_addr)? };
    let obj_bytes = span_bytes_len::<NarwhalMeshExportObjectV1>(req.object_count)?;
    if !raw_span_is_valid(req.objects, req.object_count)
        || ranges_overlap(
            token_addr,
            size_of::<u64>(),
            req.objects as usize,
            obj_bytes,
        )
    {
        return Err(INVALID);
    }

    let output_path = parse_output_path(path_bytes)?;
    let unit_name = parse_unit_name(unit_bytes)?;

    let mut seen_uuids: HashSet<[u8; 16]> = HashSet::with_capacity(req.object_count);
    let mut frozen: Vec<FrozenObject> = Vec::with_capacity(req.object_count);
    let mut total_verts: usize = 0;
    let mut total_faces: usize = 0;
    let mut total_face_indices: usize = 0;
    let mut total_tris: usize = 0;
    let mut total_name_bytes: usize = 0;

    for i in 0..req.object_count {
        // SAFETY: req.objects validated for alignment, non-null, and count span.
        let obj = unsafe { std::ptr::read(req.objects.add(i)) };
        if obj.abi_version != ABI_VERSION || obj.record_size != OBJECT_SIZE || obj.flags != 0 {
            return Err(INVALID);
        }
        if obj.uuid == [0u8; 16] || !seen_uuids.insert(obj.uuid) {
            return Err(INVALID);
        }
        if !matches!(obj.kind, OBJECT_KIND_MESH | OBJECT_KIND_EXACT_SOLID) {
            return Err(INVALID);
        }

        if obj.name_len > MAX_NAME_BYTES {
            return Err(LIMIT);
        }
        total_name_bytes = total_name_bytes
            .checked_add(obj.name_len.max(b"object".len()))
            .ok_or(LIMIT)?;
        if total_name_bytes > MAX_TOTAL_NAME_BYTES {
            return Err(LIMIT);
        }
        let name_slice = unsafe { checked_const_slice(obj.name, obj.name_len, token_addr)? };
        let _name_latin1 = encode_latin1_safe(name_slice, b"object")?;

        if obj.kind == OBJECT_KIND_EXACT_SOLID {
            if obj.vertex_count != 0 || obj.face_count != 0 || obj.face_index_count != 0 {
                return Err(INVALID);
            }
            frozen.push(FrozenObject::ExactSolid(obj.uuid));
            continue;
        }

        total_verts = total_verts.checked_add(obj.vertex_count).ok_or(LIMIT)?;
        total_faces = total_faces.checked_add(obj.face_count).ok_or(LIMIT)?;
        total_face_indices = total_face_indices
            .checked_add(obj.face_index_count)
            .ok_or(LIMIT)?;
        if total_verts > MAX_VERTICES
            || total_faces > MAX_FACES
            || total_face_indices > MAX_FACE_INDICES
        {
            return Err(LIMIT);
        }

        let coord_count = obj.vertex_count.checked_mul(3).ok_or(LIMIT)?;
        let verts_slice = unsafe { checked_const_slice(obj.vertices, coord_count, token_addr)? };
        let arities_slice =
            unsafe { checked_const_slice(obj.face_arities, obj.face_count, token_addr)? };
        let indices_slice =
            unsafe { checked_const_slice(obj.face_indices, obj.face_index_count, token_addr)? };

        // Geometry-safe coordinate validation independent of permissive file codecs.
        for &coord in verts_slice {
            if !coord.is_finite() {
                return Err(INVALID);
            }
            if req.format == FORMAT_STL_BINARY && !(coord as f32).is_finite() {
                return Err(INVALID);
            }
        }

        // Bounded face arity & index validation + triangle budget check.
        let mut idx_off: usize = 0;
        for &arity in arities_slice {
            if arity != 3 && arity != 4 {
                return Err(INVALID);
            }
            let arity_usize = arity as usize;
            let next_off = idx_off.checked_add(arity_usize).ok_or(INVALID)?;
            let Some(face) = indices_slice.get(idx_off..next_off) else {
                return Err(INVALID);
            };
            for &idx in face {
                let Ok(uidx) = usize::try_from(idx) else {
                    return Err(INVALID);
                };
                if uidx >= obj.vertex_count {
                    return Err(INVALID);
                }
            }
            let face_tris = if arity == 4 && face.get(2) != face.get(3) {
                2usize
            } else {
                1usize
            };
            total_tris = total_tris.checked_add(face_tris).ok_or(LIMIT)?;
            if total_tris > MAX_TRIANGLES {
                return Err(LIMIT);
            }
            idx_off = next_off;
        }
        if idx_off != obj.face_index_count {
            return Err(INVALID);
        }

        frozen.push(FrozenObject::Mesh(FrozenMesh {
            name_latin1: _name_latin1,
            vertices: verts_slice.to_vec(),
            vertex_count: obj.vertex_count,
            face_arities: arities_slice.to_vec(),
            face_indices: indices_slice.to_vec(),
        }));
    }

    let est_payload = match req.format {
        FORMAT_STL_BINARY => 84usize.saturating_add(50usize.saturating_mul(total_tris)),
        FORMAT_STL_ASCII => 128usize
            .saturating_add(2usize.saturating_mul(total_name_bytes))
            .saturating_add(384usize.saturating_mul(total_tris)),
        FORMAT_OBJ => {
            let max_idx_chars = (total_verts as u64).max(1).ilog10() as usize + 2;
            13usize
                .saturating_add(4usize.saturating_mul(req.object_count))
                .saturating_add(total_name_bytes)
                .saturating_add(80usize.saturating_mul(total_verts))
                .saturating_add(3usize.saturating_mul(total_tris))
                .saturating_add(max_idx_chars.saturating_mul(total_tris.saturating_mul(3)))
        }
        _ => return Err(INVALID),
    };
    let reserved_budget = RESULT_HEADER_SIZE
        .saturating_add(req.object_count.saturating_mul(16))
        .saturating_add(512)
        .saturating_add(est_payload.min(MAX_OUTPUT_BYTES));

    Ok(FrozenJob {
        token: 0,
        format: req.format,
        tolerance: req.tolerance,
        angle_deg: req.angle_deg,
        output_path,
        unit_name,
        objects: frozen,
        reserved_budget,
    })
}

fn triangulate_mesh(mesh: &FrozenMesh) -> Vec<[usize; 3]> {
    let mut tris = Vec::with_capacity(mesh.face_arities.len());
    let mut off = 0usize;
    for &arity in &mesh.face_arities {
        let arity_usize = arity as usize;
        let Some(slice) = mesh.face_indices.get(off..off + arity_usize) else {
            break;
        };
        off += arity_usize;
        if let (Some(&i0), Some(&i1), Some(&i2)) = (slice.first(), slice.get(1), slice.get(2)) {
            let (a, b, c) = (i0 as usize, i1 as usize, i2 as usize);
            tris.push([a, b, c]);
            if arity == 4
                && let Some(&i3) = slice.get(3)
            {
                let d = i3 as usize;
                if c != d {
                    tris.push([a, c, d]);
                }
            }
        }
    }
    tris
}

fn encode_stl(meshes: &[&FrozenMesh], binary: bool) -> Result<(Vec<u8>, u64), i32> {
    let mut coords: Vec<f64> = Vec::new();
    let mut tri_count: usize = 0;
    for mesh in meshes {
        let tris = triangulate_mesh(mesh);
        tri_count = tri_count.checked_add(tris.len()).ok_or(LIMIT)?;
        coords.reserve(tris.len().saturating_mul(9));
        for tri in tris {
            for vi in tri {
                let base = vi.checked_mul(3).ok_or(INVALID)?;
                let Some(xyz) = mesh.vertices.get(base..base + 3) else {
                    return Err(INVALID);
                };
                coords.extend_from_slice(xyz);
            }
        }
    }
    let name: &[u8] = if meshes.len() == 1 {
        meshes
            .first()
            .map(|m| m.name_latin1.as_slice())
            .unwrap_or(b"Narwhal 3D")
    } else {
        b"Narwhal 3D"
    };
    let binary_u8 = u8::from(binary);
    // SAFETY: coords and name are Rust-owned valid slices for the stated counts.
    let req_len = unsafe {
        narwhal_pure_core_stl_size_owned(
            if tri_count == 0 {
                std::ptr::null()
            } else {
                coords.as_ptr()
            },
            tri_count,
            if name.is_empty() {
                std::ptr::null()
            } else {
                name.as_ptr()
            },
            name.len(),
            binary_u8,
        )
    };
    if req_len < 0 {
        return Err(INVALID);
    }
    let Ok(out_len) = usize::try_from(req_len) else {
        return Err(LIMIT);
    };
    if out_len > MAX_OUTPUT_BYTES {
        return Err(LIMIT);
    }
    let mut out = vec![0u8; out_len];
    // SAFETY: out has exact size returned by narwhal_pure_core_stl_size_owned.
    let rc = unsafe {
        narwhal_pure_core_stl_encode_owned(
            if tri_count == 0 {
                std::ptr::null()
            } else {
                coords.as_ptr()
            },
            tri_count,
            if name.is_empty() {
                std::ptr::null()
            } else {
                name.as_ptr()
            },
            name.len(),
            binary_u8,
            out.as_mut_ptr(),
            out.len(),
        )
    };
    if rc != 0 {
        return Err(INVALID);
    }
    Ok((out, tri_count as u64))
}

fn encode_obj(meshes: &[&FrozenMesh]) -> Result<(Vec<u8>, u64), i32> {
    let mut verts: Vec<f64> = Vec::new();
    let mut names_concat: Vec<u8> = Vec::new();
    let mut name_lens: Vec<i64> = Vec::with_capacity(meshes.len());
    let mut vcounts: Vec<i64> = Vec::with_capacity(meshes.len());
    let mut fcounts: Vec<i64> = Vec::with_capacity(meshes.len());
    let mut face_arity: Vec<i64> = Vec::new();
    let mut face_idx: Vec<i32> = Vec::new();
    let mut total_v: usize = 0;
    let mut total_tris: usize = 0;

    for mesh in meshes {
        let tris = triangulate_mesh(mesh);
        names_concat.extend_from_slice(&mesh.name_latin1);
        name_lens.push(i64::try_from(mesh.name_latin1.len()).map_err(|_| LIMIT)?);
        vcounts.push(i64::try_from(mesh.vertex_count).map_err(|_| LIMIT)?);
        fcounts.push(i64::try_from(tris.len()).map_err(|_| LIMIT)?);
        verts.extend_from_slice(&mesh.vertices);
        total_v = total_v.checked_add(mesh.vertex_count).ok_or(LIMIT)?;
        total_tris = total_tris.checked_add(tris.len()).ok_or(LIMIT)?;
        for tri in tris {
            face_arity.push(3);
            for vi in tri {
                face_idx.push(i32::try_from(vi).map_err(|_| LIMIT)?);
            }
        }
    }

    let total_v_i64 = i64::try_from(total_v).map_err(|_| LIMIT)?;
    let names_len_i64 = i64::try_from(names_concat.len()).map_err(|_| LIMIT)?;
    let total_faces_i64 = i64::try_from(total_tris).map_err(|_| LIMIT)?;
    let total_face_idx_i64 = i64::try_from(face_idx.len()).map_err(|_| LIMIT)?;
    let mesh_count_i64 = i64::try_from(meshes.len()).map_err(|_| LIMIT)?;

    let ptr_or_null = |len: usize, p: *const u8| if len == 0 { std::ptr::null() } else { p };
    let v_ptr = if verts.is_empty() {
        std::ptr::null()
    } else {
        verts.as_ptr()
    };
    let nl_ptr = if name_lens.is_empty() {
        std::ptr::null()
    } else {
        name_lens.as_ptr()
    };
    let vc_ptr = if vcounts.is_empty() {
        std::ptr::null()
    } else {
        vcounts.as_ptr()
    };
    let fc_ptr = if fcounts.is_empty() {
        std::ptr::null()
    } else {
        fcounts.as_ptr()
    };
    let fa_ptr = if face_arity.is_empty() {
        std::ptr::null()
    } else {
        face_arity.as_ptr()
    };
    let fi_ptr = if face_idx.is_empty() {
        std::ptr::null()
    } else {
        face_idx.as_ptr()
    };

    // Conservative one-pass capacity bound matching pure_core::obj::capacity_bound.
    let max_index_chars = (total_v as u64).max(1).ilog10() as usize + 2;
    let bound = 13usize
        .saturating_add(4usize.saturating_mul(meshes.len()))
        .saturating_add(names_concat.len())
        .saturating_add(80usize.saturating_mul(total_v))
        .saturating_add(3usize.saturating_mul(total_tris))
        .saturating_add(max_index_chars.saturating_mul(face_idx.len()));
    if bound > MAX_OUTPUT_BYTES {
        return Err(LIMIT);
    }

    let mut out = vec![0u8; bound];
    let mut written: i64 = -1;
    // SAFETY: all slices are Rust-owned and live for this call.
    let rc = unsafe {
        narwhal_pure_core_obj_encode_into(
            v_ptr,
            total_v_i64,
            ptr_or_null(names_concat.len(), names_concat.as_ptr()),
            names_len_i64,
            nl_ptr,
            vc_ptr,
            fc_ptr,
            fa_ptr,
            total_faces_i64,
            fi_ptr,
            total_face_idx_i64,
            mesh_count_i64,
            out.as_mut_ptr(),
            out.len(),
            &mut written,
        )
    };
    if rc != 0 {
        return Err(INVALID);
    }
    let Ok(written_usize) = usize::try_from(written) else {
        return Err(INVALID);
    };
    if written_usize > out.len() {
        return Err(INVALID);
    }
    // Cross-check against obj_size boundary to ensure both public OBJ boundaries agree.
    // SAFETY: same validated Rust-owned slices.
    let expected_size = unsafe {
        narwhal_pure_core_obj_size(
            v_ptr,
            total_v_i64,
            ptr_or_null(names_concat.len(), names_concat.as_ptr()),
            names_len_i64,
            nl_ptr,
            vc_ptr,
            fc_ptr,
            fa_ptr,
            total_faces_i64,
            fi_ptr,
            total_face_idx_i64,
            mesh_count_i64,
        )
    };
    if expected_size != written {
        return Err(INVALID);
    }
    out.truncate(written_usize);
    Ok((out, total_tris as u64))
}

struct TempGuard {
    path: Option<PathBuf>,
}

impl TempGuard {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }
    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for TempGuard {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = fs::remove_file(path);
        }
    }
}

#[cfg(windows)]
fn atomic_replace(source: &Path, target: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;

    const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
    const MOVEFILE_WRITE_THROUGH: u32 = 0x8;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(existing: *const u16, replacement: *const u16, flags: u32) -> i32;
    }

    let source: Vec<u16> = source.as_os_str().encode_wide().chain(Some(0)).collect();
    let target: Vec<u16> = target.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: both NUL-terminated UTF-16 paths remain live for the Win32 call.
    let ok = unsafe {
        MoveFileExW(
            source.as_ptr(),
            target.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
fn atomic_replace(source: &Path, target: &Path) -> io::Result<()> {
    fs::rename(source, target)
}

#[cfg(unix)]
fn sync_directory(path: &Path) {
    if let Ok(dir) = File::open(path) {
        let _ = dir.sync_all();
    }
}

#[cfg(not(unix))]
fn sync_directory(_path: &Path) {}

fn create_sibling_temp(parent: &Path) -> io::Result<(PathBuf, File)> {
    let pid = std::process::id();
    for _ in 0..64 {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".nw-mesh-{pid}-{seq}.tmp"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate unique temporary export file",
    ))
}

fn atomic_publish_file(path: &Path, bytes: &[u8], slot: &JobSlot) -> Result<(), i32> {
    let Some(_) = path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
    else {
        return Err(INVALID);
    };
    let parent = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    if !parent.is_dir() {
        return Err(IO_ERROR);
    }
    let (tmp_path, mut file) = create_sibling_temp(parent).map_err(|_| IO_ERROR)?;
    let mut guard = TempGuard::new(tmp_path.clone());
    file.write_all(bytes).map_err(|_| IO_ERROR)?;
    file.flush().map_err(|_| IO_ERROR)?;
    file.sync_all().map_err(|_| IO_ERROR)?;
    drop(file);
    {
        let mut commit_guard = slot.commit_gate.lock().map_err(|_| POISONED)?;
        if *commit_guard != CommitPhase::Open || slot.cancelled.load(Ordering::Acquire) {
            *commit_guard = CommitPhase::Cancelled;
            return Err(CANCELLED);
        }
        atomic_replace(&tmp_path, path).map_err(|_| IO_ERROR)?;
        *commit_guard = CommitPhase::Committed;
    }
    guard.disarm();
    sync_directory(parent);
    Ok(())
}

struct TerminalOutcome<'a> {
    state: u32,
    result_status: i32,
    object_count: u64,
    triangle_count: u64,
    refused_uuids: &'a [[u8; 16]],
    message: &'a str,
    payload: &'a [u8],
}

fn serialize_result(
    token: u64,
    format: u32,
    outcome: &TerminalOutcome<'_>,
) -> Result<Arc<[u8]>, i32> {
    let refused_bytes = outcome.refused_uuids.len().checked_mul(16).ok_or(LIMIT)?;
    let total = RESULT_HEADER_SIZE
        .checked_add(refused_bytes)
        .and_then(|n| n.checked_add(outcome.message.len()))
        .and_then(|n| n.checked_add(outcome.payload.len()))
        .filter(|n| *n <= MAX_OUTPUT_BYTES)
        .ok_or(LIMIT)?;
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&ABI_VERSION.to_le_bytes());
    out.extend_from_slice(&(RESULT_HEADER_SIZE as u32).to_le_bytes());
    out.extend_from_slice(&token.to_le_bytes());
    out.extend_from_slice(&outcome.state.to_le_bytes());
    out.extend_from_slice(&outcome.result_status.to_le_bytes());
    out.extend_from_slice(&format.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&outcome.object_count.to_le_bytes());
    out.extend_from_slice(&outcome.triangle_count.to_le_bytes());
    out.extend_from_slice(&(outcome.refused_uuids.len() as u64).to_le_bytes());
    out.extend_from_slice(&(outcome.message.len() as u64).to_le_bytes());
    out.extend_from_slice(&(outcome.payload.len() as u64).to_le_bytes());
    for uuid in outcome.refused_uuids {
        out.extend_from_slice(uuid);
    }
    out.extend_from_slice(outcome.message.as_bytes());
    out.extend_from_slice(outcome.payload);
    Ok(Arc::from(out))
}

fn execute_job(slot: &JobSlot, job: &FrozenJob) {
    if let Ok(mut guard) = slot.inner.lock() {
        guard.state = STATE_RUNNING;
    }

    #[cfg(test)]
    run_test_worker_hook();

    if slot.cancelled.load(Ordering::Acquire) {
        publish_terminal(
            slot,
            job,
            TerminalOutcome {
                state: STATE_CANCELLED,
                result_status: CANCELLED,
                object_count: 0,
                triangle_count: 0,
                refused_uuids: &[],
                message: "mesh export cancelled before writing",
                payload: &[],
            },
        );
        return;
    }

    // Refuse exact-solid requests by UUID before any file write or target replacement.
    let mut refused_uuids: Vec<[u8; 16]> = Vec::new();
    let mut meshes: Vec<&FrozenMesh> = Vec::new();
    for obj in &job.objects {
        match obj {
            FrozenObject::Mesh(m) => meshes.push(m),
            FrozenObject::ExactSolid(uuid) => refused_uuids.push(*uuid),
        }
    }
    if !refused_uuids.is_empty() {
        let names: Vec<String> = refused_uuids.iter().map(format_uuid_hex).collect();
        let msg = format!(
            "mesh export REFUSED, nothing written: exact-solid tessellation is not implemented yet for {}",
            names.join(", ")
        );
        publish_terminal(
            slot,
            job,
            TerminalOutcome {
                state: STATE_FAILED,
                result_status: REFUSED,
                object_count: 0,
                triangle_count: 0,
                refused_uuids: &refused_uuids,
                message: &msg,
                payload: &[],
            },
        );
        return;
    }

    if slot.cancelled.load(Ordering::Acquire) {
        publish_terminal(
            slot,
            job,
            TerminalOutcome {
                state: STATE_CANCELLED,
                result_status: CANCELLED,
                object_count: 0,
                triangle_count: 0,
                refused_uuids: &[],
                message: "mesh export cancelled before encoding",
                payload: &[],
            },
        );
        return;
    }

    let encoded = match job.format {
        FORMAT_STL_BINARY => encode_stl(&meshes, true),
        FORMAT_STL_ASCII => encode_stl(&meshes, false),
        FORMAT_OBJ => encode_obj(&meshes),
        _ => Err(INVALID),
    };

    let (payload, tri_count) = match encoded {
        Ok(pair) => pair,
        Err(status) => {
            publish_terminal(
                slot,
                job,
                TerminalOutcome {
                    state: STATE_FAILED,
                    result_status: status,
                    object_count: 0,
                    triangle_count: 0,
                    refused_uuids: &[],
                    message: "mesh export encoding failed",
                    payload: &[],
                },
            );
            return;
        }
    };

    if slot.cancelled.load(Ordering::Acquire) {
        publish_terminal(
            slot,
            job,
            TerminalOutcome {
                state: STATE_CANCELLED,
                result_status: CANCELLED,
                object_count: 0,
                triangle_count: 0,
                refused_uuids: &[],
                message: "mesh export cancelled before target replacement",
                payload: &[],
            },
        );
        return;
    }

    let kind_label = match job.format {
        FORMAT_STL_BINARY | FORMAT_STL_ASCII => "STL",
        FORMAT_OBJ => "OBJ",
        _ => "MESH",
    };
    let path_label = job
        .output_path
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "<memory>".to_string());
    let msg = format!(
        "Exported {} object(s) to {} ({}, {} triangles, mesh tolerance {} {}, angle {} deg; the model keeps its exact geometry)",
        meshes.len(),
        path_label,
        kind_label,
        tri_count,
        format_g(job.tolerance),
        job.unit_name.to_lowercase(),
        format_g(job.angle_deg),
    );
    let pre_serialized = match serialize_result(
        job.token,
        job.format,
        &TerminalOutcome {
            state: STATE_COMPLETED,
            result_status: OK,
            object_count: meshes.len() as u64,
            triangle_count: tri_count,
            refused_uuids: &[],
            message: &msg,
            payload: &payload,
        },
    ) {
        Ok(bytes) => bytes,
        Err(status) => {
            publish_terminal(
                slot,
                job,
                TerminalOutcome {
                    state: STATE_FAILED,
                    result_status: status,
                    object_count: 0,
                    triangle_count: 0,
                    refused_uuids: &[],
                    message: "mesh export result exceeds size limit",
                    payload: &[],
                },
            );
            return;
        }
    };

    if let Some(path) = &job.output_path
        && let Err(status) = atomic_publish_file(path, &payload, slot)
    {
        let (state, err_msg) = if status == CANCELLED {
            (
                STATE_CANCELLED,
                "mesh export cancelled before target replacement",
            )
        } else {
            (STATE_FAILED, "mesh export failed writing target file")
        };
        publish_terminal(
            slot,
            job,
            TerminalOutcome {
                state,
                result_status: status,
                object_count: 0,
                triangle_count: 0,
                refused_uuids: &[],
                message: err_msg,
                payload: &[],
            },
        );
        return;
    }

    publish_prebuilt(
        slot,
        &TerminalOutcome {
            state: STATE_COMPLETED,
            result_status: OK,
            object_count: meshes.len() as u64,
            triangle_count: tri_count,
            refused_uuids: &[],
            message: &msg,
            payload: &payload,
        },
        pre_serialized,
    );
}

fn publish_prebuilt(slot: &JobSlot, outcome: &TerminalOutcome<'_>, bytes: Arc<[u8]>) {
    let actual_len = bytes.len();
    let delta = {
        let Ok(mut guard) = slot.inner.lock() else {
            return;
        };
        let old = guard.reserved_bytes;
        let new = actual_len.min(old);
        guard.state = outcome.state;
        guard.result_status = outcome.result_status;
        guard.object_count = outcome.object_count;
        guard.triangle_count = outcome.triangle_count;
        guard.refused_count = outcome.refused_uuids.len() as u64;
        guard.payload_bytes = outcome.payload.len() as u64;
        guard.reserved_bytes = new;
        guard.serialized = Some(bytes);
        guard.active_leases = guard.active_leases.saturating_sub(1);
        old.saturating_sub(new)
    };
    if delta > 0
        && let Ok(mut store) = jobs()
    {
        store.retained_bytes = store.retained_bytes.saturating_sub(delta);
    }
}

fn publish_terminal(slot: &JobSlot, job: &FrozenJob, outcome: TerminalOutcome<'_>) {
    let serialized = serialize_result(job.token, job.format, &outcome);
    match serialized {
        Ok(bytes) => publish_prebuilt(slot, &outcome, bytes),
        Err(err_status) => {
            let err_outcome = TerminalOutcome {
                state: STATE_FAILED,
                result_status: err_status,
                object_count: 0,
                triangle_count: 0,
                refused_uuids: &[],
                message: "mesh export result exceeds size limit",
                payload: &[],
            };
            if let Ok(bytes) = serialize_result(job.token, job.format, &err_outcome) {
                publish_prebuilt(slot, &err_outcome, bytes);
            } else if let Ok(mut guard) = slot.inner.lock() {
                guard.state = STATE_FAILED;
                guard.result_status = err_status;
                guard.active_leases = guard.active_leases.saturating_sub(1);
            }
        }
    }
}

fn start_impl(request: &NarwhalMeshExportJobStartV1, token_addr: usize) -> Result<u64, i32> {
    let mut job = freeze_and_validate(request, token_addr)?;

    let mut store = jobs()?;
    if store.jobs.len() >= MAX_JOBS {
        return Err(LIMIT);
    }
    let next_retained = store
        .retained_bytes
        .checked_add(job.reserved_budget)
        .filter(|&n| n <= MAX_TOTAL_RETAINED_BYTES)
        .ok_or(LIMIT)?;
    let mut token = store.next_token;
    while token == 0 || store.jobs.contains_key(&token) {
        token = token.checked_add(1).ok_or(LIMIT)?;
    }
    store.next_token = token.checked_add(1).ok_or(LIMIT)?;
    store.retained_bytes = next_retained;
    job.token = token;
    let reserved_budget = job.reserved_budget;

    let slot = Arc::new(JobSlot {
        cancelled: AtomicBool::new(false),
        closing: AtomicBool::new(false),
        commit_gate: Mutex::new(CommitPhase::Open),
        inner: Mutex::new(JobState {
            state: STATE_PENDING,
            result_status: OK,
            object_count: 0,
            triangle_count: 0,
            refused_count: 0,
            payload_bytes: 0,
            active_leases: 1,
            reserved_bytes: reserved_budget,
            serialized: None,
            worker: None,
        }),
    });

    let worker_slot = Arc::clone(&slot);
    let spawn_res = thread::Builder::new()
        .name(format!("nw-mesh-export-{token}"))
        .spawn(move || {
            let panicked = catch_unwind(AssertUnwindSafe(|| {
                execute_job(&worker_slot, &job);
            }))
            .is_err();
            if panicked {
                let err_outcome = TerminalOutcome {
                    state: STATE_FAILED,
                    result_status: PANIC,
                    object_count: 0,
                    triangle_count: 0,
                    refused_uuids: &[],
                    message: "mesh export worker caught panic",
                    payload: &[],
                };
                if let Ok(bytes) = serialize_result(job.token, job.format, &err_outcome) {
                    publish_prebuilt(&worker_slot, &err_outcome, bytes);
                } else if let Ok(mut guard) = worker_slot.inner.lock() {
                    guard.state = STATE_FAILED;
                    guard.result_status = PANIC;
                    guard.active_leases = guard.active_leases.saturating_sub(1);
                }
            }
        });
    let handle = match spawn_res {
        Ok(h) => h,
        Err(_) => {
            store.retained_bytes = store.retained_bytes.saturating_sub(reserved_budget);
            return Err(IO_ERROR);
        }
    };

    if let Ok(mut guard) = slot.inner.lock() {
        guard.worker = Some(handle);
    }
    store.jobs.insert(token, slot);
    Ok(token)
}

#[unsafe(no_mangle)]
pub extern "C" fn narwhal_mesh_export_job_abi() -> u32 {
    ABI_VERSION
}

/// Start an asynchronous STL/OBJ mesh export job over caller-owned Mesh records.
///
/// Validates pointers, ABI metadata, alignments, buffer overlaps, options, and
/// geometry-safe mesh values, freezes all inputs before returning, and writes a
/// nonzero `u64` token via `std::ptr::write` only on `OK`. On any failure,
/// `*token` is untouched.
///
/// # Safety
/// `request` must address one readable, aligned `NarwhalMeshExportJobStartV1`,
/// `token` one writable, aligned `u64` non-overlapping with `request` or any
/// input span, and all declared input spans must be readable for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_mesh_export_job_start_v1(
    request: *const NarwhalMeshExportJobStartV1,
    token: *mut u64,
) -> i32 {
    if request.is_null() || token.is_null() {
        return INVALID;
    }
    if !(request as usize).is_multiple_of(align_of::<NarwhalMeshExportJobStartV1>())
        || !(token as usize).is_multiple_of(align_of::<u64>())
    {
        return INVALID;
    }
    let request_addr = request as usize;
    let token_addr = token as usize;
    if ranges_overlap(
        token_addr,
        size_of::<u64>(),
        request_addr,
        size_of::<NarwhalMeshExportJobStartV1>(),
    ) {
        return INVALID;
    }
    // SAFETY: request is non-null, aligned, and non-overlapping with token.
    let (abi_version, record_size) = unsafe {
        (
            std::ptr::read_unaligned(request.cast::<u32>()),
            std::ptr::read_unaligned(request.cast::<u32>().add(1)),
        )
    };
    if abi_version != ABI_VERSION || record_size != START_SIZE {
        return INVALID;
    }
    // SAFETY: non-null, aligned, and exact START_SIZE verified above.
    let req = unsafe { std::ptr::read(request) };
    match catch_unwind(AssertUnwindSafe(|| start_impl(&req, token_addr))) {
        Ok(Ok(value)) => {
            // SAFETY: caller supplied aligned, exclusive, non-overlapping u64 slot.
            unsafe { std::ptr::write(token, value) };
            OK
        }
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Poll job status for `token` and write `NarwhalMeshExportJobStatusV1` to
/// `out_status` on `OK`. On any failure, `*out_status` is untouched.
///
/// # Safety
/// `out_status` must address one aligned, writable `NarwhalMeshExportJobStatusV1`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_mesh_export_job_poll_v1(
    token: u64,
    out_status: *mut NarwhalMeshExportJobStatusV1,
) -> i32 {
    if out_status.is_null()
        || !(out_status as usize).is_multiple_of(align_of::<NarwhalMeshExportJobStatusV1>())
    {
        return INVALID;
    }
    let result = catch_unwind(AssertUnwindSafe(
        || -> Result<NarwhalMeshExportJobStatusV1, i32> {
            let slot = {
                let store = jobs()?;
                store.jobs.get(&token).cloned().ok_or(ABSENT)?
            };
            let guard = slot.inner.lock().map_err(|_| POISONED)?;
            Ok(NarwhalMeshExportJobStatusV1 {
                abi_version: ABI_VERSION,
                record_size: STATUS_SIZE,
                state: guard.state,
                result_status: guard.result_status,
                closing: u32::from(slot.closing.load(Ordering::Acquire)),
                reserved: 0,
                object_count: guard.object_count,
                triangle_count: guard.triangle_count,
                refused_count: guard.refused_count,
                payload_bytes: guard.payload_bytes,
            })
        },
    ));
    match result {
        Ok(Ok(status_val)) => {
            // SAFETY: caller provided aligned, writable output struct.
            unsafe { std::ptr::write(out_status, status_val) };
            OK
        }
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

/// Signal cancellation for `token`.
#[unsafe(no_mangle)]
pub extern "C" fn narwhal_mesh_export_job_cancel_v1(token: u64) -> i32 {
    match catch_unwind(AssertUnwindSafe(|| -> Result<(), i32> {
        let slot = {
            let store = jobs()?;
            store.jobs.get(&token).cloned().ok_or(ABSENT)?
        };
        if let Ok(mut commit_guard) = slot.commit_gate.lock()
            && *commit_guard == CommitPhase::Open
        {
            *commit_guard = CommitPhase::Cancelled;
        }
        slot.cancelled.store(true, Ordering::Release);
        Ok(())
    })) {
        Ok(Ok(())) => OK,
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

struct LeaseGuard<'a> {
    slot: &'a JobSlot,
}

impl Drop for LeaseGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.slot.inner.lock() {
            guard.active_leases = guard.active_leases.saturating_sub(1);
        }
    }
}

/// Read the immutable serialized terminal result record for `token`.
///
/// Returns the required byte length (`>= 72`) and copies into `output` ONLY when
/// `required <= capacity`. Insufficient capacity (including `(NULL, 0)`) leaves
/// `output` byte-for-byte untouched. Returns a negated status code on error.
///
/// # Safety
/// `output` must address `capacity` writable bytes (or be NULL with `capacity == 0`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn narwhal_mesh_export_job_read_v1(
    token: u64,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if output.is_null() && capacity != 0 {
        return -(INVALID as i64);
    }
    if capacity != 0
        && (output as usize)
            .checked_add(capacity.min(MAX_OUTPUT_BYTES))
            .is_none()
    {
        return -(INVALID as i64);
    }
    let result = catch_unwind(AssertUnwindSafe(|| -> Result<usize, i32> {
        let slot = {
            let store = jobs()?;
            store.jobs.get(&token).cloned().ok_or(ABSENT)?
        };
        if slot.closing.load(Ordering::Acquire) {
            return Err(BUSY);
        }
        let bytes = {
            let mut guard = slot.inner.lock().map_err(|_| POISONED)?;
            if slot.closing.load(Ordering::Acquire)
                || matches!(guard.state, STATE_PENDING | STATE_RUNNING)
            {
                return Err(BUSY);
            }
            let Some(bytes) = guard.serialized.as_ref().map(Arc::clone) else {
                return Err(BUSY);
            };
            guard.active_leases = guard.active_leases.checked_add(1).ok_or(LIMIT)?;
            bytes
        };
        let _lease = LeaseGuard { slot: &slot };
        if bytes.len() <= capacity {
            // SAFETY: capacity verified, output non-null and non-wrapping, bytes owned.
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
            }
        }
        Ok(bytes.len())
    }));
    match result {
        Ok(Ok(len)) => len as i64,
        Ok(Err(status)) => -(status as i64),
        Err(_) => -(PANIC as i64),
    }
}

/// Close and release `token`.
///
/// Marks the job closing (rejecting new `read_v1` acquisitions) and signals
/// cancellation for pending work. If the worker or any read lease is still active,
/// returns `BUSY` (16) without freeing the token so the caller retains and retries.
/// Once terminal with zero active leases, joins the worker thread outside locks and
/// frees the token, returning `OK` (0).
#[unsafe(no_mangle)]
pub extern "C" fn narwhal_mesh_export_job_release_v1(token: u64) -> i32 {
    let result = catch_unwind(AssertUnwindSafe(
        || -> Result<Option<JoinHandle<()>>, i32> {
            let mut store = jobs()?;
            let slot = store.jobs.get(&token).cloned().ok_or(ABSENT)?;
            slot.closing.store(true, Ordering::Release);
            if let Ok(mut commit_guard) = slot.commit_gate.lock()
                && *commit_guard == CommitPhase::Open
            {
                *commit_guard = CommitPhase::Cancelled;
            }
            slot.cancelled.store(true, Ordering::Release);
            let (handle, freed_bytes) = {
                let mut guard = slot.inner.lock().map_err(|_| POISONED)?;
                let terminal = matches!(
                    guard.state,
                    STATE_COMPLETED | STATE_FAILED | STATE_CANCELLED
                );
                if !terminal || guard.active_leases > 0 {
                    return Err(BUSY);
                }
                let freed = guard.reserved_bytes;
                guard.reserved_bytes = 0;
                (guard.worker.take(), freed)
            };
            store.retained_bytes = store.retained_bytes.saturating_sub(freed_bytes);
            store.jobs.remove(&token);
            Ok(handle)
        },
    ));
    match result {
        Ok(Ok(handle)) => {
            if let Some(h) = handle {
                let _ = h.join();
            }
            OK
        }
        Ok(Err(status)) => status,
        Err(_) => PANIC,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;
    use std::sync::{Condvar, Mutex};
    use std::time::Duration;

    static HOOK_LOCK: Mutex<()> = Mutex::new(());

    fn set_hook(hook: Option<PauseHook>) {
        let mut g = TEST_WORKER_HOOK
            .get_or_init(|| Mutex::new(None))
            .lock()
            .unwrap();
        *g = hook;
    }

    struct HookGuard {
        proceed: Arc<(Mutex<bool>, Condvar)>,
    }

    impl Drop for HookGuard {
        fn drop(&mut self) {
            {
                let mut g = self.proceed.0.lock().unwrap();
                *g = true;
                self.proceed.1.notify_all();
            }
            set_hook(None);
        }
    }

    fn poll_until_done(token: u64) -> NarwhalMeshExportJobStatusV1 {
        let mut st = MaybeUninit::<NarwhalMeshExportJobStatusV1>::uninit();
        for _ in 0..500 {
            // SAFETY: aligned MaybeUninit output slot.
            let rc = unsafe { narwhal_mesh_export_job_poll_v1(token, st.as_mut_ptr()) };
            assert_eq!(rc, OK);
            // SAFETY: poll_v1 returned OK so it wrote the initialized struct.
            let val = unsafe { st.assume_init() };
            if matches!(val.state, STATE_COMPLETED | STATE_FAILED | STATE_CANCELLED) {
                return val;
            }
            thread::sleep(std::time::Duration::from_millis(2));
        }
        panic!("job {token} did not finish in time");
    }

    #[test]
    fn close_and_drain_returns_busy_while_worker_active_then_frees_on_retry() {
        let _serial = HOOK_LOCK.lock().unwrap();
        let entered = Arc::new((Mutex::new(false), Condvar::new()));
        let proceed = Arc::new((Mutex::new(false), Condvar::new()));
        let e2 = Arc::clone(&entered);
        let p2 = Arc::clone(&proceed);
        set_hook(Some(Arc::new(move || {
            {
                let mut g = e2.0.lock().unwrap();
                *g = true;
                e2.1.notify_all();
            }
            let mut p = p2.0.lock().unwrap();
            while !*p {
                let (next, res) = p2.1.wait_timeout(p, Duration::from_secs(5)).unwrap();
                p = next;
                if res.timed_out() {
                    break;
                }
            }
        })));
        let _guard = HookGuard {
            proceed: Arc::clone(&proceed),
        };

        let tmp_dir = std::env::temp_dir().join(format!(
            "nw-mesh-export-drain-{}-{}",
            std::process::id(),
            TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&tmp_dir).unwrap();
        let target = tmp_dir.join("keep.stl");
        fs::write(&target, b"KEEP_SENTINEL").unwrap();
        let target_str = target.to_string_lossy().into_owned();

        let verts: [f64; 9] = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let arities: [u32; 1] = [3];
        let indices: [i32; 3] = [0, 1, 2];
        let obj = NarwhalMeshExportObjectV1 {
            abi_version: 1,
            record_size: size_of::<NarwhalMeshExportObjectV1>() as u32,
            kind: OBJECT_KIND_MESH,
            flags: 0,
            uuid: [1; 16],
            name: b"tri".as_ptr(),
            name_len: 3,
            vertices: verts.as_ptr(),
            vertex_count: 3,
            face_arities: arities.as_ptr(),
            face_count: 1,
            face_indices: indices.as_ptr(),
            face_index_count: 3,
        };
        let objs = [obj];
        let req = NarwhalMeshExportJobStartV1 {
            abi_version: 1,
            record_size: size_of::<NarwhalMeshExportJobStartV1>() as u32,
            format: FORMAT_STL_BINARY,
            flags: 0,
            tolerance: 0.01,
            angle_deg: 15.0,
            output_path: target_str.as_bytes().as_ptr(),
            output_path_len: target_str.len(),
            unit_name: b"Millimeters".as_ptr(),
            unit_name_len: 11,
            objects: objs.as_ptr(),
            object_count: objs.len(),
        };
        let mut token = MaybeUninit::<u64>::uninit();
        // SAFETY: live locals of exact declared sizes.
        assert_eq!(
            unsafe { narwhal_mesh_export_job_start_v1(&req, token.as_mut_ptr()) },
            OK
        );
        // SAFETY: start_v1 returned OK.
        let token = unsafe { token.assume_init() };

        // Timed wait until worker enters execute_job.
        {
            let mut g = entered.0.lock().unwrap();
            while !*g {
                let (next, res) = entered.1.wait_timeout(g, Duration::from_secs(5)).unwrap();
                g = next;
                assert!(!res.timed_out(), "worker failed to enter hook");
            }
        }

        // Closing via release_v1 while active returns BUSY, sets closing+cancelled,
        // rejects new read_v1 acquisitions, and retains the token.
        assert_eq!(narwhal_mesh_export_job_release_v1(token), BUSY);
        assert_eq!(
            unsafe { narwhal_mesh_export_job_read_v1(token, std::ptr::null_mut(), 0) },
            -(BUSY as i64)
        );
        let mut status = MaybeUninit::<NarwhalMeshExportJobStatusV1>::uninit();
        assert_eq!(
            unsafe { narwhal_mesh_export_job_poll_v1(token, status.as_mut_ptr()) },
            OK
        );
        let status = unsafe { status.assume_init() };
        assert_eq!(status.closing, 1);

        // Unblock worker and verify it cancels cleanly without overwriting KEEP_SENTINEL.
        {
            let mut g = proceed.0.lock().unwrap();
            *g = true;
            proceed.1.notify_all();
        }
        set_hook(None);
        let terminal = poll_until_done(token);
        assert_eq!(terminal.state, STATE_CANCELLED);
        assert_eq!(terminal.result_status, CANCELLED);
        assert_eq!(fs::read(&target).unwrap(), b"KEEP_SENTINEL");

        // Closing still rejects new read_v1 acquisitions even after terminal.
        assert_eq!(
            unsafe { narwhal_mesh_export_job_read_v1(token, std::ptr::null_mut(), 0) },
            -(BUSY as i64)
        );

        // Retry release_v1 after drain succeeds and frees the token.
        assert_eq!(narwhal_mesh_export_job_release_v1(token), OK);
        assert_eq!(narwhal_mesh_export_job_release_v1(token), ABSENT);
        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn cumulative_name_budget_refuses_with_limit_and_relative_path_is_anchored() {
        let anchored = parse_output_path(b"relative_part.stl").unwrap().unwrap();
        assert!(anchored.is_absolute());

        let verts: [f64; 9] = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let arities: [u32; 1] = [3];
        let indices: [i32; 3] = [0, 1, 2];
        let big_name = vec![b'a'; MAX_NAME_BYTES];
        let count = (MAX_TOTAL_NAME_BYTES / MAX_NAME_BYTES) + 1;
        let mut objs = Vec::with_capacity(count);
        for i in 0..count {
            let mut uuid = [0u8; 16];
            uuid[..8].copy_from_slice(&(i as u64 + 1).to_le_bytes());
            objs.push(NarwhalMeshExportObjectV1 {
                abi_version: 1,
                record_size: OBJECT_SIZE,
                kind: OBJECT_KIND_MESH,
                flags: 0,
                uuid,
                name: big_name.as_ptr(),
                name_len: big_name.len(),
                vertices: verts.as_ptr(),
                vertex_count: 3,
                face_arities: arities.as_ptr(),
                face_count: 1,
                face_indices: indices.as_ptr(),
                face_index_count: 3,
            });
        }
        let req = NarwhalMeshExportJobStartV1 {
            abi_version: 1,
            record_size: START_SIZE,
            format: FORMAT_OBJ,
            flags: 0,
            tolerance: 0.01,
            angle_deg: 15.0,
            output_path: std::ptr::null(),
            output_path_len: 0,
            unit_name: std::ptr::null(),
            unit_name_len: 0,
            objects: objs.as_ptr(),
            object_count: objs.len(),
        };
        let mut tok = 77u64;
        assert_eq!(
            unsafe { narwhal_mesh_export_job_start_v1(&req, &mut tok) },
            LIMIT
        );
        assert_eq!(tok, 77);
    }
}
