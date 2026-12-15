//! Scene publication (blocker A5): the contract for publishing DISPLAY data into the
//! runtime's scene. C++ (`host/wm_narwhal_scene.cc`) owns every Blender pointer and builds
//! the datablocks; this module owns the request layout and refuses a malformed request
//! before the host touches any Blender data.
//!
//! A display mesh is never document geometry. The exact geometry is the analytic master
//! and its recipe; these buffers are its viewport render mesh, rebuilt freely and never
//! read back, measured, saved or booleaned.
//!
//! A request is a tree of parts in preorder. A mesh part is positions, polygons, loose
//! edges and a short program of mesh operations -- the steps the Python display producers
//! used to run through `bmesh.ops`. A group part (a block definition) has no mesh data of
//! its own: its `descendants` parts follow it, and each child is appended into it,
//! optionally through the child's matrix, exactly as a block reference composes its
//! definition.
use super::*;
use std::ffi::{c_char, CStr};

/// Longest name in bytes, terminator excluded. MEASURED: Blender 5.2.2 `MAX_ID_NAME` is
/// 258 and the name field holds `MAX_ID_NAME - 2` bytes including the terminator, so a
/// longer request would be truncated by the runtime rather than published as asked.
pub const NAME_MAX: usize = 255;
/// Bounds that keep every derived count inside the runtime's 32-bit signed mesh indices:
/// splitting edges can at most give each face corner its own vertex.
pub const MAX_VERTICES: u64 = 0x1000_0000;
pub const MAX_CORNERS: u64 = 0x2000_0000;
pub const MAX_PARTS: u64 = 0x10_0000;
pub const PROGRAM_MAX: u32 = 16;
/// A composition requested REQUIRE_VERTICES built a group with no vertices.
pub const EMPTY: i32 = 9;
/// The mesh came out face-less and its face-less collection does not exist yet.
pub const NEEDS_COLLECTION: i32 = 10;

/// Program operations, in the order a part lists them. Each is one Python display step.
pub const OP_RECALC_NORMALS: u8 = 1; // bmesh.ops.recalc_face_normals(faces=all)
pub const OP_SHADE_SMOOTH: u8 = 2; // face.smooth = True for every face
pub const OP_WELD: u8 = 3; // bmesh.ops.remove_doubles(verts=all, dist=weld_distance)
pub const OP_SPLIT_SHARP: u8 = 4; // split two-face edges whose angle > sharp_angle
pub const OP_SPLIT_LISTED: u8 = 5; // split the existing edges among split_edges
pub const OP_DISSOLVE_FLAT: u8 = 6; // bmesh.ops.dissolve_limit(angle_limit=dissolve_angle)
pub const OP_FRAME_UV: u8 = 7; // loop UVs solved against uv_frame (a picture)

