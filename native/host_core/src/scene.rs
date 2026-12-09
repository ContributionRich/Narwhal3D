//! Scene publication (blocker A5): the contract for publishing DISPLAY data into the
//! runtime's scene. C++ (`host/wm_narwhal_scene.cc`) owns every Blender pointer and builds
//! the datablocks; this module owns the request layout and refuses a malformed request
//! before the host touches any Blender data.
//!
//! A display mesh is never document geometry. The exact geometry is the analytic master
//! and its recipe; these buffers are its viewport render mesh, rebuilt freely and never
//! read back, measured, saved or booleaned.
use super::*;
use std::ffi::{c_char, CStr};

/// Longest name in bytes, terminator excluded. MEASURED: Blender 5.2.2 `MAX_ID_NAME` is
/// 258 and the name field holds `MAX_ID_NAME - 2` bytes including the terminator, so a
/// longer request would be truncated by the runtime rather than published as asked.
pub const NAME_MAX: usize = 255;
/// Bounds that keep every derived count inside the runtime's 32-bit signed mesh indices:
/// splitting at real edges can at most give each triangle corner its own vertex.
pub const MAX_VERTICES: u64 = 0x1000_0000;
pub const MAX_TRIANGLES: u64 = 0x2000_0000;
/// Every triangle collapsed or repeated another: there is nothing to draw.
pub const EMPTY: i32 = 9;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DisplayMesh {
    pub version: u32,
    pub size: u32,
    pub scene: *const c_char,
    pub name: *const c_char,
    pub positions: *const f64,
    pub triangles: *const u32,
    pub edges: *const u32,
    pub vertex_count: u64,
    pub triangle_count: u64,
    pub edge_count: u64,
    pub flags: u32,
    pub reserved: u32,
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
unsafe fn name_ok(name: *const c_char) -> bool {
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

fn check(mesh: &DisplayMesh) -> i32 {
    if mesh.version != VERSION {
        return VERSION_MISMATCH;
    }
    if mesh.size != std::mem::size_of::<DisplayMesh>() as u32
        || mesh.flags != 0
        || mesh.reserved != 0
    {
        return MALFORMED;
    }
    if !unsafe { name_ok(mesh.scene) } || !unsafe { name_ok(mesh.name) } {
        return MALFORMED;
    }
    let (vertices, triangles, edges) = (mesh.vertex_count, mesh.triangle_count, mesh.edge_count);
    if vertices == 0 || triangles == 0 {
        return MALFORMED;
    }
    if vertices > MAX_VERTICES || triangles > MAX_TRIANGLES || edges > MAX_TRIANGLES * 3 {
        return CAPACITY;
    }
    if mesh.positions.is_null() || mesh.triangles.is_null() || edges != 0 && mesh.edges.is_null() {
        return MALFORMED;
    }
    let positions = unsafe { std::slice::from_raw_parts(mesh.positions, vertices as usize * 3) };
    // The runtime stores single-precision positions; a value that does not survive that
    // conversion as a finite number cannot be drawn where the document says it is.
    if positions
        .iter()
        .any(|&v| !v.is_finite() || v.abs() > f32::MAX as f64)
    {
        return MALFORMED;
    }
    let tris = unsafe { std::slice::from_raw_parts(mesh.triangles, triangles as usize * 3) };
    if tris.iter().any(|&i| u64::from(i) >= vertices) {
        return MALFORMED;
    }
    if edges != 0 {
        let pairs = unsafe { std::slice::from_raw_parts(mesh.edges, edges as usize * 2) };
        if pairs
            .chunks_exact(2)
            .any(|p| u64::from(p[0]) >= vertices || u64::from(p[1]) >= vertices || p[0] == p[1])
        {
            return MALFORMED;
        }
    }
    OK
}

/// Check a display-mesh publication request. `OK` means the host may build it.
///
/// # Safety
/// `mesh` is null or readable; its non-null buffers are readable for their counts and
/// its names are readable up to their terminator or `NAME_MAX + 1` bytes.
#[no_mangle]
pub unsafe extern "C" fn nh_scene_display_mesh_check(mesh: *const DisplayMesh) -> i32 {
    match unsafe { mesh.as_ref() } {
        Some(mesh) => check(mesh),
        None => MALFORMED,
    }
}