pub const MODE_CREATE: u32 = 0;
pub const MODE_REPLACE: u32 = 1;
/// A mesh datablock only (`bpy.data.meshes.new(name)` + `bm.to_mesh`), no object.
pub const MODE_MESH: u32 = 2;
pub const PART_GROUP: u32 = 1;
pub const REQUEST_REQUIRE_VERTICES: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MeshPart {
    pub version: u32,
    pub size: u32,
    pub positions: *const f64,
    pub face_offsets: *const u32,
    pub face_indices: *const u32,
    pub loose_edges: *const u32,
    pub split_edges: *const u32,
    pub uv_frame: *const f64,
    pub matrix: *const f32,
    pub program: *const u8,
    pub vertex_count: u64,
    pub face_count: u64,
    pub loose_edge_count: u64,
    pub split_edge_count: u64,
    pub program_length: u32,
    pub flags: u32,
    pub descendants: u32,
    pub reserved: u32,
    pub weld_distance: f64,
    pub sharp_angle: f64,
    pub dissolve_angle: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MeshRequest {
    pub version: u32,
    pub size: u32,
    pub scene: *const c_char,
    pub name: *const c_char,
    pub faceless_collection: *const c_char,
    pub parts: *const MeshPart,
    pub transform: *const f32,
    pub part_count: u64,
    pub mode: u32,
    pub flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PublishResult {
    pub version: u32,
    pub size: u32,
    pub vertices: u32,
    pub edges: u32,
    pub faces: u32,
    pub session_uid: u32,
    pub object_name: [c_char; NAME_MAX + 1],
    pub mesh_name: [c_char; NAME_MAX + 1],
}

/// A name is 1..=NAME_MAX bytes of UTF-8 followed by a terminator within that bound.
pub(crate) unsafe fn name_ok(name: *const c_char) -> bool {
    if name.is_null() {
        return false;
    }
    let mut length = 0usize;
    // Bounded scan: never read past NAME_MAX + 1 bytes of caller memory.
    while length <= NAME_MAX {
        if unsafe { *name.add(length) } == 0 {
            break;
        }
        length += 1;
    }
    if length == 0 || length > NAME_MAX {
        return false;
    }
    let text = unsafe { CStr::from_ptr(name) };
    text.to_str().is_ok()
}

/// `slice::from_raw_parts` for a count that is zero or backed by a non-null pointer.
unsafe fn view<'a, T>(data: *const T, count: u64) -> Option<&'a [T]> {
    if count == 0 {
        return Some(&[]);
    }
    if data.is_null() {
        return None;
    }
    Some(unsafe { std::slice::from_raw_parts(data, count as usize) })
}

/// The runtime stores single-precision positions; a value that does not survive that
/// conversion as a finite number cannot be drawn where the document says it is.
fn storable(values: &[f64]) -> bool {
    values
        .iter()
        .all(|&v| v.is_finite() && v.abs() <= f32::MAX as f64)
}

fn pairs_ok(pairs: &[u32], vertices: u64) -> bool {
    pairs
        .chunks_exact(2)
        .all(|p| u64::from(p[0]) < vertices && u64::from(p[1]) < vertices && p[0] != p[1])
}

fn matrix_ok(matrix: *const f32) -> bool {
    match unsafe { view(matrix, 16) } {
        Some(m) => m.iter().all(|v| v.is_finite()),
        None => false,
    }
}

fn program_ok(part: &MeshPart, program: &[u8]) -> bool {
    let mut removed = false;
    let mut framed = false;
    for &op in program {
        match op {
            OP_RECALC_NORMALS | OP_SHADE_SMOOTH => {}
            OP_WELD => {
                if !(part.weld_distance.is_finite() && part.weld_distance >= 0.0) {
                    return false;
                }
                removed = true;
            }
            OP_SPLIT_SHARP => {
                if !part.sharp_angle.is_finite() {
                    return false;
                }
            }
            // Listed edges name construction-time vertices: none may have been merged away.
            OP_SPLIT_LISTED => {
                if removed {
                    return false;
                }
            }
            OP_DISSOLVE_FLAT => {
                if !(part.dissolve_angle.is_finite() && part.dissolve_angle >= 0.0) {
                    return false;
                }
                removed = true;
            }
            OP_FRAME_UV => framed = true,
            _ => return false,
        }
    }
    // A frame without a FRAME_UV step (or the reverse) is a caller bug, not a no-op.
    framed != part.uv_frame.is_null()
}

/// Check one mesh or group part; on success add its vertex and corner counts.
fn check_part(part: &MeshPart, totals: &mut (u64, u64)) -> i32 {
    if part.version != VERSION {
        return VERSION_MISMATCH;
    }
    if part.size != std::mem::size_of::<MeshPart>() as u32
        || part.flags & !PART_GROUP != 0
        || part.reserved != 0
    {
        return MALFORMED;
    }
    if part.flags & PART_GROUP != 0 {
        let empty = part.vertex_count == 0
            && part.face_count == 0
            && part.loose_edge_count == 0
            && part.split_edge_count == 0
            && part.program_length == 0
            && part.uv_frame.is_null();
        return if empty { OK } else { MALFORMED };
    }
    let vertices = part.vertex_count;
    if vertices > MAX_VERTICES
        || part.face_count > MAX_CORNERS
        || part.loose_edge_count > MAX_CORNERS
        || part.split_edge_count > MAX_CORNERS
    {
        return CAPACITY;
    }
    if part.program_length > PROGRAM_MAX {
        return MALFORMED;
    }
    let Some(positions) = (unsafe { view(part.positions, vertices * 3) }) else {
        return MALFORMED;
    };
    if !storable(positions) {
        return MALFORMED;
    }
    let corners = if part.face_count == 0 {
        0
    } else {
        let Some(offsets) = (unsafe { view(part.face_offsets, part.face_count + 1) }) else {
            return MALFORMED;
        };
        if offsets[0] != 0 || offsets.windows(2).any(|w| w[1] < w[0]) {
            return MALFORMED;
        }
        u64::from(offsets[offsets.len() - 1])
    };
    if corners > MAX_CORNERS {
        return CAPACITY;
    }
    let Some(indices) = (unsafe { view(part.face_indices, corners) }) else {
        return MALFORMED;
    };
    if indices.iter().any(|&i| u64::from(i) >= vertices) {
        return MALFORMED;
    }
    for (data, count) in [
        (part.loose_edges, part.loose_edge_count),
        (part.split_edges, part.split_edge_count),
    ] {
        match unsafe { view(data, count * 2) } {
            Some(pairs) if pairs_ok(pairs, vertices) => {}
            _ => return MALFORMED,
        }
    }
    let Some(program) = (unsafe { view(part.program, u64::from(part.program_length)) }) else {
        return MALFORMED;
    };
    if !program_ok(part, program) {
        return MALFORMED;
    }
    if !part.uv_frame.is_null()
        && !unsafe { view(part.uv_frame, 9) }.is_some_and(|f| f.iter().all(|v| v.is_finite()))
    {
        return MALFORMED;
    }
    totals.0 += vertices;
    totals.1 += corners;
    if totals.0 > MAX_VERTICES || totals.1 > MAX_CORNERS {
        return CAPACITY;
    }
    OK
}

fn check(request: &MeshRequest) -> i32 {
    if request.version != VERSION {
        return VERSION_MISMATCH;
    }
    if request.size != std::mem::size_of::<MeshRequest>() as u32
        || request.flags & !REQUEST_REQUIRE_VERTICES != 0
    {
        return MALFORMED;
    }
    if !unsafe { name_ok(request.name) } {
        return MALFORMED;
    }
    let names_ok = match request.mode {
        // A new object goes into a scene, and optionally a face-less one elsewhere.
        MODE_CREATE => {
            let scene_ok = unsafe { name_ok(request.scene) };
            let collection_ok = request.faceless_collection.is_null()
                || unsafe { name_ok(request.faceless_collection) };
            scene_ok && collection_ok
        }
        MODE_REPLACE | MODE_MESH => {
            request.scene.is_null() && request.faceless_collection.is_null()
        }
        _ => false,
    };
    if !names_ok {
        return MALFORMED;
    }
    if request.part_count == 0 {
        return MALFORMED;
    }
    if request.part_count > MAX_PARTS {
        return CAPACITY;
    }
    if !request.transform.is_null() && !matrix_ok(request.transform) {
        return MALFORMED;
    }
    let Some(parts) = (unsafe { view(request.parts, request.part_count) }) else {
        return MALFORMED;
    };
    let mut totals = (0u64, 0u64);
    for part in parts {
        let status = check_part(part, &mut totals);
        if status != OK {
            return status;
        }
    }
    // Preorder tree: the root spans everything; a mesh part has no descendants; every
    // subtree ends inside its parent's; only a non-root part may carry a matrix.
    if u64::from(parts[0].descendants) + 1 != request.part_count || !parts[0].matrix.is_null() {
        return MALFORMED;
    }
    let mut open: Vec<usize> = Vec::new(); // end (exclusive) of each enclosing group
    for (i, part) in parts.iter().enumerate() {
        while open.last().is_some_and(|&end| i >= end) {
            open.pop();
        }
        let end = i + 1 + part.descendants as usize;
        if open.last().is_some_and(|&outer| end > outer) || end > parts.len() {
            return MALFORMED;
        }
        if part.flags & PART_GROUP == 0 && part.descendants != 0 {
            return MALFORMED;
        }
        if !part.matrix.is_null() && !matrix_ok(part.matrix) {
            return MALFORMED;
        }
        if part.flags & PART_GROUP != 0 {
            open.push(end);
        }
    }
    OK
}

/// Check a mesh publication request. `OK` means the host may build it.
///
/// # Safety
/// `request` is null or readable; its non-null buffers are readable for their counts and
/// its names are readable up to their terminator or `NAME_MAX + 1` bytes.
#[no_mangle]
pub unsafe extern "C" fn nh_scene_mesh_check(request: *const MeshRequest) -> i32 {
    match unsafe { request.as_ref() } {
        Some(request) => check(request),
        None => MALFORMED,
    }
}

/// A picture's texture coordinate of `p`, solved against its frame (origin, u, v): the
/// same arithmetic as `pure_core::picture_frame::uv_of`, which the Python display path
/// called for every loop. None where that returns None (a non-finite input or result).
pub fn frame_uv(frame: &[f64; 9], p: [f64; 3]) -> Option<[f64; 2]> {
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let origin = [frame[0], frame[1], frame[2]];
    let u = [frame[3], frame[4], frame[5]];
    let v = [frame[6], frame[7], frame[8]];
    if !frame.iter().chain(p.iter()).all(|x| x.is_finite()) {
        return None;
    }
    let d = [p[0] - origin[0], p[1] - origin[1], p[2] - origin[2]];
    let (uu, vv, uv) = (dot(u, u), dot(v, v), dot(u, v));
    let det = uu * vv - uv * uv;
    if !det.is_finite() {
        return None;
    }
    if det.abs() <= 1e-300 {
        return Some([0.0, 0.0]);
    }
    let (du, dv) = (dot(d, u), dot(d, v));
    let su = (du * vv - dv * uv) / det;
    let sv = (dv * uu - du * uv) / det;
    (su.is_finite() && sv.is_finite()).then_some([su, sv])
}

/// `frame_uv` for the host: `frame` is 9 doubles, `point` 3, `out` receives 2.
///
/// # Safety
/// Each pointer is null or readable (writable for `out`) for its stated count.
#[no_mangle]
pub unsafe extern "C" fn nh_scene_frame_uv(
    frame: *const f64,
    point: *const f64,
    out: *mut f64,
) -> i32 {
    if frame.is_null() || point.is_null() || out.is_null() {
        return MALFORMED;
    }
    let frame = unsafe { &*(frame as *const [f64; 9]) };
    let point = unsafe { *(point as *const [f64; 3]) };
    match frame_uv(frame, point) {
        Some(uv) => {
            unsafe { std::ptr::copy_nonoverlapping(uv.as_ptr(), out, 2) };
            OK
        }
        None => FAILED,
    }
}

// ---------------------------------------------------------------------------------------
// S2: object lifecycle, placement and display state.
// ---------------------------------------------------------------------------------------

pub const OWNER_OBJECT: u32 = 1;
pub const OWNER_MESH: u32 = 2;
pub const OWNER_COLLECTION: u32 = 3;
pub const VALUE_BOOL: u32 = 1;
pub const VALUE_MATRIX: u32 = 2;
pub const VALUE_IDP_BOOL: u32 = 3;
pub const VALUE_IDP_INT: u32 = 4;
pub const VALUE_IDP_DOUBLE: u32 = 5;
pub const VALUE_IDP_STRING: u32 = 6;
/// MEASURED: Blender 5.2.2 `MAX_IDPROP_NAME` is 64 bytes including the terminator.
pub const IDP_NAME_MAX: usize = 63;
/// A string ID property longer than this is not display state; refuse it.
pub const IDP_STRING_MAX: usize = 4096;
pub const BATCH_MAX: u64 = 0x10_0000;
pub const REMOVE_ORPHAN_MESHES: u32 = 1;
/// With `REMOVE_ORPHAN_MESHES`: only mesh data left without users is deleted
/// (`bpy.data.meshes.remove`), other data kinds stay.
pub const REMOVE_ORPHANS_MESH_ONLY: u32 = 2;
/// The names are MESHES, each deleted only while it has no users (rollback of a
/// publication's own allocations); exclusive with the other flags.
pub const REMOVE_UNUSED_MESHES: u32 = 4;
pub const COLLECTION_APP_DRAWN: u32 = 1;

/// The RNA booleans the display sets, by owner. Anything else is not this service's.
pub const ALLOWED_BOOLEANS: &[(u32, &str)] = &[
    (OWNER_OBJECT, "hide_viewport"),
    (OWNER_OBJECT, "hide_render"),
    (OWNER_OBJECT, "show_wire"),
    (OWNER_OBJECT, "show_all_edges"),
    (OWNER_MESH, "narwhal_boundary_wires"),
    (OWNER_COLLECTION, "narwhal_app_drawn"),
];

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Property {
    pub version: u32,
    pub size: u32,
    pub holder: *const c_char,
    pub property: *const c_char,
    pub text: *const c_char,
    pub matrix: *const f32,
    pub number: f64,
    pub owner_type: u32,
    pub kind: u32,
    pub flag: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ObjectNew {
    pub version: u32,
    pub size: u32,
    pub scene: *const c_char,
    pub name: *const c_char,
    pub mesh: *const c_char,
    /// The data's ID code (`ID_CU`, `ID_CA`), or 0 for a mesh.
    pub data_code: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MeshClone {
    pub version: u32,
    pub size: u32,
    pub scene: *const c_char,
    pub source_object: *const c_char,
    pub name: *const c_char,
    pub faceless_collection: *const c_char,
    pub transform: *const f32,
    pub flags: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Remove {
    pub version: u32,
    pub size: u32,
    pub objects: *const *const c_char,
    pub count: u64,
    pub flags: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Collection {
    pub version: u32,
    pub size: u32,
    pub scene: *const c_char,
    pub name: *const c_char,
    pub flags: u32,
    pub reserved: u32,
}

/// The UTF-8 text of a terminated string of 1..=max bytes, never read past max + 1.
unsafe fn bounded_text<'a>(text: *const c_char, max: usize, allow_empty: bool) -> Option<&'a str> {
    if text.is_null() {
        return None;
    }
    let mut length = 0usize;
    while length <= max {
        if unsafe { *text.add(length) } == 0 {
            break;
        }
        length += 1;
    }
    if length > max || (length == 0 && !allow_empty) {
        return None;
    }
    unsafe { CStr::from_ptr(text) }.to_str().ok()
}

fn check_property(p: &Property) -> i32 {
    if p.version != VERSION {
        return VERSION_MISMATCH;
    }
    if p.size != std::mem::size_of::<Property>() as u32 || p.reserved != 0 {
        return MALFORMED;
    }
    if !unsafe { name_ok(p.holder) } {
        return MALFORMED;
    }
    let boolean = p.flag <= 1;
    let ok = match p.kind {
        VALUE_BOOL => {
            let name = unsafe { bounded_text(p.property, NAME_MAX, false) };
            boolean
                && p.text.is_null()
                && p.matrix.is_null()
                && p.number == 0.0
                && name.is_some_and(|n| ALLOWED_BOOLEANS.contains(&(p.owner_type, n)))
        }
        VALUE_MATRIX => {
            let name = unsafe { bounded_text(p.property, NAME_MAX, false) };
            p.owner_type == OWNER_OBJECT
                && name == Some("matrix_world")
                && p.flag == 0
                && p.text.is_null()
                && p.number == 0.0
                && matrix_ok(p.matrix)
        }
        VALUE_IDP_BOOL | VALUE_IDP_INT | VALUE_IDP_DOUBLE | VALUE_IDP_STRING => {
            let key = unsafe { bounded_text(p.property, IDP_NAME_MAX, false) };
            let holder = p.owner_type == OWNER_OBJECT || p.owner_type == OWNER_MESH;
            let value = match p.kind {
                VALUE_IDP_BOOL => boolean && p.number == 0.0 && p.text.is_null(),
                VALUE_IDP_INT => {
                    p.flag == 0
                        && p.text.is_null()
                        && p.number.fract() == 0.0
                        && p.number >= f64::from(i32::MIN)
                        && p.number <= f64::from(i32::MAX)
                }
                VALUE_IDP_DOUBLE => p.flag == 0 && p.text.is_null() && p.number.is_finite(),
                _ => {
                    p.flag == 0
                        && p.number == 0.0
                        && unsafe { bounded_text(p.text, IDP_STRING_MAX, true) }.is_some()
                }
            };
            holder && key.is_some() && p.matrix.is_null() && value
        }
        _ => false,
    };
    if ok {
        OK
    } else {
        MALFORMED
    }
}

/// Check a property batch. `OK` means the host may write every entry, in order.
///
/// # Safety
/// `properties` is null or readable for `count` entries whose strings are terminated (or
/// readable to their bound) and whose matrices hold 16 floats.
#[no_mangle]
pub unsafe extern "C" fn nh_scene_property_check(properties: *const Property, count: u64) -> i32 {
    if count == 0 || properties.is_null() {
        return MALFORMED;
    }
    if count > BATCH_MAX {
        return CAPACITY;
    }
    let batch = unsafe { std::slice::from_raw_parts(properties, count as usize) };
    for p in batch {
        let status = check_property(p);
        if status != OK {
            return status;
        }
    }
    OK
}

/// Check a request for a new object sharing an existing mesh.
///
/// # Safety
/// `request` is null or readable, its names terminated or readable to their bound.
#[no_mangle]
pub unsafe extern "C" fn nh_scene_object_new_check(request: *const ObjectNew) -> i32 {
    let Some(r) = (unsafe { request.as_ref() }) else {
        return MALFORMED;
    };
    if r.version != VERSION {
        return VERSION_MISMATCH;
    }
    let names = unsafe { name_ok(r.scene) && name_ok(r.name) && name_ok(r.mesh) };
    if r.size != std::mem::size_of::<ObjectNew>() as u32
        || ![0, u64::from(ID_CU), u64::from(ID_CA)].contains(&r.data_code)
        || !names
    {
        return MALFORMED;
    }
    OK
}

/// True when a column-major 4x4 matrix is a proper rigid motion (affine bottom row
/// `[0, 0, 0, 1]`, orthonormal 3x3 linear part with `det > 0`). Scaled or mirrored
/// transforms are refused because scaled copies must re-mesh for chordal deflection and
/// mirrored copies invert triangle winding.
pub fn is_proper_rigid_matrix(m: &[f32; 16]) -> bool {
    if !m.iter().all(|v| v.is_finite()) {
        return false;
    }
    let bottom_err = f64::from(m[3])
        .abs()
        .max(f64::from(m[7]).abs())
        .max(f64::from(m[11]).abs())
        .max((f64::from(m[15]) - 1.0).abs());
    if bottom_err > 1e-5 {
        return false;
    }
    let c0 = [f64::from(m[0]), f64::from(m[1]), f64::from(m[2])];
    let c1 = [f64::from(m[4]), f64::from(m[5]), f64::from(m[6])];
    let c2 = [f64::from(m[8]), f64::from(m[9]), f64::from(m[10])];
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let cols = [c0, c1, c2];
    for (i, a) in cols.iter().enumerate() {
        for (j, b) in cols.iter().enumerate() {
            let want = if i == j { 1.0 } else { 0.0 };
            if (dot(*a, *b) - want).abs() > 1e-4 {
                return false;
            }
        }
    }
    let cross = [
        c1[1] * c2[2] - c1[2] * c2[1],
        c1[2] * c2[0] - c1[0] * c2[2],
        c1[0] * c2[1] - c1[1] * c2[0],
    ];
    dot(c0, cross) > 0.5
}

/// True when a column-major 4x4 matrix has an identity 3x3 linear part (a pure
/// translation). In that case, vertex and face normals are invariant and the runtime may
/// tag positions changed uniformly without recomputing normals.
pub fn is_pure_translation_matrix(m: &[f32; 16]) -> bool {
    if !is_proper_rigid_matrix(m) {
        return false;
    }
    let diag_err = (f64::from(m[0]) - 1.0)
        .abs()
        .max((f64::from(m[5]) - 1.0).abs())
        .max((f64::from(m[10]) - 1.0).abs());
    let off_err = f64::from(m[1])
        .abs()
        .max(f64::from(m[2]).abs())
        .max(f64::from(m[4]).abs())
        .max(f64::from(m[6]).abs())
        .max(f64::from(m[8]).abs())
        .max(f64::from(m[9]).abs());
    diag_err <= 1e-6 && off_err <= 1e-6
}

/// Check a rigid display-mesh clone request (#493).
///
/// # Safety
/// `request` is null or readable; its names are terminated or readable to their bound;
/// `transform` is null or readable for 16 floats.
#[no_mangle]
pub unsafe extern "C" fn nh_scene_mesh_clone_check(request: *const MeshClone) -> i32 {
    let Some(r) = (unsafe { request.as_ref() }) else {
        return MALFORMED;
    };
    if r.version != VERSION {
        return VERSION_MISMATCH;
    }
    if r.size != std::mem::size_of::<MeshClone>() as u32 || r.flags != 0 || r.reserved != 0 {
        return MALFORMED;
    }
    let names = unsafe {
        name_ok(r.scene)
            && name_ok(r.source_object)
            && name_ok(r.name)
            && (r.faceless_collection.is_null() || name_ok(r.faceless_collection))
    };
    if !names {
        return MALFORMED;
    }
    if !r.transform.is_null() {
        let m = unsafe { &*(r.transform as *const [f32; 16]) };
        if !is_proper_rigid_matrix(m) {
            return MALFORMED;
        }
    }
    OK
}

/// Returns 1 when `transform` is NULL or a pure translation (3x3 linear part is
/// identity), 0 otherwise.
///
/// # Safety
/// `transform` is null or readable for 16 floats.
#[no_mangle]
pub unsafe extern "C" fn nh_scene_mesh_clone_is_pure_translation(transform: *const f32) -> i32 {
    if transform.is_null() {
        return 1;
    }
    let m = unsafe { &*(transform as *const [f32; 16]) };
    i32::from(is_pure_translation_matrix(m))
}

/// Check a batch removal of display objects.
///
/// # Safety
/// `request` is null or readable; `objects` is readable for `count` names.
#[no_mangle]
pub unsafe extern "C" fn nh_scene_remove_check(request: *const Remove) -> i32 {
    let Some(r) = (unsafe { request.as_ref() }) else {
        return MALFORMED;
    };
    if r.version != VERSION {
        return VERSION_MISMATCH;
    }
    if r.size != std::mem::size_of::<Remove>() as u32
        || r.reserved != 0
        || r.flags & !(REMOVE_ORPHAN_MESHES | REMOVE_ORPHANS_MESH_ONLY | REMOVE_UNUSED_MESHES) != 0
        || (r.flags & REMOVE_ORPHANS_MESH_ONLY != 0 && r.flags & REMOVE_ORPHAN_MESHES == 0)
        || (r.flags & REMOVE_UNUSED_MESHES != 0 && r.flags != REMOVE_UNUSED_MESHES)
    {
        return MALFORMED;
    }
    if r.count > BATCH_MAX {
        return CAPACITY;
    }
    let Some(names) = (unsafe { view(r.objects, r.count) }) else {
        return MALFORMED;
    };
    if names.iter().all(|&n| unsafe { name_ok(n) }) {
        OK
    } else {
        MALFORMED
    }
}

/// Check a request for the app-drawn collection.
///
/// # Safety
/// `request` is null or readable, its names terminated or readable to their bound.
#[no_mangle]
pub unsafe extern "C" fn nh_scene_collection_check(request: *const Collection) -> i32 {
    let Some(r) = (unsafe { request.as_ref() }) else {
        return MALFORMED;
    };
    if r.version != VERSION {
        return VERSION_MISMATCH;
    }
    let names = unsafe { name_ok(r.scene) && name_ok(r.name) };
    if r.size != std::mem::size_of::<Collection>() as u32
        || r.reserved != 0
        || r.flags & !COLLECTION_APP_DRAWN != 0
        || !names
    {
        return MALFORMED;
    }
    OK
}

// ---------------------------------------------------------------------------------------
// S3: display materials.
// ---------------------------------------------------------------------------------------

pub const MATERIAL_LAYER: u32 = 1;
pub const MATERIAL_PICTURE: u32 = 2;
/// Append an EXISTING material (no creation) to a mesh / to a legacy curve.
pub const MATERIAL_APPEND_TO_MESH: u32 = 3;
pub const MATERIAL_APPEND_TO_CURVE: u32 = 4;
/// Output flag: the Picture's image could not be read (the material is untextured).
pub const MATERIAL_IMAGE_UNREADABLE: u32 = 1;
/// A material name or image path longer than this is refused. Picture material names
/// embed the absolute image path, so they are bounded like a path, not an ID name; the
/// runtime truncates the stored name exactly as `bpy.data.materials.new` does.
pub const PATH_MAX: usize = 4095;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Material {
    pub version: u32,
    pub size: u32,
    pub mesh: *const c_char,
    pub material: *const c_char,
    pub image: *const c_char,
    pub color: [f64; 4],
    pub kind: u32,
    pub reserved: u32,
}

/// Check a display-material request: a layer colour (finite, 0..=1, no image) or a
/// Picture image (an absolute path, no colour), appended to a named mesh.
///
/// # Safety
/// `request` is null or readable, its strings terminated or readable to their bound.
#[no_mangle]
pub unsafe extern "C" fn nh_scene_material_check(request: *const Material) -> i32 {
    let Some(r) = (unsafe { request.as_ref() }) else {
        return MALFORMED;
    };
    if r.version != VERSION {
        return VERSION_MISMATCH;
    }
    if r.size != std::mem::size_of::<Material>() as u32 || r.reserved != 0 {
        return MALFORMED;
    }
    let mesh = unsafe { name_ok(r.mesh) };
    let material = unsafe { bounded_text(r.material, PATH_MAX, false) }.is_some();
    let value = match r.kind {
        MATERIAL_LAYER => {
            r.image.is_null()
                && r.color
                    .iter()
                    .all(|c| c.is_finite() && (0.0..=1.0).contains(c))
        }
        MATERIAL_PICTURE => {
            r.color == [0.0; 4]
                && unsafe { bounded_text(r.image, PATH_MAX, false) }
                    .is_some_and(|p| p.starts_with('/') || p.get(1..3) == Some(":\\"))
        }
        MATERIAL_APPEND_TO_MESH | MATERIAL_APPEND_TO_CURVE => {
            r.image.is_null() && r.color == [0.0; 4]
        }
        _ => false,
    };
    if mesh && material && value {
        OK
    } else {
        MALFORMED
    }
}

// ---------------------------------------------------------------------------------------
// S4: selection and the active object.
// ---------------------------------------------------------------------------------------

/// `active` is applied (`view_layer.objects.active = <active or None>`).
pub const SELECT_SET_ACTIVE: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Select {
    pub version: u32,
    pub size: u32,
    pub deselect: *const *const c_char,
    pub deselect_count: u64,
    pub select: *const *const c_char,
    pub select_count: u64,
    pub active: *const c_char,
    pub flags: u32,
    pub reserved: u32,
}

unsafe fn names_ok(names: *const *const c_char, count: u64) -> Option<bool> {
    if count > BATCH_MAX {
        return None;
    }
    if count == 0 {
        return Some(true);
    }
    let Some(names) = (unsafe { view(names, count) }) else {
        return Some(false);
    };
    Some(names.iter().all(|&n| unsafe { name_ok(n) }))
}

/// Check a selection write: objects to deselect, then to select (in order), and -- with
/// `SELECT_SET_ACTIVE` -- the active object (null clears it; without the flag it must be
/// null).
///
/// # Safety
/// `request` is null or readable; its arrays hold their counts of terminated names.
#[no_mangle]
pub unsafe extern "C" fn nh_scene_select_check(request: *const Select) -> i32 {
    let Some(r) = (unsafe { request.as_ref() }) else {
        return MALFORMED;
    };
    if r.version != VERSION {
        return VERSION_MISMATCH;
    }
    if r.size != std::mem::size_of::<Select>() as u32
        || r.reserved != 0
        || r.flags & !SELECT_SET_ACTIVE != 0
    {
        return MALFORMED;
    }
    let active_ok = if r.active.is_null() {
        true
    } else {
        r.flags & SELECT_SET_ACTIVE != 0 && unsafe { name_ok(r.active) }
    };
    match unsafe {
        (
            names_ok(r.deselect, r.deselect_count),
            names_ok(r.select, r.select_count),
        )
    } {
        (Some(true), Some(true)) if active_ok => OK,
        (None, _) | (_, None) => CAPACITY,
        _ => MALFORMED,
    }
}

// ---------------------------------------------------------------------------------------
// S6: the library thumbnail scene -- data, properties, curves, removal and the render.
// ---------------------------------------------------------------------------------------

/// A runtime ID code: two ASCII letters, the first in the low byte (`MAKE_ID2`).
pub const fn id_code(a: u8, b: u8) -> u32 {
    a as u32 | (b as u32) << 8
}
pub const ID_OB: u32 = id_code(b'O', b'B');
pub const ID_ME: u32 = id_code(b'M', b'E');
pub const ID_CU: u32 = id_code(b'C', b'U');
pub const ID_CA: u32 = id_code(b'C', b'A');
pub const ID_MA: u32 = id_code(b'M', b'A');
pub const ID_WO: u32 = id_code(b'W', b'O');
pub const ID_SCE: u32 = id_code(b'S', b'C');

pub const RNA_BOOL: u32 = 1;
pub const RNA_INT: u32 = 2;
pub const RNA_FLOAT: u32 = 3;
pub const RNA_TEXT: u32 = 4;
pub const RNA_ID: u32 = 5;
pub const RNA_VALUES_MAX: u32 = 16;

/// The `bpy.data` collections the thumbnail scene creates and removes, by ID code, with
/// the identifier of their `new`/`remove` datablock parameter.
pub const DATA_COLLECTIONS: &[(u32, &str, &str)] = &[
    (ID_OB, "objects", "object"),
    (ID_ME, "meshes", "mesh"),
    (ID_CU, "curves", "curve"),
    (ID_CA, "cameras", "camera"),
    (ID_MA, "materials", "material"),
    (ID_WO, "worlds", "world"),
    (ID_SCE, "scenes", "scene"),
];

/// The property paths the thumbnail scene writes, by owner. Anything else is refused.
pub const THUMBNAIL_PATHS: &[(u32, &str)] = &[
    (ID_OB, "location"),
    (ID_OB, "rotation_euler"),
    (ID_OB, "color"),
    (ID_CA, "type"),
    (ID_CA, "ortho_scale"),
    (ID_CA, "clip_start"),
    (ID_CA, "clip_end"),
    (ID_CU, "dimensions"),
    (ID_CU, "bevel_depth"),
    (ID_CU, "bevel_resolution"),
    (ID_MA, "diffuse_color"),
    (ID_WO, "color"),
    (ID_SCE, "camera"),
    (ID_SCE, "world"),
    (ID_SCE, "render.engine"),
    (ID_SCE, "display.shading.light"),
    (ID_SCE, "display.shading.color_type"),
    (ID_SCE, "display.shading.studio_light"),
    (ID_SCE, "display.shading.show_shadows"),
    (ID_SCE, "display.shading.show_cavity"),
    (ID_SCE, "display.shading.background_type"),
    (ID_SCE, "display.shading.background_color"),
    (ID_SCE, "render.resolution_x"),
    (ID_SCE, "render.resolution_y"),
    (ID_SCE, "render.resolution_percentage"),
    (ID_SCE, "view_settings.view_transform"),
    (ID_SCE, "render.film_transparent"),
    (ID_SCE, "render.image_settings.color_mode"),
    (ID_SCE, "render.image_settings.file_format"),
    (ID_SCE, "render.filepath"),
];

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Rna {
    pub version: u32,
    pub size: u32,
    pub holder: *const c_char,
    pub path: *const c_char,
    pub text: *const c_char,
    pub values: *const f64,
    pub owner_code: u32,
    pub kind: u32,
    pub value_count: u32,
    pub reserved: u32,
}

fn check_rna(r: &Rna) -> i32 {
    if r.version != VERSION {
        return VERSION_MISMATCH;
    }
    if r.size != std::mem::size_of::<Rna>() as u32 || r.reserved != 0 {
        return MALFORMED;
    }
    let path = unsafe { bounded_text(r.path, NAME_MAX, false) };
    if !unsafe { name_ok(r.holder) }
        || !path.is_some_and(|p| THUMBNAIL_PATHS.contains(&(r.owner_code, p)))
    {
        return MALFORMED;
    }
    let numbers = || {
        if r.value_count == 0 || r.value_count > RNA_VALUES_MAX || !r.text.is_null() {
            return None;
        }
        unsafe { view(r.values, u64::from(r.value_count)) }
    };
    let ok = match r.kind {
        RNA_BOOL => numbers().is_some_and(|v| v.iter().all(|&x| x == 0.0 || x == 1.0)),
        RNA_INT => numbers().is_some_and(|v| {
            v.iter()
                .all(|&x| x.fract() == 0.0 && x >= f64::from(i32::MIN) && x <= f64::from(i32::MAX))
        }),
        RNA_FLOAT => numbers().is_some_and(storable),
        RNA_TEXT => {
            r.values.is_null()
                && r.value_count == 0
                && unsafe { bounded_text(r.text, PATH_MAX, true) }.is_some()
        }
        RNA_ID => {
            r.values.is_null()
                && r.value_count == 0
                && (r.text.is_null() || unsafe { name_ok(r.text) })
        }
        _ => false,
    };
    if ok {
        OK
    } else {
        MALFORMED
    }
}

/// Check a batch of thumbnail-scene property writes (`owner.<path> = value`).
///
/// # Safety
/// `entries` holds `count` readable entries whose pointers are terminated or readable to
/// their bounds.
#[no_mangle]
pub unsafe extern "C" fn nh_scene_rna_check(entries: *const Rna, count: u64) -> i32 {
    if count == 0 || count > BATCH_MAX {
        return if count == 0 { MALFORMED } else { CAPACITY };
    }
    let Some(entries) = (unsafe { view(entries, count) }) else {
        return MALFORMED;
    };
    entries
        .iter()
        .map(check_rna)
        .find(|&s| s != OK)
        .unwrap_or(OK)
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DataNew {
    pub version: u32,
    pub size: u32,
    pub name: *const c_char,
    pub kind: *const c_char,
    pub code: u32,
    pub reserved: u32,
}

/// Check `bpy.data.<collection>.new(name[, type])`: cameras, curves (with a type), worlds,
/// scenes or materials.
///
/// # Safety
/// `request` is null or readable, its strings terminated or readable to their bound.
#[no_mangle]
pub unsafe extern "C" fn nh_scene_data_new_check(request: *const DataNew) -> i32 {
    let Some(r) = (unsafe { request.as_ref() }) else {
        return MALFORMED;
    };
    if r.version != VERSION {
        return VERSION_MISMATCH;
    }
    let typed = r.code == ID_CU;
    let kind_ok = if typed {
        unsafe { bounded_text(r.kind, 63, false) }.is_some_and(|k| k == "CURVE")
    } else {
        r.kind.is_null()
    };
    if r.size != std::mem::size_of::<DataNew>() as u32
        || r.reserved != 0
        || ![ID_CU, ID_CA, ID_MA, ID_WO, ID_SCE].contains(&r.code)
        || !kind_ok
        || !unsafe { name_ok(r.name) }
    {
        return MALFORMED;
    }
    OK
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DataRemove {
    pub version: u32,
    pub size: u32,
    pub names: *const *const c_char,
    pub codes: *const u32,
    pub count: u64,
    pub reserved: u64,
}

/// Check `bpy.data.<collection>.remove(id)` for each named ID, in order.
///
/// # Safety
/// `names` and `codes` hold `count` readable entries.
#[no_mangle]
pub unsafe extern "C" fn nh_scene_data_remove_check(request: *const DataRemove) -> i32 {
    let Some(r) = (unsafe { request.as_ref() }) else {
        return MALFORMED;
    };
    if r.version != VERSION {
        return VERSION_MISMATCH;
    }
    if r.size != std::mem::size_of::<DataRemove>() as u32 || r.reserved != 0 {
        return MALFORMED;
    }
    if r.count > BATCH_MAX {
        return CAPACITY;
    }
    let (Some(names), Some(codes)) = (unsafe { view(r.names, r.count) }, unsafe {
        view(r.codes, r.count)
    }) else {
        return MALFORMED;
    };
    let known = |c: &u32| DATA_COLLECTIONS.iter().any(|(k, _, _)| k == c);
    if names.iter().all(|&n| unsafe { name_ok(n) }) && codes.iter().all(known) {
        OK
    } else {
        MALFORMED
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Polylines {
    pub version: u32,
    pub size: u32,
    pub curve: *const c_char,
    pub points: *const f64,
    pub segments: u64,
    pub reserved: u64,
}

/// Check one POLY spline per two-point segment (`points`: 6 doubles per segment).
///
/// # Safety
/// `points` holds `6 * segments` readable doubles.
#[no_mangle]
pub unsafe extern "C" fn nh_scene_polylines_check(request: *const Polylines) -> i32 {
    let Some(r) = (unsafe { request.as_ref() }) else {
        return MALFORMED;
    };
    if r.version != VERSION {
        return VERSION_MISMATCH;
    }
    if r.size != std::mem::size_of::<Polylines>() as u32 || r.reserved != 0 {
        return MALFORMED;
    }
    if r.segments > MAX_PARTS {
        return CAPACITY;
    }
    match unsafe { view(r.points, r.segments * 6) } {
        Some(points) if unsafe { name_ok(r.curve) } && storable(points) => OK,
        _ => MALFORMED,
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Render {
    pub version: u32,
    pub size: u32,
    pub scene: *const c_char,
    pub flags: u32,
    pub reserved: u32,
}

/// `write_still`: the render operator writes the still to the scene's output path.
pub const RENDER_WRITE_STILL: u32 = 1;

/// Check a still render of a named scene.
///
/// # Safety
/// `request` is null or readable, its scene name terminated or readable to its bound.
#[no_mangle]
pub unsafe extern "C" fn nh_scene_render_check(request: *const Render) -> i32 {
    let Some(r) = (unsafe { request.as_ref() }) else {
        return MALFORMED;
    };
    if r.version != VERSION {
        return VERSION_MISMATCH;
    }
    if r.size != std::mem::size_of::<Render>() as u32
        || r.reserved != 0
        || r.flags & !RENDER_WRITE_STILL != 0
        || !unsafe { name_ok(r.scene) }
    {
        return MALFORMED;
    }
    OK
}
