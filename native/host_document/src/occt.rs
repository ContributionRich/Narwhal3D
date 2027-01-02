// SPDX-License-Identifier: GPL-3.0-or-later
//! Exact OCCT master operations through native/geometry_core's C ABI: the similarity
//! transform a moved master needs and the `.narwhal` schema-1 summary of a master.
//! Without geometry_core linked every call fails by name.
#![allow(unsafe_code)]
use crate::{Error, Result};
use serde_json::{Map, Value};
use std::sync::Arc;

#[cfg_attr(has_geometry_core, allow(dead_code))]
const NOT_BUILT: &str = "geometry_core not linked (set NARWHAL_GEOMETRY_CORE_DIR)";

/// The BinTools encoding the app writes (document_compat.writer_bintools_format, OCCT 8.0.1).
pub const DEFAULT_BINTOOLS_FORMAT: u32 = 4;

#[cfg(has_geometry_core)]
mod sys {
    extern "C" {
        pub fn narwhal_geometry_core_shape_from_brep_data_v1(
            input: *const u8,
            input_length: usize,
            tolerance: f64,
            analytic_tolerance: f64,
            output: *mut u8,
            capacity: usize,
            report: *mut f64,
            detail: *mut u8,
            detail_capacity: usize,
        ) -> i64;
        pub fn narwhal_geometry_core_edge_face_counts_v1(
            input: *const u8,
            length: usize,
            output: *mut u32,
            capacity: usize,
        ) -> i64;
        pub fn narwhal_geometry_core_sub_objects_v1(
            input: *const u8,
            length: usize,
            kind: u32,
            first: usize,
            count: usize,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
        pub fn narwhal_geometry_core_shape_identity_v1(
            input: *const u8,
            length: usize,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
        pub fn narwhal_geometry_core_bevel_affected_edges_v1(
            shape: *const u8,
            shape_length: usize,
            chamfer: u32,
            size: f64,
            chosen: *const u64,
            count: usize,
            output: *mut u64,
            capacity: usize,
        ) -> i64;
        pub fn narwhal_geometry_core_shape_summary_v1(
            input: *const u8,
            length: usize,
            output: *mut f64,
        ) -> i32;
        pub fn narwhal_geometry_core_shape_bounds_v1(
            input: *const u8,
            length: usize,
            output: *mut f64,
        ) -> i32;
        pub fn narwhal_geometry_core_transform_brep_v1(
            input: *const u8,
            length: usize,
            matrix: *const f64,
            format: u32,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
        pub fn narwhal_geometry_core_display_mesh_v1(
            input: *const u8,
            length: usize,
            deflection: f64,
            angle: f64,
            flags: u32,
            codec: u32,
            output: *mut f64,
            capacity: usize,
            detail: *mut u8,
            detail_capacity: usize,
        ) -> i64;
        pub fn narwhal_geometry_core_document_proxy_mesh_v1(
            input: *const u8,
            length: usize,
            codec: u32,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
        pub fn narwhal_geometry_core_brep_description_v1(
            input: *const u8,
            length: usize,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
        pub fn narwhal_geometry_core_faces_from_nurbs_v1(
            input: *const u8,
            length: usize,
            format: u32,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
        pub fn narwhal_geometry_core_step_export_v1(
            input: *const u8,
            length: usize,
            unit: *const std::ffi::c_char,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
        pub fn narwhal_geometry_core_step_import_v1(
            path: *const std::ffi::c_char,
            unit: *const std::ffi::c_char,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
        pub fn narwhal_geometry_core_iges_export_v1(
            inputs: *const *const u8,
            lengths: *const usize,
            count: usize,
            options: *const u8,
            options_length: usize,
            output: *mut u8,
            capacity: usize,
            detail: *mut u8,
            detail_capacity: usize,
        ) -> i64;
        pub fn narwhal_geometry_core_step_compound_export_v1(
            inputs: *const *const u8,
            lengths: *const usize,
            count: usize,
            unit: *const std::ffi::c_char,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
        pub fn narwhal_geometry_core_wire_from_nhc_v1(
            input: *const u8,
            length: usize,
            format: u32,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
        pub fn narwhal_geometry_core_brep_from_nhf2_v1(
            input: *const u8,
            length: usize,
            tolerance: f64,
            format: u32,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
        pub fn narwhal_geometry_core_surface_split_v1(
            input: *const u8,
            length: usize,
            tools: *const u8,
            tools_length: usize,
            pick: *const f64,
            format: u32,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
        pub fn narwhal_geometry_core_isocurve_tools_v1(
            input: *const u8,
            length: usize,
            points: *const f64,
            count: u32,
            direction: u32,
            format: u32,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
        pub fn narwhal_geometry_core_compound_part_v1(
            input: *const u8,
            length: usize,
            index: u32,
            format: u32,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
        pub fn narwhal_geometry_core_compound_v1(
            input: *const u8,
            input_length: usize,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
        pub fn narwhal_geometry_core_join_mapped_v1(
            input: *const u8,
            length: usize,
            tolerance: f64,
            output: *mut u8,
            capacity: usize,
            report: *mut super::JoinReport,
        ) -> i64;
        pub fn narwhal_geometry_core_delete_faces_v1(
            input: *const u8,
            length: usize,
            faces: *const u32,
            count: usize,
            format: u32,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
        pub fn narwhal_geometry_core_merge_edges_v1(
            input: *const u8,
            length: usize,
            a: u32,
            b: u32,
            format: u32,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
        pub fn narwhal_geometry_core_rebuild_edges_v1(
            input: *const u8,
            length: usize,
            tolerance: f64,
            format: u32,
            report: *mut f64,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
        pub fn narwhal_geometry_core_edge_continuity_v1(
            input: *const u8,
            length: usize,
            a: u32,
            b: u32,
            shared: i32,
            samples: u32,
            output: *mut f64,
            reason: *mut u32,
        ) -> i32;
        pub fn narwhal_geometry_core_remove_naked_micro_edges_v1(
            input: *const u8,
            length: usize,
            tolerance: f64,
            format: u32,
            report: *mut f64,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
        pub fn narwhal_geometry_core_join_edges_v1(
            input: *const u8,
            length: usize,
            a: u32,
            b: u32,
            tolerance: f64,
            format: u32,
            report: *mut f64,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
        pub fn narwhal_geometry_core_face_edit_v1(
            input: *const u8,
            length: usize,
            op: u32,
            faces: *const u32,
            count: usize,
            limit: f64,
            format: u32,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
        pub fn narwhal_geometry_core_unroll_v1(
            input: *const u8,
            length: usize,
            faces: *const u32,
            count: usize,
            carry: *const u8,
            carry_length: usize,
            points: *const f64,
            point_count: usize,
            gap: f64,
            joined: u32,
            format: u32,
            output: *mut u8,
            capacity: usize,
            points_out: *mut f64,
        ) -> i64;
        pub fn narwhal_geometry_core_polyhedron_edit_v1(
            input: *const u8,
            length: usize,
            op: u32,
            index: u32,
            params: *const f64,
            param_count: usize,
            format: u32,
            output: *mut u8,
            capacity: usize,
            report: *mut f64,
            reason: *mut i32,
        ) -> i64;
        pub fn narwhal_geometry_core_connect_srf_v2(
            a: *const u8,
            a_length: usize,
            edge_a: u32,
            b: *const u8,
            b_length: usize,
            edge_b: u32,
            line: u32,
            which: u32,
            format: u32,
            output: *mut u8,
            capacity: usize,
            reason: *mut i32,
        ) -> i64;
        pub fn narwhal_geometry_core_solid_edit_v1(
            input: *const u8,
            length: usize,
            op: u32,
            index: u32,
            params: *const f64,
            extra: *const u8,
            extra_length: usize,
            format: u32,
            output: *mut u8,
            capacity: usize,
            report: *mut f64,
            reason: *mut i32,
        ) -> i64;
        pub fn narwhal_geometry_core_inside_solid_v1(
            solid: *const u8,
            solid_length: usize,
            kinds: *const u8,
            lengths: *const usize,
            count: usize,
            data: *const u8,
            data_length: usize,
            tolerance: f64,
            out: *mut u8,
            reason: *mut i32,
        ) -> i32;
        pub fn narwhal_geometry_core_push_pull_v1(
            input: *const u8,
            length: usize,
            faces: *const u32,
            count: usize,
            distance: f64,
            format: u32,
            output: *mut u8,
            capacity: usize,
            reason: *mut i32,
        ) -> i64;
        pub fn narwhal_geometry_core_edge_borders_v1(
            input: *const u8,
            length: usize,
            edge: u32,
            output: *mut u32,
            capacity: usize,
        ) -> i64;
        pub fn narwhal_geometry_core_view_lines_v1(
            data: *const u8,
            length: usize,
            frame: *const f64,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
        pub fn narwhal_geometry_core_silhouette_v1(
            input: *const u8,
            length: usize,
            direction: *const f64,
            format: u32,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
        pub fn narwhal_geometry_core_silhouette_from_v1(
            input: *const u8,
            length: usize,
            eye: *const f64,
            format: u32,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
        pub fn narwhal_geometry_core_face_split_v1(
            input: *const u8,
            length: usize,
            face: u32,
            point: *const f64,
            direction: u32,
            format: u32,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
        pub fn narwhal_geometry_core_face_split_polyline_v1(
            input: *const u8,
            length: usize,
            face: u32,
            points: *const f64,
            count: usize,
            format: u32,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
        pub fn narwhal_geometry_core_shape_common_v1(
            a: *const u8,
            a_length: usize,
            b: *const u8,
            b_length: usize,
            format: u32,
            output: *mut u8,
            capacity: usize,
        ) -> i64;
        pub fn narwhal_geometry_core_part_transform_v1(
            input: *const u8,
            length: usize,
            kind: u32,
            parts: *const u32,
            count: usize,
            matrix: *const f64,
            format: u32,
            output: *mut u8,
            capacity: usize,
            reason: *mut i32,
        ) -> i64;
        pub fn narwhal_geometry_core_face_points_v1(
            input: *const u8,
            length: usize,
            moves: *const f64,
            count: usize,
            format: u32,
            output: *mut u8,
            capacity: usize,
            reason: *mut i32,
        ) -> i64;
        pub fn narwhal_geometry_core_volume_properties_v1(
            input: *const u8,
            length: usize,
            eps: f64,
            only_closed: u32,
            output: *mut f64,
        ) -> i32;
    }
}

fn core_error(code: i64) -> Error {
    Error::new(match code {
        -1 => "refused: an invalid argument or a singular transform (it would flatten the exact master)".to_string(),
        -4 => "refused: OCCT could not apply the transform to the exact master (BRepBuilderAPI_GTransform failed)".to_string(),
        -5 => "the master is not readable OCCT BinTools".to_string(),
        -2 => "the master exceeds the geometry-core limits".to_string(),
        c => format!("geometry-core failure {c}"),
    })
}

pub fn available() -> bool {
    cfg!(has_geometry_core)
}

thread_local! {
    static MEASURES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// How many exact OCCT measures (summary, bounds, transform) ran ON THIS THREAD. A UI
/// thread that must keep drawing (the Library drop) proves with it that the measuring
/// happened on a worker.
pub fn measures_on_this_thread() -> u64 {
    MEASURES.with(|c| c.get())
}

fn count_measure() {
    MEASURES.with(|c| c.set(c.get() + 1));
}

/// The exact tight bounds `[xmin, ymin, zmin, xmax, ymax, zmax]` of a master, the very
/// values [`summary`] records as `bounds` (one shared geometry_core routine), refused in
/// exactly the cases `summary` refuses -- but without measuring airtightness or volume.
pub fn bounds(bytes: &[u8]) -> Result<[f64; 6]> {
    let s = raw_bounds(bytes)?;
    if s[0] == 0.0 {
        return Err(Error::new("the master is an invalid exact OCCT shape"));
    }
    if s[7] >= FACE_NAMES.len() as f64 {
        return Err(Error::new(
            "not implemented yet: a master with offset or other surface faces cannot be summarized",
        ));
    }
    if s[1..7].iter().any(|v| !v.is_finite()) {
        return Err(Error::new("the master has non-finite exact bounds"));
    }
    let mut out = [0.0; 6];
    out.copy_from_slice(&s[1..7]);
    Ok(out)
}

#[cfg(has_geometry_core)]
fn raw_bounds(bytes: &[u8]) -> Result<[f64; 8]> {
    count_measure();
    let mut out = [0.0f64; 8];
    let status = unsafe {
        sys::narwhal_geometry_core_shape_bounds_v1(bytes.as_ptr(), bytes.len(), out.as_mut_ptr())
    };
    if status != 0 {
        return Err(core_error(status as i64));
    }
    Ok(out)
}
#[cfg(not(has_geometry_core))]
fn raw_bounds(_: &[u8]) -> Result<[f64; 8]> {
    Err(Error::new(NOT_BUILT))
}

#[cfg(has_geometry_core)]
fn raw_summary(bytes: &[u8]) -> Result<[f64; 24]> {
    count_measure();
    let mut out = [0.0f64; 24];
    let status = unsafe {
        sys::narwhal_geometry_core_shape_summary_v1(bytes.as_ptr(), bytes.len(), out.as_mut_ptr())
    };
    if status != 0 {
        return Err(core_error(status as i64));
    }
    Ok(out)
}
#[cfg(not(has_geometry_core))]
fn raw_summary(_: &[u8]) -> Result<[f64; 24]> {
    Err(Error::new(NOT_BUILT))
}

/// The master moved by a row-major 4x4 similarity, BinTools at `format`.
#[cfg(has_geometry_core)]
pub fn transform(bytes: &[u8], m: &[f64; 16], format: u32) -> Result<Vec<u8>> {
    count_measure();
    let n = unsafe {
        sys::narwhal_geometry_core_transform_brep_v1(
            bytes.as_ptr(),
            bytes.len(),
            m.as_ptr(),
            format,
            std::ptr::null_mut(),
            0,
        )
    };
    if n < 0 {
        return Err(core_error(n));
    }
    let mut out = vec![0u8; n as usize];
    let k = unsafe {
        sys::narwhal_geometry_core_transform_brep_v1(
            bytes.as_ptr(),
            bytes.len(),
            m.as_ptr(),
            format,
            out.as_mut_ptr(),
            out.len(),
        )
    };
    if k != n {
        return Err(core_error(if k < 0 { k } else { -6 }));
    }
    Ok(out)
}
#[cfg(not(has_geometry_core))]
pub fn transform(_: &[u8], _: &[f64; 16], _: u32) -> Result<Vec<u8>> {
    Err(Error::new(NOT_BUILT))
}

/// Join groups: each group's input indices and whether it is closed.
pub type JoinGroups = Vec<(Vec<u32>, bool)>;

/// geometry_core's `JoinReport` (join_mapped_v1): groups of input indices, closed flags.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct JoinReport {
    pub struct_size: u32,
    pub version: u32,
    pub status: i32,
    pub input_count: u32,
    pub group_count: u32,
    pub offsets: [u32; 257],
    pub members: [u32; 256],
    pub closed: [u32; 256],
}

/// One BinTools compound of `parts`, in order.
#[cfg(has_geometry_core)]
pub fn compound(parts: &[&[u8]]) -> Result<Vec<u8>> {
    let mut input = Vec::new();
    for p in parts {
        input.extend_from_slice(&(p.len() as u64).to_le_bytes());
        input.extend_from_slice(p);
    }
    two_pass("compound", |o, c| unsafe {
        sys::narwhal_geometry_core_compound_v1(input.as_ptr(), input.len(), o, c)
    })
}
#[cfg(not(has_geometry_core))]
pub fn compound(_: &[&[u8]]) -> Result<Vec<u8>> {
    Err(Error::new(NOT_BUILT))
}

/// Every child of the BinTools compound `bytes`, each alone at `format`.
#[cfg(has_geometry_core)]
pub fn compound_parts(bytes: &[u8], format: u32) -> Result<Vec<Vec<u8>>> {
    let mut out = Vec::new();
    for index in 0u32.. {
        let call = |o: *mut u8, c: usize| unsafe {
            sys::narwhal_geometry_core_compound_part_v1(
                bytes.as_ptr(),
                bytes.len(),
                index,
                format,
                o,
                c,
            )
        };
        if call(std::ptr::null_mut(), 0) == -7 {
            break;
        }
        out.push(two_pass("compound part", call)?);
    }
    Ok(out)
}
#[cfg(not(has_geometry_core))]
pub fn compound_parts(_: &[u8], _: u32) -> Result<Vec<Vec<u8>>> {
    Err(Error::new(NOT_BUILT))
}

/// A surface, polysurface or solid split exactly by the shapes in the compound `tools`
/// (OCCT BRepAlgoAPI_Splitter on the whole shape); with `pick`, the piece nearest it is
/// dropped (Trim). Each piece is one shell. Cutters that do not separate it are refused by
/// name.
#[cfg(has_geometry_core)]
pub fn surface_split(
    bytes: &[u8],
    tools: &[u8],
    pick: Option<[f64; 3]>,
    format: u32,
) -> Result<Vec<Vec<u8>>> {
    let p = pick.map(|p| p.to_vec());
    let call = |o: *mut u8, c: usize| unsafe {
        sys::narwhal_geometry_core_surface_split_v1(
            bytes.as_ptr(),
            bytes.len(),
            tools.as_ptr(),
            tools.len(),
            p.as_ref().map_or(std::ptr::null(), |p| p.as_ptr()),
            format,
            o,
            c,
        )
    };
    let n = call(std::ptr::null_mut(), 0);
    if n == -7 {
        return Err(Error::new(
            "refused: the cutting objects do not separate it exactly",
        ));
    }
    if n < 0 {
        return Err(core_error(n));
    }
    compound_parts(&two_pass("surface split", call)?, format)
}
#[cfg(not(has_geometry_core))]
pub fn surface_split(_: &[u8], _: &[u8], _: Option<[f64; 3]>, _: u32) -> Result<Vec<Vec<u8>>> {
    Err(Error::new(NOT_BUILT))
}

/// Split Isocurve's cutters: the one face's own exact isocurves through `points`
/// (`direction` 0 U, 1 V, 2 both) as a compound of edges. A point off the surface is
/// refused by name.
#[cfg(has_geometry_core)]
pub fn isocurve_tools(
    bytes: &[u8],
    points: &[[f64; 3]],
    direction: u32,
    format: u32,
) -> Result<Vec<u8>> {
    let flat: Vec<f64> = points.iter().flatten().copied().collect();
    let count = u32::try_from(points.len()).map_err(|_| Error::new("too many points"))?;
    let call = |o: *mut u8, c: usize| unsafe {
        sys::narwhal_geometry_core_isocurve_tools_v1(
            bytes.as_ptr(),
            bytes.len(),
            flat.as_ptr(),
            count,
            direction,
            format,
            o,
            c,
        )
    };
    let n = call(std::ptr::null_mut(), 0);
    if n == -7 {
        return Err(Error::new(
            "refused: a split point is not on the surface (or it is not one surface)",
        ));
    }
    if n < 0 {
        return Err(core_error(n));
    }
    two_pass("isocurve tools", call)
}
#[cfg(not(has_geometry_core))]
pub fn isocurve_tools(_: &[u8], _: &[[f64; 3]], _: u32, _: u32) -> Result<Vec<u8>> {
    Err(Error::new(NOT_BUILT))
}

/// Exact Join (geometry_core join_mapped_v1: sewing existing boundaries only) of the
/// shapes packed in the compound `input`: the group compound and each group's input
/// indices and closed flag.
#[cfg(has_geometry_core)]
pub fn join_mapped(input: &[u8], tolerance: f64) -> Result<(Vec<u8>, JoinGroups)> {
    let mut report = std::mem::MaybeUninit::<JoinReport>::zeroed();
    let call = |o: *mut u8, c: usize, r: *mut JoinReport| unsafe {
        sys::narwhal_geometry_core_join_mapped_v1(input.as_ptr(), input.len(), tolerance, o, c, r)
    };
    let n = call(std::ptr::null_mut(), 0, report.as_mut_ptr());
    if n == -7 {
        return Err(Error::new(
            "refused: exact Join refused the surfaces (unsupported topology, orientation, \
             trims or tolerance); nothing was approximated",
        ));
    }
    if n < 0 {
        return Err(core_error(n));
    }
    let mut out = vec![0u8; n as usize];
    let k = call(out.as_mut_ptr(), out.len(), report.as_mut_ptr());
    if k != n {
        return Err(core_error(if k < 0 { k } else { -6 }));
    }
    // SAFETY: zero-initialised and written by the call above.
    let r = unsafe { report.assume_init() };
    let groups = (0..r.group_count.min(256) as usize)
        .map(|g| {
            let (a, b) = (r.offsets[g] as usize, r.offsets[g + 1] as usize);
            (r.members[a.min(256)..b.min(256)].to_vec(), r.closed[g] != 0)
        })
        .collect();
    Ok((out, groups))
}
#[cfg(not(has_geometry_core))]
pub fn join_mapped(_: &[u8], _: f64) -> Result<(Vec<u8>, JoinGroups)> {
    Err(Error::new(NOT_BUILT))
}

/// The master without `faces` (0-based OCCT face order) as one exact open shell, BinTools
/// at `format`: the kept faces are the source's own, never refit or tessellated.
#[cfg(has_geometry_core)]
pub fn delete_faces(bytes: &[u8], faces: &[u32], format: u32) -> Result<Vec<u8>> {
    let call = |out: *mut u8, capacity: usize| unsafe {
        sys::narwhal_geometry_core_delete_faces_v1(
            bytes.as_ptr(),
            bytes.len(),
            faces.as_ptr(),
            faces.len(),
            format,
            out,
            capacity,
        )
    };
    let n = call(std::ptr::null_mut(), 0);
    if n == -7 || n == -1 {
        return Err(Error::new(
            "refused: deleting those faces leaves no valid exact surface (choose some faces, each once, not all of them)",
        ));
    }
    if n < 0 {
        return Err(core_error(n));
    }
    let mut out = vec![0u8; n as usize];
    let k = call(out.as_mut_ptr(), out.len());
    if k != n {
        return Err(core_error(if k < 0 { k } else { -6 }));
    }
    Ok(out)
}
#[cfg(not(has_geometry_core))]
pub fn delete_faces(_: &[u8], _: &[u32], _: u32) -> Result<Vec<u8>> {
    Err(Error::new(NOT_BUILT))
}

/// MergeEdge (OURS): the master with edges `a` and `b` (0-based OCCT edge order) joined
/// into one exact edge -- only that pair; faces and every other edge untouched. Counted as
/// a measure on this thread (the UI thread must not run it).
#[cfg(has_geometry_core)]
pub fn merge_edges(bytes: &[u8], a: u32, b: u32, format: u32) -> Result<Vec<u8>> {
    count_measure();
    let call = |out: *mut u8, capacity: usize| unsafe {
        sys::narwhal_geometry_core_merge_edges_v1(
            bytes.as_ptr(),
            bytes.len(),
            a,
            b,
            format,
            out,
            capacity,
        )
    };
    let n = call(std::ptr::null_mut(), 0);
    if n == -7 {
        return Err(Error::new(
            "those edges cannot be merged (pick two adjacent edges of the same faces that meet smoothly, where no other edge meets)",
        ));
    }
    if n < 0 {
        return Err(core_error(n));
    }
    let mut out = vec![0u8; n as usize];
    let k = call(out.as_mut_ptr(), out.len());
    if k != n {
        return Err(core_error(if k < 0 { k } else { -6 }));
    }
    Ok(out)
}
#[cfg(not(has_geometry_core))]
pub fn merge_edges(_: &[u8], _: u32, _: u32, _: u32) -> Result<Vec<u8>> {
    Err(Error::new(NOT_BUILT))
}

/// What [`rebuild_edges`] did.
#[derive(Clone, Debug, PartialEq)]
pub struct RebuiltEdges {
    /// The shape with the new curves as BinTools; None: no edge got one.
    pub bytes: Option<Vec<u8>>,
    /// Edges with a new curve, and how many of those curves are approximations.
    pub rebuilt: u32,
    pub approximate: u32,
    /// The largest distance of those edges from the trims of their faces, before and after.
    pub before: f64,
    pub after: f64,
    /// Edges still farther off than the tolerance, and the largest distance of those.
    pub left: u32,
    pub worst: f64,
}

/// RebuildEdges (OURS): a new 3-D curve for every edge of `bytes` farther than `tolerance`
/// from the trims of its faces. Surfaces, trims and other edges stay as they are.
/// Counted as a measure on this thread (the UI thread must not run it).
#[cfg(has_geometry_core)]
pub fn rebuild_edges(bytes: &[u8], tolerance: f64, format: u32) -> Result<RebuiltEdges> {
    count_measure();
    let mut report = [0.0f64; 8];
    let mut call = |out: *mut u8, capacity: usize| {
        let n = unsafe {
            sys::narwhal_geometry_core_rebuild_edges_v1(
                bytes.as_ptr(),
                bytes.len(),
                tolerance,
                format,
                report.as_mut_ptr(),
                out,
                capacity,
            )
        };
        (n, report)
    };
    let (n, r) = call(std::ptr::null_mut(), 0);
    if n == -7 {
        return Err(Error::new(match r[6] as u32 {
            2 => "it has no faces",
            _ => "OCCT makes no valid shape with its edges rebuilt",
        }));
    }
    if n < 0 {
        return Err(core_error(n));
    }
    let mut out = vec![0u8; n as usize];
    if n > 0 {
        let (k, _) = call(out.as_mut_ptr(), out.len());
        if k != n {
            return Err(core_error(if k < 0 { k } else { -6 }));
        }
    }
    Ok(RebuiltEdges {
        bytes: (n > 0).then_some(out),
        rebuilt: r[0] as u32,
        approximate: r[3] as u32,
        before: r[1],
        after: r[2],
        left: r[4] as u32,
        worst: r[5],
    })
}
#[cfg(not(has_geometry_core))]
pub fn rebuild_edges(_: &[u8], _: f64, _: u32) -> Result<RebuiltEdges> {
    Err(Error::new(NOT_BUILT))
}

/// EdgeContinuity (OURS): the two faces at edge `a` of the only one of `parts` (`shared`), or
/// those at naked edge `a` of the first and `b` of the last (0-based OCCT edge order),
/// compared at `samples` places along edge `a`: 11 values each, as geometry_core
/// `edge_continuity_v1` tells. Counted as a measure on this thread (the UI thread must not
/// run it).
#[cfg(has_geometry_core)]
pub fn edge_continuity(
    parts: &[&[u8]],
    a: u32,
    b: u32,
    shared: bool,
    samples: u32,
) -> Result<Vec<f64>> {
    count_measure();
    let input = compound(parts)?;
    let mut out = vec![0.0f64; samples as usize * 11];
    let mut reason = 0;
    let status = unsafe {
        sys::narwhal_geometry_core_edge_continuity_v1(
            input.as_ptr(),
            input.len(),
            a,
            b,
            i32::from(shared),
            samples,
            out.as_mut_ptr(),
            &mut reason,
        )
    };
    match status {
        0 => Ok(out),
        -7 => Err(Error::new(match reason {
            1 => "there is no such edge",
            2 => "the edge is not between exactly two faces",
            3 => "both edges must be naked",
            _ => "the edge has no exact curve on its faces",
        })),
        n => Err(core_error(i64::from(n))),
    }
}
#[cfg(not(has_geometry_core))]
pub fn edge_continuity(_: &[&[u8]], _: u32, _: u32, _: bool, _: u32) -> Result<Vec<f64>> {
    Err(Error::new(NOT_BUILT))
}

/// What [`remove_naked_micro_edges`] did.
#[derive(Clone, Debug, PartialEq)]
pub struct MicroEdges {
    /// The shape without the edges as BinTools; None: no edge was removed.
    pub bytes: Option<Vec<u8>>,
    /// Naked edges removed, and naked micro edges left (a loop of that one edge, or one
    /// ShapeFix would not take out).
    pub removed: u32,
    pub left: u32,
}

/// RemoveAllNakedMicroEdges (OURS): naked edges of `bytes` shorter than `tolerance` taken
/// out of their loops (ShapeFix). Surfaces, shared edges and the curves of all other edges
/// stay as they are. Counted as a measure on this thread (the UI thread must not run it).
#[cfg(has_geometry_core)]
pub fn remove_naked_micro_edges(bytes: &[u8], tolerance: f64, format: u32) -> Result<MicroEdges> {
    count_measure();
    let mut report = [0.0f64; 3];
    let mut call = |out: *mut u8, capacity: usize| {
        let n = unsafe {
            sys::narwhal_geometry_core_remove_naked_micro_edges_v1(
                bytes.as_ptr(),
                bytes.len(),
                tolerance,
                format,
                report.as_mut_ptr(),
                out,
                capacity,
            )
        };
        (n, report)
    };
    let (n, r) = call(std::ptr::null_mut(), 0);
    if n == -7 {
        return Err(Error::new(match r[2] as u32 {
            2 => "it has no faces",
            _ => "OCCT makes no valid shape without its micro edges",
        }));
    }
    if n < 0 {
        return Err(core_error(n));
    }
    let mut out = vec![0u8; n as usize];
    if n > 0 {
        let (k, _) = call(out.as_mut_ptr(), out.len());
        if k != n {
            return Err(core_error(if k < 0 { k } else { -6 }));
        }
    }
    Ok(MicroEdges {
        bytes: (n > 0).then_some(out),
        removed: r[0] as u32,
        left: r[1] as u32,
    })
}
#[cfg(not(has_geometry_core))]
pub fn remove_naked_micro_edges(_: &[u8], _: f64, _: u32) -> Result<MicroEdges> {
    Err(Error::new(NOT_BUILT))
}

/// Two naked edges joined into one (see [`join_edges`]).
#[derive(Clone, Debug, PartialEq)]
pub struct JoinedEdges {
    /// The joined surface, polysurface or solid as BinTools.
    pub bytes: Vec<u8>,
    /// The largest distance between the two edges.
    pub separation: f64,
    /// The tolerance of the shared edge: it covers the separation.
    pub tolerance: f64,
    /// Edges of the result that bound only one face.
    pub naked: u32,
    /// The result is a closed solid.
    pub closed: bool,
}

/// JoinEdge (OURS): naked edge `a` of the first of `parts` and naked edge `b` of the last
/// (0-based OCCT edge order; one part: both of it) as one shared edge. Surfaces, curves and
/// trims stay as they are. `tolerance` is the document's. Refused by reason, never forced.
/// Counted as a measure on this thread (the UI thread must not run it).
#[cfg(has_geometry_core)]
pub fn join_edges(
    parts: &[&[u8]],
    a: u32,
    b: u32,
    tolerance: f64,
    format: u32,
) -> Result<JoinedEdges> {
    count_measure();
    let input = compound(parts)?;
    let mut report = [0.0f64; 5];
    let mut call = |out: *mut u8, capacity: usize| {
        let n = unsafe {
            sys::narwhal_geometry_core_join_edges_v1(
                input.as_ptr(),
                input.len(),
                a,
                b,
                tolerance,
                format,
                report.as_mut_ptr(),
                out,
                capacity,
            )
        };
        (n, report)
    };
    let (n, r) = call(std::ptr::null_mut(), 0);
    if n == -7 {
        return Err(Error::new(match r[4] as u32 {
            1 => "those are not two different edges",
            2 => "a picked edge is not naked (it already joins two faces, or is a seam)",
            3 => "the edges correspond only partly -- they must run beside each other over their whole length",
            4 => "the edges are too far apart for the size of the faces beside them",
            5 => "the faces beside the edges face opposite ways in one object, so they cannot be joined",
            6 => "not implemented yet: only edges of surfaces and polysurfaces can be joined",
            _ => "OCCT makes no valid shape with those edges joined",
        }));
    }
    if n < 0 {
        return Err(core_error(n));
    }
    let mut out = vec![0u8; n as usize];
    let (k, _) = call(out.as_mut_ptr(), out.len());
    if k != n {
        return Err(core_error(if k < 0 { k } else { -6 }));
    }
    Ok(JoinedEdges {
        bytes: out,
        separation: r[0],
        tolerance: r[1],
        naked: r[2] as u32,
        closed: r[3] != 0.0,
    })
}
#[cfg(not(has_geometry_core))]
pub fn join_edges(_: &[&[u8]], _: u32, _: u32, _: f64, _: u32) -> Result<JoinedEdges> {
    Err(Error::new(NOT_BUILT))
}

/// Exact face edit `op` (geometry_core `face_edit_v1`, see `Document::face_edited`).
/// Counted as a measure on this thread (the UI thread must not run it).
#[cfg(has_geometry_core)]
pub fn face_edit(bytes: &[u8], op: u32, faces: &[u32], limit: f64, format: u32) -> Result<Vec<u8>> {
    count_measure();
    let call = |out: *mut u8, capacity: usize| unsafe {
        sys::narwhal_geometry_core_face_edit_v1(
            bytes.as_ptr(),
            bytes.len(),
            op,
            faces.as_ptr(),
            faces.len(),
            limit,
            format,
            out,
            capacity,
        )
    };
    let n = call(std::ptr::null_mut(), 0);
    if n == -7 {
        return Err(Error::new(match op {
            1 => "those faces have no border edges",
            2 => "that face is already untrimmed (or cannot be rebuilt on its surface)",
            3 => "there are no adjacent coplanar faces to merge",
            8 => "those faces are not two adjacent planar faces on one plane (or, with MergeAllCoplanar, the face has no planar neighbour on its plane)",
            9 => "that edge does not separate two faces on one exact surface (only an edge between faces of the same plane or surface can be removed)",
            13 => "that edge cannot be unjoined: pick an edge shared by two faces (a naked edge, a seam, or an edge whose unjoining would cut a face loose is refused)",
            10 => "there are no edges to merge (only edges that continue each other exactly on the same faces merge)",
            5 | 6 => "that edge is not a trim of one surface: pick an edge only one surface has (a seam, a shared edge or a natural edge of an untrimmed surface cannot be untrimmed)",
            14 => "its trims cannot be carried onto the rebuilt surface (a closed surface, a changed domain, or trims that would not bound a valid face)",
            11 | 12 => "that face already has the natural boundary of its surface (or cannot be rebuilt on it)",
            _ => "there is no hole to remove there (a hole must be an inner boundary that keeps the shape closed)",
        }));
    }
    if n < 0 {
        return Err(core_error(n));
    }
    let mut out = vec![0u8; n as usize];
    let k = call(out.as_mut_ptr(), out.len());
    if k != n {
        return Err(core_error(if k < 0 { k } else { -6 }));
    }
    Ok(out)
}
#[cfg(not(has_geometry_core))]
pub fn face_edit(_: &[u8], _: u32, _: &[u32], _: f64, _: u32) -> Result<Vec<u8>> {
    Err(Error::new(NOT_BUILT))
}

/// UnrollSrf with what goes along (geometry_core `unroll_v1`): the BinTools compound
/// `[flat result, carried curves]` and each point's place (None: on no picked face).
/// Counted as a measure on this thread.
#[cfg(has_geometry_core)]
#[allow(clippy::type_complexity)]
pub fn unroll(
    bytes: &[u8],
    faces: &[u32],
    carry: &[u8],
    points: &[[f64; 3]],
    gap: f64,
    joined: bool,
    format: u32,
) -> Result<(Vec<u8>, Vec<Option<[f64; 3]>>)> {
    count_measure();
    let flat_in: Vec<f64> = points.iter().flatten().copied().collect();
    let mut moved = vec![0.0; flat_in.len()];
    let mut call = |out: *mut u8, capacity: usize| unsafe {
        sys::narwhal_geometry_core_unroll_v1(
            bytes.as_ptr(),
            bytes.len(),
            faces.as_ptr(),
            faces.len(),
            carry.as_ptr(),
            carry.len(),
            flat_in.as_ptr(),
            points.len(),
            gap,
            u32::from(joined),
            format,
            out,
            capacity,
            moved.as_mut_ptr(),
        )
    };
    let n = call(std::ptr::null_mut(), 0);
    if n == -7 {
        return Err(Error::new(
            "not developable exactly (or the joined pieces would not make one valid polysurface)",
        ));
    }
    if n < 0 {
        return Err(core_error(n));
    }
    let mut out = vec![0u8; n as usize];
    let k = call(out.as_mut_ptr(), out.len());
    if k != n {
        return Err(core_error(if k < 0 { k } else { -6 }));
    }
    let places = moved
        .chunks(3)
        .map(|c| c.iter().all(|v| v.is_finite()).then(|| [c[0], c[1], c[2]]))
        .collect();
    Ok((out, places))
}
#[cfg(not(has_geometry_core))]
#[allow(clippy::type_complexity)]
pub fn unroll(
    _: &[u8],
    _: &[u32],
    _: &[u8],
    _: &[[f64; 3]],
    _: f64,
    _: bool,
    _: u32,
) -> Result<(Vec<u8>, Vec<Option<[f64; 3]>>)> {
    Err(Error::new(NOT_BUILT))
}

/// A polyhedron edit's result (see `Document::polyhedron_edited`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PolyhedronEdit {
    /// The edited shape as BinTools (op 0: the description); None when nothing changed.
    pub bytes: Option<Vec<u8>>,
    /// geometry_core `polyhedron_edit_v1`'s report: rebuilds and folds [faces changed,
    /// bilinear faces, volume]; RefitTrim [degree in the fitting direction, edge deviation, new
    /// area, surface deviation].
    pub report: [f64; 4],
}

/// Polyhedron edit `op` of BinTools `bytes` (geometry_core `polyhedron_edit_v1`: 0 describe,
/// 1/2 new vertex points, 3 RefitTrim (`index` an edge), 4 FoldFace) at face `index` with
/// `params`. Refusals name their reason. Counted as a measure on this thread.
#[cfg(has_geometry_core)]
pub fn polyhedron_edit(
    bytes: &[u8],
    op: u32,
    index: u32,
    params: &[f64],
    format: u32,
) -> Result<PolyhedronEdit> {
    count_measure();
    let (mut reason, mut report) = (0i32, [0.0f64; 4]);
    let mut call = |out: *mut u8, capacity: usize| unsafe {
        sys::narwhal_geometry_core_polyhedron_edit_v1(
            bytes.as_ptr(),
            bytes.len(),
            op,
            index,
            if params.is_empty() {
                std::ptr::null()
            } else {
                params.as_ptr()
            },
            params.len(),
            format,
            out,
            capacity,
            report.as_mut_ptr(),
            &mut reason,
        )
    };
    let n = call(std::ptr::null_mut(), 0);
    if n == -7 {
        return Err(Error::new(match reason {
            1 => "not implemented yet: curved faces (only planar faces can be edited this way)"
                .to_string(),
            2 => "not implemented yet: curved edges (only straight edges can be edited this way)"
                .into(),
            3 => "a face would not stay planar and has more than four sides".into(),
            5 => "not implemented yet: only one closed solid can be edited this way".into(),
            6 if op == 3 => "not implemented yet: only a single trimmed surface can be refit \
                             (extract the face first)"
                .into(),
            6 => "there is no such face".into(),
            7 => "nothing to refit: the edge is not trimmed (it lies on its surface's own \
                  boundary)"
                .into(),
            9 => "the number of points does not match the vertices".into(),
            10 => "that edge is not an edge of the face".into(),
            11 => "the turned face does not meet the planes of its neighbours at one point".into(),
            12 => "a face would turn inside out".into(),
            13 => "the folding axis must lie on the face and cross it".into(),
            14 => "not implemented yet: folding a face with holes".into(),
            20 => "the edge does not cross the full U or V range of its surface".into(),
            21 => "the edge turns back across its surface (it cannot be one boundary)".into(),
            22 => "the face is not on one side of the edge".into(),
            23 => "not implemented yet: refitting a surface with holes".into(),
            24 => "not implemented yet: refitting a surface with other trims".into(),
            25 => "the surface could not be fit to the edge".into(),
            _ => "the result would not be a valid shape".into(),
        }));
    }
    if n < 0 {
        return Err(core_error(n));
    }
    if n == 0 {
        return Ok(PolyhedronEdit {
            bytes: None,
            report,
        });
    }
    let mut out = vec![0u8; n as usize];
    let k = call(out.as_mut_ptr(), out.len());
    if k != n {
        return Err(core_error(if k < 0 { k } else { -6 }));
    }
    Ok(PolyhedronEdit {
        bytes: Some(out),
        report,
    })
}
#[cfg(not(has_geometry_core))]
pub fn polyhedron_edit(_: &[u8], _: u32, _: u32, _: &[f64], _: u32) -> Result<PolyhedronEdit> {
    Err(Error::new(NOT_BUILT))
}

/// ConnectSrf (OURS): single face `a` extended past its edge `edge_a`, and `b` past `edge_b`,
/// to the exact curve where they meet and trimmed there, curved surfaces straight on (`line`)
/// or smoothly; `which` 0 gives
/// `a`'s result, 1 `b`'s. Refusals name their reason. Counted as a measure on this thread.
#[cfg(has_geometry_core)]
#[allow(clippy::too_many_arguments)]
pub fn connect_srf(
    a: &[u8],
    edge_a: u32,
    b: &[u8],
    edge_b: u32,
    line: bool,
    which: u32,
    format: u32,
) -> Result<Vec<u8>> {
    count_measure();
    let mut reason = 0i32;
    let mut call = |out: *mut u8, capacity: usize| unsafe {
        sys::narwhal_geometry_core_connect_srf_v2(
            a.as_ptr(),
            a.len(),
            edge_a,
            b.as_ptr(),
            b.len(),
            edge_b,
            u32::from(line),
            which,
            format,
            out,
            capacity,
            &mut reason,
        )
    };
    let n = call(std::ptr::null_mut(), 0);
    if n == -7 {
        return Err(Error::new(match reason {
            1 => "not implemented yet: only planes, cylinders, cones, spheres, tori and extruded walls can be connected so far",
            2 => "the surfaces cannot meet (they are parallel, or their intersection runs along the extension)",
            3 => "not implemented yet: the picked edge of a planar surface must be a straight line",
            4 => "their intersection crosses the picked edge (one end would extend and the other shrink)",
            5 => "each object must be a single surface",
            7 => "not implemented yet: these surfaces do not cross in a line, a circle or another curve that is known exactly",
            8 => "a surface that is closed, or that has a side of one point, cannot be connected",
            9 => "not implemented yet: a curved surface must be untrimmed",
            10 => "the surfaces do not meet from side to side within reach of the picked edges",
            11 => "not implemented yet: Extension=Line for this surface; use Extension=Smooth",
            12 => "the surfaces meet at the picked edges already; nothing changed",
            _ => "that edge is not an edge of the surface",
        }));
    }
    if n < 0 {
        return Err(core_error(n));
    }
    let mut out = vec![0u8; n as usize];
    let k = call(out.as_mut_ptr(), out.len());
    if k != n {
        return Err(core_error(if k < 0 { k } else { -6 }));
    }
    Ok(out)
}
#[cfg(not(has_geometry_core))]
pub fn connect_srf(_: &[u8], _: u32, _: &[u8], _: u32, _: bool, _: u32, _: u32) -> Result<Vec<u8>> {
    Err(Error::new(NOT_BUILT))
}
/// A solid edit's result (see `Document::solid_edited`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SolidEdit {
    /// The edited shape as BinTools; None when nothing changed.
    pub bytes: Option<Vec<u8>>,
    /// `cpp/solid_edit.inc`'s report: Inset [inner area]; SolidRepair [edges closed, naked
    /// edges left, 1 when solid]; ReplaceEdge [largest distance from the faces, new length].
    pub report: [f64; 4],
}

/// Exact solid edit `op` (1 Inset, 2 SolidRepair, 3 ReplaceEdge) of a master at face or
/// edge `index` (geometry_core `solid_edit_v1`). Refusals name their reason. Counted as a
/// measure on this thread.
#[cfg(has_geometry_core)]
pub fn solid_edit(
    bytes: &[u8],
    op: u32,
    index: u32,
    params: [f64; 2],
    extra: &[u8],
    format: u32,
) -> Result<SolidEdit> {
    count_measure();
    let (mut reason, mut report) = (0i32, [0.0f64; 4]);
    let mut call = |out: *mut u8, capacity: usize| unsafe {
        sys::narwhal_geometry_core_solid_edit_v1(
            bytes.as_ptr(),
            bytes.len(),
            op,
            index,
            params.as_ptr(),
            if extra.is_empty() {
                std::ptr::null()
            } else {
                extra.as_ptr()
            },
            extra.len(),
            format,
            out,
            capacity,
            report.as_mut_ptr(),
            &mut reason,
        )
    };
    let n = call(std::ptr::null_mut(), 0);
    if n == -7 {
        return Err(Error::new(match reason {
            1 => "not implemented yet: only a planar face can be inset".to_string(),
            2 => "that distance is too large for the face (the inset would fold over)".into(),
            3 => "not implemented yet: Depth needs one closed solid".into(),
            4 => "not implemented yet: a face with holes cannot be inset".into(),
            5 => "not implemented yet: the replacement must be one curve (not a polycurve)".into(),
            6 => "the curve's ends are not the edge's ends".into(),
            7 => format!(
                "the curve is {} from the surface, more than the tolerance",
                report[0]
            ),
            8 => "there is no such face or edge".into(),
            10 => "not implemented yet: a seam edge cannot be replaced".into(),
            _ => "the result would not be a valid shape".into(),
        }));
    }
    if n < 0 {
        return Err(core_error(n));
    }
    if n == 0 {
        return Ok(SolidEdit {
            bytes: None,
            report,
        });
    }
    let mut out = vec![0u8; n as usize];
    let k = call(out.as_mut_ptr(), out.len());
    if k != n {
        return Err(core_error(if k < 0 { k } else { -6 }));
    }
    Ok(SolidEdit {
        bytes: Some(out),
        report,
    })
}
#[cfg(not(has_geometry_core))]
pub fn solid_edit(_: &[u8], _: u32, _: u32, _: [f64; 2], _: &[u8], _: u32) -> Result<SolidEdit> {
    Err(Error::new(NOT_BUILT))
}

/// A thing [`inside_solid`] looks at, by its exact geometry.
#[derive(Clone, Debug)]
pub enum InsidePart {
    /// An exact shape (BinTools).
    Shape(std::sync::Arc<[u8]>),
    Points(Vec<[f64; 3]>),
    Polyline(Vec<[f64; 3]>),
    /// A mesh's own triangles.
    Triangles(Vec<[[f64; 3]; 3]>),
}

/// For each part, whether it lies completely inside the closed solid `solid` or on its
/// boundary, within `tolerance` (geometry_core `inside_solid_v1`); None: the kernel cannot
/// tell. Refused when `solid` is not one closed solid. Counted as a measure on this thread.
#[cfg(has_geometry_core)]
pub fn inside_solid(
    solid: &[u8],
    parts: &[InsidePart],
    tolerance: f64,
) -> Result<Vec<Option<bool>>> {
    count_measure();
    let (mut kinds, mut lengths, mut data) = (Vec::new(), Vec::new(), Vec::new());
    for part in parts {
        let start = data.len();
        let mut put = |p: &[[f64; 3]]| {
            data.extend(p.iter().flatten().flat_map(|v| v.to_ne_bytes()));
        };
        kinds.push(match part {
            InsidePart::Shape(bytes) => {
                data.extend_from_slice(bytes);
                0u8
            }
            InsidePart::Points(p) => {
                put(p);
                1
            }
            InsidePart::Polyline(p) => {
                put(p);
                2
            }
            InsidePart::Triangles(t) => {
                t.iter().for_each(|t| put(t));
                3
            }
        });
        lengths.push(data.len() - start);
    }
    let (mut out, mut reason) = (vec![0u8; parts.len()], 0i32);
    let status = unsafe {
        sys::narwhal_geometry_core_inside_solid_v1(
            solid.as_ptr(),
            solid.len(),
            kinds.as_ptr(),
            lengths.as_ptr(),
            parts.len(),
            data.as_ptr(),
            data.len(),
            tolerance,
            out.as_mut_ptr(),
            &mut reason,
        )
    };
    match status {
        0 => {}
        -7 => return Err(Error::new("it is not one closed solid")),
        n => return Err(core_error(i64::from(n))),
    }
    let answer = |v: u8| match v {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    };
    Ok(out.into_iter().map(answer).collect())
}
#[cfg(not(has_geometry_core))]
pub fn inside_solid(_: &[u8], _: &[InsidePart], _: f64) -> Result<Vec<Option<bool>>> {
    Err(Error::new(NOT_BUILT))
}

/// PushPull (OURS): the planar `faces` (0-based) of one closed solid offset by `distance`
/// along their outward normals, the faces around them extended or trimmed on their own
/// surfaces. Refusals name their reason. Counted as a measure on this thread.
#[cfg(has_geometry_core)]
pub fn push_pull(bytes: &[u8], faces: &[u32], distance: f64, format: u32) -> Result<Vec<u8>> {
    count_measure();
    let mut reason = 0i32;
    let mut call = |out: *mut u8, capacity: usize| unsafe {
        sys::narwhal_geometry_core_push_pull_v1(
            bytes.as_ptr(),
            bytes.len(),
            faces.as_ptr(),
            faces.len(),
            distance,
            format,
            out,
            capacity,
            &mut reason,
        )
    };
    let n = call(std::ptr::null_mut(), 0);
    if n == -7 {
        return Err(Error::new(match reason {
            1 => "it is not a closed polysurface",
            2 => "it has no such face",
            3 => "not implemented yet: only planar faces can be pushed or pulled so far",
            4 => "not implemented yet: a face around the picked one is curved or slanted in a way that cannot be extended exactly so far (planes, and surfaces that run straight along the push, can)",
            5 => "an edge of the face would shrink to nothing at that distance",
            6 => "the face would run into, or right through, another part of the solid",
            _ => "the result would not be one closed solid",
        }));
    }
    if n < 0 {
        return Err(core_error(n));
    }
    let mut out = vec![0u8; n as usize];
    let k = call(out.as_mut_ptr(), out.len());
    if k != n {
        return Err(core_error(if k < 0 { k } else { -6 }));
    }
    Ok(out)
}
#[cfg(not(has_geometry_core))]
pub fn push_pull(_: &[u8], _: &[u32], _: f64, _: u32) -> Result<Vec<u8>> {
    Err(Error::new(NOT_BUILT))
}

/// What an edge is to one of the faces it bounds (see `Document::edge_borders`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EdgeBorder {
    /// The face, 0-based OCCT face order.
    pub face: u32,
    /// The edge is on the face's outer boundary; else it bounds a hole of it.
    pub outer: bool,
    /// The edge is a seam (or a degenerate edge) of the face, not a boundary.
    pub seam: bool,
}

/// The faces edge `edge` (0-based) bounds (geometry_core `edge_borders_v1`). Counted as a
/// measure on this thread.
#[cfg(has_geometry_core)]
pub fn edge_borders(bytes: &[u8], edge: u32) -> Result<Vec<EdgeBorder>> {
    count_measure();
    let call = |out: *mut u32, capacity: usize| unsafe {
        sys::narwhal_geometry_core_edge_borders_v1(bytes.as_ptr(), bytes.len(), edge, out, capacity)
    };
    let n = call(std::ptr::null_mut(), 0);
    if n == -7 {
        return Err(Error::new("there is no such edge"));
    }
    if n < 0 {
        return Err(core_error(n));
    }
    let mut out = vec![0u32; n as usize];
    let k = call(out.as_mut_ptr(), out.len());
    if k != n {
        return Err(core_error(if k < 0 { k } else { -6 }));
    }
    let border = |v: u32| EdgeBorder {
        face: v / 4,
        outer: v & 1 != 0,
        seam: v & 2 != 0,
    };
    Ok(out.into_iter().map(border).collect())
}
#[cfg(not(has_geometry_core))]
pub fn edge_borders(_: &[u8], _: u32) -> Result<Vec<EdgeBorder>> {
    Err(Error::new(NOT_BUILT))
}

/// The exact outline of a master for a parallel view along `direction` (geometry_core
/// `silhouette_v1`, see `Document::silhouette_of`). Counted as a measure on this thread.
#[cfg(has_geometry_core)]
pub fn silhouette(bytes: &[u8], direction: [f64; 3], format: u32) -> Result<Vec<u8>> {
    silhouette_call(bytes, direction, format, false)
}

/// As [`silhouette`] for a perspective view from `eye` (geometry_core `silhouette_from_v1`).
#[cfg(has_geometry_core)]
pub fn silhouette_from(bytes: &[u8], eye: [f64; 3], format: u32) -> Result<Vec<u8>> {
    silhouette_call(bytes, eye, format, true)
}
#[cfg(not(has_geometry_core))]
pub fn silhouette_from(_: &[u8], _: [f64; 3], _: u32) -> Result<Vec<u8>> {
    Err(Error::new(NOT_BUILT))
}

#[cfg(has_geometry_core)]
fn silhouette_call(bytes: &[u8], v: [f64; 3], format: u32, eye: bool) -> Result<Vec<u8>> {
    count_measure();
    let call = |out: *mut u8, capacity: usize| unsafe {
        let f = if eye {
            sys::narwhal_geometry_core_silhouette_from_v1
        } else {
            sys::narwhal_geometry_core_silhouette_v1
        };
        f(
            bytes.as_ptr(),
            bytes.len(),
            v.as_ptr(),
            format,
            out,
            capacity,
        )
    };
    let n = call(std::ptr::null_mut(), 0);
    if n == -7 {
        return Err(Error::new("it has no outline from this view"));
    }
    if n == -8 {
        return Err(Error::new(
            "not implemented yet: the outline of a torus seen off its axis or in perspective, \
             or of a freeform face, is no analytic curve",
        ));
    }
    if n < 0 {
        return Err(core_error(n));
    }
    let mut out = vec![0u8; n as usize];
    let k = call(out.as_mut_ptr(), out.len());
    if k != n {
        return Err(core_error(if k < 0 { k } else { -6 }));
    }
    Ok(out)
}
#[cfg(not(has_geometry_core))]
pub fn silhouette(_: &[u8], _: [f64; 3], _: u32) -> Result<Vec<u8>> {
    Err(Error::new(NOT_BUILT))
}

/// The visible and hidden lines of `shapes`, hidden together, for a parallel view with the
/// orthonormal `axes` toward the eye, right and up (geometry_core `view_lines_v1`, see
/// `Document::view_lines`). Counted as a measure on this thread.
#[cfg(has_geometry_core)]
pub fn view_lines(shapes: &[Arc<[u8]>], axes: [[f64; 3]; 3]) -> Result<Vec<u8>> {
    count_measure();
    let mut packed = Vec::new();
    for s in shapes {
        packed.extend((s.len() as u64).to_le_bytes());
        packed.extend_from_slice(s);
    }
    let compound = refusable_two_pass(
        |out, capacity| unsafe {
            sys::narwhal_geometry_core_compound_v1(packed.as_ptr(), packed.len(), out, capacity)
        },
        "the objects have no exact shape",
    )?;
    let frame = axes.concat();
    refusable_two_pass(
        |out, capacity| unsafe {
            sys::narwhal_geometry_core_view_lines_v1(
                compound.as_ptr(),
                compound.len(),
                frame.as_ptr(),
                out,
                capacity,
            )
        },
        "the objects have no lines from this view",
    )
}
#[cfg(not(has_geometry_core))]
pub fn view_lines(_: &[Arc<[u8]>], _: [[f64; 3]; 3]) -> Result<Vec<u8>> {
    Err(Error::new(NOT_BUILT))
}

/// Runs a two-pass geometry_core call; `refused` names its `-7` refusal.
#[cfg(has_geometry_core)]
fn refusable_two_pass(call: impl Fn(*mut u8, usize) -> i64, refused: &str) -> Result<Vec<u8>> {
    let n = call(std::ptr::null_mut(), 0);
    if n == -7 {
        return Err(Error::new(refused));
    }
    if n < 0 {
        return Err(core_error(n));
    }
    let mut out = vec![0u8; n as usize];
    let k = call(out.as_mut_ptr(), out.len());
    if k != n {
        return Err(core_error(if k < 0 { k } else { -6 }));
    }
    Ok(out)
}

/// SplitFace: face `face` of a master split in place by its isocurves through `point`
/// (geometry_core `face_split_v1`, see `Document::face_split_iso`). Counted as a measure.
#[cfg(has_geometry_core)]
pub fn face_split(
    bytes: &[u8],
    face: u32,
    point: [f64; 3],
    direction: u32,
    format: u32,
) -> Result<Vec<u8>> {
    count_measure();
    refusable_two_pass(
        |out, capacity| unsafe {
            sys::narwhal_geometry_core_face_split_v1(
                bytes.as_ptr(),
                bytes.len(),
                face,
                point.as_ptr(),
                direction,
                format,
                out,
                capacity,
            )
        },
        "the isocurve there does not divide that face (pick a point on the face; a ruling of a \
         closed side cannot split it)",
    )
}
#[cfg(not(has_geometry_core))]
pub fn face_split(_: &[u8], _: u32, _: [f64; 3], _: u32, _: u32) -> Result<Vec<u8>> {
    Err(Error::new(NOT_BUILT))
}

/// SplitFace: face `face` of a master split in place by the drawn polyline `points`
/// (geometry_core `face_split_polyline_v1`, see `Document::face_split_polyline`).
#[cfg(has_geometry_core)]
pub fn face_split_polyline(
    bytes: &[u8],
    face: u32,
    points: &[[f64; 3]],
    format: u32,
) -> Result<Vec<u8>> {
    count_measure();
    let flat: Vec<f64> = points.iter().flatten().copied().collect();
    refusable_two_pass(
        |out, capacity| unsafe {
            sys::narwhal_geometry_core_face_split_polyline_v1(
                bytes.as_ptr(),
                bytes.len(),
                face,
                flat.as_ptr(),
                points.len(),
                format,
                out,
                capacity,
            )
        },
        "the polyline does not divide that face (draw it across the face; it must lie on a \
         planar face -- splitting a curved face by a polyline is not implemented yet)",
    )
}
#[cfg(not(has_geometry_core))]
pub fn face_split_polyline(_: &[u8], _: u32, _: &[[f64; 3]], _: u32) -> Result<Vec<u8>> {
    Err(Error::new(NOT_BUILT))
}

/// CutVolume: the exact common part of two masters (geometry_core `shape_common_v1`).
/// Counted as a measure on this thread.
#[cfg(has_geometry_core)]
pub fn shape_common(a: &[u8], b: &[u8], format: u32) -> Result<Vec<u8>> {
    count_measure();
    refusable_two_pass(
        |out, capacity| unsafe {
            sys::narwhal_geometry_core_shape_common_v1(
                a.as_ptr(),
                a.len(),
                b.as_ptr(),
                b.len(),
                format,
                out,
                capacity,
            )
        },
        "they have no common volume",
    )
}
#[cfg(not(has_geometry_core))]
pub fn shape_common(_: &[u8], _: &[u8], _: u32) -> Result<Vec<u8>> {
    Err(Error::new(NOT_BUILT))
}

/// Why geometry_core refused a part transform, by its `REASON_*` code.
#[cfg_attr(not(has_geometry_core), allow(dead_code))]
fn part_refusal(reason: i32) -> String {
    format!(
        "refused: {}",
        match reason {
            1 => "the object is not exactly one solid",
            2 => "choose each part once, from this object",
            3 => "a curved edge joins a moved and a fixed corner",
            4 => "an adjacent flat face would no longer be flat",
            5 => "an adjacent curved face would not stay an exact cylinder or cone",
            6 => "the result would not be one valid closed solid",
            7 => "not implemented yet: an adjacent flat face with holes",
            _ => "the part transform cannot stay exact",
        }
    )
}

/// The one solid in `bytes` with `parts` (0-based OCCT order) of `kind` (1 face, 2 edge,
/// 3 vertex) moved by the row-major similarity `m`, adjacent faces re-solved exactly,
/// BinTools at `format`. Refusals come back by name.
#[cfg(has_geometry_core)]
pub fn part_transform(
    bytes: &[u8],
    kind: u32,
    parts: &[u32],
    m: &[f64; 16],
    format: u32,
) -> Result<Vec<u8>> {
    let mut reason = 0i32;
    let mut call = |out: *mut u8, capacity: usize| unsafe {
        sys::narwhal_geometry_core_part_transform_v1(
            bytes.as_ptr(),
            bytes.len(),
            kind,
            parts.as_ptr(),
            parts.len(),
            m.as_ptr(),
            format,
            out,
            capacity,
            &mut reason,
        )
    };
    let n = call(std::ptr::null_mut(), 0);
    if n == -7 {
        return Err(Error::new(part_refusal(reason)));
    }
    if n == -1 {
        return Err(Error::new(
            "refused: choose at least one face, edge or vertex, and a rotation or uniform scale",
        ));
    }
    if n < 0 {
        return Err(core_error(n));
    }
    let mut out = vec![0u8; n as usize];
    let k = call(out.as_mut_ptr(), out.len());
    if k != n {
        return Err(core_error(if k < 0 { k } else { -6 }));
    }
    Ok(out)
}
#[cfg(not(has_geometry_core))]
pub fn part_transform(_: &[u8], _: u32, _: &[u32], _: &[f64; 16], _: u32) -> Result<Vec<u8>> {
    Err(Error::new(NOT_BUILT))
}

/// The one trimmed face in `bytes` with control points moved (`[i, j, dx, dy, dz]`, 0-based),
/// trims kept as their exact 2D curves, BinTools at `format`. Refusals come back by name.
#[cfg(has_geometry_core)]
pub fn face_points(bytes: &[u8], moves: &[[f64; 5]], format: u32) -> Result<Vec<u8>> {
    let mut reason = 0i32;
    let mut call = |out: *mut u8, capacity: usize| unsafe {
        sys::narwhal_geometry_core_face_points_v1(
            bytes.as_ptr(),
            bytes.len(),
            moves.as_ptr().cast(),
            moves.len(),
            format,
            out,
            capacity,
            &mut reason,
        )
    };
    let n = call(std::ptr::null_mut(), 0);
    if n == -7 {
        return Err(Error::new(format!(
            "refused: {}",
            match reason {
                1 => "control points can be edited on a single surface, not a polysurface",
                2 => "not implemented yet: control points of this kind of surface (only NURBS and planes)",
                3 => "no such control point on this surface",
                4 => "the surface's NURBS form would not keep its trims in place",
                5 => "a trim of this surface cannot be kept exact",
                6 => "the edited surface would not be valid with its trims",
                _ => "the control-point edit cannot stay exact",
            }
        )));
    }
    if n == -1 {
        return Err(Error::new(
            "refused: choose at least one control point to move",
        ));
    }
    if n < 0 {
        return Err(core_error(n));
    }
    let mut out = vec![0u8; n as usize];
    let k = call(out.as_mut_ptr(), out.len());
    if k != n {
        return Err(core_error(if k < 0 { k } else { -6 }));
    }
    Ok(out)
}
#[cfg(not(has_geometry_core))]
pub fn face_points(_: &[u8], _: &[[f64; 5]], _: u32) -> Result<Vec<u8>> {
    Err(Error::new(NOT_BUILT))
}

/// Signed volume of openNURBS faces ("NHF1" from the host's openNURBS glue) imported
/// exactly into OCCT: BRepGProp over every face with its orientation (OnlyClosed = false),
/// adaptive to 1e-12. Positive = outward faces.
#[cfg(has_geometry_core)]
pub fn faces_signed_volume(nhf: &[u8]) -> Result<f64> {
    let n = unsafe {
        sys::narwhal_geometry_core_faces_from_nurbs_v1(
            nhf.as_ptr(),
            nhf.len(),
            DEFAULT_BINTOOLS_FORMAT,
            std::ptr::null_mut(),
            0,
        )
    };
    if n < 0 {
        return Err(core_error(n));
    }
    let mut shape = vec![0u8; n as usize];
    let k = unsafe {
        sys::narwhal_geometry_core_faces_from_nurbs_v1(
            nhf.as_ptr(),
            nhf.len(),
            DEFAULT_BINTOOLS_FORMAT,
            shape.as_mut_ptr(),
            shape.len(),
        )
    };
    if k != n {
        return Err(core_error(if k < 0 { k } else { -6 }));
    }
    let mut out = [0.0f64; 5];
    let status = unsafe {
        sys::narwhal_geometry_core_volume_properties_v1(
            shape.as_ptr(),
            shape.len(),
            1e-12,
            0,
            out.as_mut_ptr(),
        )
    };
    if status != 0 {
        return Err(core_error(status as i64));
    }
    if !out[0].is_finite() {
        return Err(Error::new("OCCT measured no finite volume for the faces"));
    }
    Ok(out[0])
}
#[cfg(not(has_geometry_core))]
pub fn faces_signed_volume(_: &[u8]) -> Result<f64> {
    Err(Error::new(NOT_BUILT))
}

/// The app's display proxy mesh of a master by schema-1 document proxy `codec` (1..=4):
/// flat vertices and triangles, reversed faces' winding flipped. `Ok(None)` when OCCT
/// produced no triangles (the app then retries the coarser codec).
#[cfg(has_geometry_core)]
pub fn document_proxy_mesh(bytes: &[u8], codec: u32) -> Result<Option<(Vec<f64>, Vec<u32>)>> {
    let n = unsafe {
        sys::narwhal_geometry_core_document_proxy_mesh_v1(
            bytes.as_ptr(),
            bytes.len(),
            codec,
            std::ptr::null_mut(),
            0,
        )
    };
    if n == -4 {
        return Ok(None);
    }
    if n < 8 {
        return Err(core_error(n.min(-6)));
    }
    let mut out = vec![0u8; n as usize];
    let k = unsafe {
        sys::narwhal_geometry_core_document_proxy_mesh_v1(
            bytes.as_ptr(),
            bytes.len(),
            codec,
            out.as_mut_ptr(),
            out.len(),
        )
    };
    if k != n {
        return Err(core_error(if k < 0 { k } else { -6 }));
    }
    let word = |at: usize| u32::from_le_bytes(out[at..at + 4].try_into().unwrap()) as usize;
    let (nv, nt) = (word(0), word(4));
    if out.len() != 8 + nv * 24 + nt * 12 {
        return Err(Error::new(
            "geometry-core returned a malformed display mesh",
        ));
    }
    let verts = (0..nv * 3)
        .map(|i| f64::from_le_bytes(out[8 + i * 8..16 + i * 8].try_into().unwrap()))
        .collect();
    let base = 8 + nv * 24;
    let tris = (0..nt * 3).map(|i| word(base + i * 4) as u32).collect();
    Ok(Some((verts, tris)))
}
#[cfg(not(has_geometry_core))]
pub fn document_proxy_mesh(_: &[u8], _: u32) -> Result<Option<(Vec<f64>, Vec<u32>)>> {
    Err(Error::new(NOT_BUILT))
}

/// The app's EXPORT mesh of a master (`occt_backend.tessellate(shape, tolerance, angle)`):
/// OCCT's mesher at `deflection` (model units) and `angle` (radians), unwelded, as flat
/// vertices and triangles. Mesh export only -- never the geometry.
#[cfg(has_geometry_core)]
pub fn export_mesh(bytes: &[u8], deflection: f64, angle: f64) -> Result<(Vec<f64>, Vec<u32>)> {
    let mut detail = [0u8; 512];
    let call = |out: *mut f64, cap: usize, detail: &mut [u8; 512]| unsafe {
        sys::narwhal_geometry_core_display_mesh_v1(
            bytes.as_ptr(),
            bytes.len(),
            deflection,
            angle,
            0,
            0,
            out,
            cap,
            detail.as_mut_ptr(),
            detail.len(),
        )
    };
    let refused = |n: i64, detail: &[u8; 512]| {
        let end = detail.iter().position(|&b| b == 0).unwrap_or(detail.len());
        let text = String::from_utf8_lossy(&detail[..end]).into_owned();
        if text.is_empty() {
            core_error(n.min(-6))
        } else {
            Error::new(text)
        }
    };
    let n = call(std::ptr::null_mut(), 0, &mut detail);
    if n < 3 {
        return Err(refused(n, &detail));
    }
    let mut out = vec![0.0f64; n as usize];
    let k = call(out.as_mut_ptr(), out.len(), &mut detail);
    if k != n {
        return Err(refused(if k < 0 { k } else { -6 }, &detail));
    }
    let (nv, nt) = (out[0] as usize, out[1] as usize);
    if out.len() < 3 + 3 * nv + 3 * nt {
        return Err(Error::new("geometry-core returned a malformed export mesh"));
    }
    let verts = out[3..3 + 3 * nv].to_vec();
    let tris = out[3 + 3 * nv..3 + 3 * nv + 3 * nt]
        .iter()
        .map(|&i| i as u32)
        .collect();
    Ok((verts, tris))
}
#[cfg(not(has_geometry_core))]
pub fn export_mesh(_: &[u8], _: f64, _: f64) -> Result<(Vec<f64>, Vec<u32>)> {
    Err(Error::new(NOT_BUILT))
}

/// The master as brep_writer's "ONBREP 1" text (occt_backend.brep_description).
#[cfg(has_geometry_core)]
pub fn brep_description(bytes: &[u8]) -> Result<String> {
    let n = unsafe {
        sys::narwhal_geometry_core_brep_description_v1(
            bytes.as_ptr(),
            bytes.len(),
            std::ptr::null_mut(),
            0,
        )
    };
    if n <= 0 {
        return Err(core_error(n.min(-6)));
    }
    let mut out = vec![0u8; n as usize];
    let k = unsafe {
        sys::narwhal_geometry_core_brep_description_v1(
            bytes.as_ptr(),
            bytes.len(),
            out.as_mut_ptr(),
            out.len(),
        )
    };
    if k != n {
        return Err(core_error(if k < 0 { k } else { -6 }));
    }
    String::from_utf8(out).map_err(|_| Error::new("the brep description is not text"))
}
#[cfg(not(has_geometry_core))]
pub fn brep_description(_: &[u8]) -> Result<String> {
    Err(Error::new(NOT_BUILT))
}

/// GeomAbs_SurfaceType value -> the name occt_backend.face_types reports.
const FACE_NAMES: [&str; 9] = [
    "PLANE",
    "CYLINDER",
    "CONE",
    "SPHERE",
    "TORUS",
    "BEZIER",
    "BSPLINE",
    "REVOLUTION",
    "EXTRUSION",
];

/// The schema-1 summary the app records for a master (narwhal_document._shape_record),
/// without object_id/member/sha256. `wrapper_type` is what a BinTools read yields
/// ("TopoDS_Shape"), as the app's own moved masters record.
pub fn summary(bytes: &[u8]) -> Result<Map<String, Value>> {
    let s = raw_summary(bytes)?;
    if s[1] == 0.0 {
        return Err(Error::new("the master is an invalid exact OCCT shape"));
    }
    let mut faces = Map::new();
    for (i, count) in s[3..15].iter().enumerate() {
        if *count == 0.0 {
            continue;
        }
        let name = FACE_NAMES.get(i).ok_or_else(|| {
            Error::new("not implemented yet: a master with offset or other surface faces cannot be summarized")
        })?;
        faces.insert((*name).into(), Value::from(*count as u64));
    }
    let bounds: Vec<Value> = s[15..21].iter().map(|v| Value::from(*v)).collect();
    if s[15..21].iter().any(|v| !v.is_finite()) {
        return Err(Error::new("the master has non-finite exact bounds"));
    }
    let airtight = s[2] != 0.0;
    let volume = if airtight {
        Value::from(s[21])
    } else {
        Value::Null
    };
    if airtight && !s[21].is_finite() {
        return Err(Error::new("the master has a non-finite exact volume"));
    }
    let mut m = Map::new();
    m.insert("wrapper_type".into(), Value::from("TopoDS_Shape"));
    m.insert("shape_enum".into(), Value::from(s[0] as u64));
    m.insert("airtight".into(), Value::from(airtight));
    m.insert("face_types".into(), Value::Object(faces));
    m.insert("bounds".into(), Value::Array(bounds));
    m.insert("volume".into(), volume);
    Ok(m)
}

/// Two-pass call of a geometry_core function writing caller-owned bytes.
#[cfg(has_geometry_core)]
fn two_pass(what: &str, call: impl Fn(*mut u8, usize) -> i64) -> Result<Vec<u8>> {
    let n = call(std::ptr::null_mut(), 0);
    if n <= 0 {
        return Err(Error::new(format!("{what}: geometry-core failure {n}")));
    }
    // Some producers (STEP export) run again on each call and may report a slightly
    // different length the second time (MEASURED: +1 byte under parallel tests): give the
    // second pass headroom and accept any result that fit; retry once if not.
    let mut need = n;
    for _ in 0..2 {
        let mut out = vec![0u8; (need + need / 16 + 4096) as usize];
        let k = call(out.as_mut_ptr(), out.len());
        if k <= 0 {
            return Err(Error::new(format!("{what}: geometry-core failure {k}")));
        }
        if k as usize <= out.len() {
            out.truncate(k as usize);
            return Ok(out);
        }
        need = k;
    }
    Err(Error::new(format!("{what}: the result size kept changing")))
}

/// Exact masters as one STEP file (STEPControl_AsIs: analytic faces stay analytic), in
/// `unit` (an OCCT STEP unit name). Several masters go out as one compound.
#[cfg(has_geometry_core)]
pub fn step_export(masters: &[&[u8]], unit: &str) -> Result<Vec<u8>> {
    let unit_c = std::ffi::CString::new(unit).map_err(|_| Error::new("bad unit"))?;
    if let [one] = masters {
        return two_pass("STEP export", |o, c| unsafe {
            sys::narwhal_geometry_core_step_export_v1(
                one.as_ptr(),
                one.len(),
                unit_c.as_ptr(),
                o,
                c,
            )
        });
    }
    let ptrs: Vec<*const u8> = masters.iter().map(|m| m.as_ptr()).collect();
    let lens: Vec<usize> = masters.iter().map(|m| m.len()).collect();
    two_pass("STEP export (compound)", |o, c| unsafe {
        sys::narwhal_geometry_core_step_compound_export_v1(
            ptrs.as_ptr(),
            lens.as_ptr(),
            ptrs.len(),
            unit_c.as_ptr(),
            o,
            c,
        )
    })
}
#[cfg(not(has_geometry_core))]
pub fn step_export(_: &[&[u8]], _: &str) -> Result<Vec<u8>> {
    Err(Error::new(NOT_BUILT))
}

/// Exact shapes as one IGES file (geometry_core's IGES options as JSON). The error is its
/// refusal: `{"object": index or null, "reason": text}`.
#[cfg(has_geometry_core)]
pub fn iges_export(shapes: &[&[u8]], options: &str) -> std::result::Result<Vec<u8>, String> {
    let ptrs: Vec<*const u8> = shapes.iter().map(|m| m.as_ptr()).collect();
    let lens: Vec<usize> = shapes.iter().map(|m| m.len()).collect();
    let mut detail = [0u8; 1024];
    let mut call = |out: *mut u8, capacity: usize| {
        let n = unsafe {
            sys::narwhal_geometry_core_iges_export_v1(
                ptrs.as_ptr(),
                lens.as_ptr(),
                ptrs.len(),
                options.as_ptr(),
                options.len(),
                out,
                capacity,
                detail.as_mut_ptr(),
                detail.len(),
            )
        };
        if n > 0 {
            return Ok(n as usize);
        }
        let end = detail.iter().position(|b| *b == 0).unwrap_or(0);
        Err(match std::str::from_utf8(&detail[..end]) {
            Ok(text) if !text.is_empty() => text.to_string(),
            _ => format!("IGES export: geometry-core failure {n}"),
        })
    };
    let mut out = vec![0u8; call(std::ptr::null_mut(), 0)?];
    if call(out.as_mut_ptr(), out.len())? != out.len() {
        return Err("IGES export: the result size changed".into());
    }
    Ok(out)
}
#[cfg(not(has_geometry_core))]
pub fn iges_export(_: &[&[u8]], _: &str) -> std::result::Result<Vec<u8>, String> {
    Err(NOT_BUILT.into())
}

/// A STEP file's top-level pieces (solids, shells, faces, edges) as exact BinTools shapes,
/// numbers in `unit`. geometry_core packs `[u32 LE header length][{"pieces": [[kind,
/// length], ...]}][bytes...]`; a truncated record is refused.
#[cfg(has_geometry_core)]
pub fn step_import(path: &std::path::Path, unit: &str) -> Result<Vec<Vec<u8>>> {
    // geometry_core takes the path as UTF-8 bytes; Unix may hold any bytes.
    #[cfg(unix)]
    let raw = std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str());
    #[cfg(not(unix))]
    let raw = path
        .to_str()
        .ok_or_else(|| Error::new("bad path"))?
        .as_bytes();
    let path_c = std::ffi::CString::new(raw).map_err(|_| Error::new("bad path"))?;
    let unit_c = std::ffi::CString::new(unit).map_err(|_| Error::new("bad unit"))?;
    let bytes = two_pass("STEP import", |o, c| unsafe {
        sys::narwhal_geometry_core_step_import_v1(path_c.as_ptr(), unit_c.as_ptr(), o, c)
    })?;
    unpack_import(&bytes).ok_or_else(|| Error::new("STEP import: malformed piece list"))
}

/// Split geometry_core's packed import into its pieces.
#[cfg(has_geometry_core)]
pub(crate) fn unpack_import(bytes: &[u8]) -> Option<Vec<Vec<u8>>> {
    let h = u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?) as usize;
    let header: serde_json::Value =
        serde_json::from_slice(bytes.get(4..4usize.checked_add(h)?)?).ok()?;
    let mut at = 4 + h;
    let mut out = Vec::new();
    for piece in header.get("pieces")?.as_array()? {
        let n = usize::try_from(piece.get(1)?.as_u64()?).ok()?;
        out.push(bytes.get(at..at.checked_add(n)?)?.to_vec());
        at += n;
    }
    (at == bytes.len()).then_some(out)
}
#[cfg(not(has_geometry_core))]
pub fn step_import(_: &std::path::Path, _: &str) -> Result<Vec<Vec<u8>>> {
    Err(Error::new(NOT_BUILT))
}

/// An openNURBS brep with its topology ("NHF2") as one exact OCCT shape for export
/// (geometry_core brep_from_nhf2_v1): the faces' own surfaces and the brep's own 3-D edge
/// curves, shared between faces; OURS: only pcurves may be refitted (same-parameter within `tolerance`); closed -> solid.
#[cfg(has_geometry_core)]
pub fn exact_shape_from_nhf2(nhf2: &[u8], tolerance: f64) -> Result<Vec<u8>> {
    two_pass("exact brep", |o, c| unsafe {
        sys::narwhal_geometry_core_brep_from_nhf2_v1(
            nhf2.as_ptr(),
            nhf2.len(),
            tolerance,
            DEFAULT_BINTOOLS_FORMAT,
            o,
            c,
        )
    })
}
#[cfg(not(has_geometry_core))]
pub fn exact_shape_from_nhf2(_: &[u8], _: f64) -> Result<Vec<u8>> {
    Err(Error::new(NOT_BUILT))
}

/// `occt_backend.shape_from_brep_data` (geometry_core shape_from_brep_data_v1): a foreign
/// brep's own faces and edges (`bridge.brep_data` JSON) as one OCCT shape, each face's
/// NURBS recognised as the analytic surface it is within `analytic_tolerance`. Returns the
/// BinTools bytes and whether the result is a solid checked airtight.
#[cfg(has_geometry_core)]
pub fn shape_from_brep_data(
    json: &[u8],
    tolerance: f64,
    analytic_tolerance: f64,
) -> Result<(Vec<u8>, bool)> {
    let mut report = [0f64; 2];
    let mut detail = vec![0u8; 1024];
    let call = |o: *mut u8, c: usize, r: &mut [f64; 2], d: &mut [u8]| unsafe {
        sys::narwhal_geometry_core_shape_from_brep_data_v1(
            json.as_ptr(),
            json.len(),
            tolerance,
            analytic_tolerance,
            o,
            c,
            r.as_mut_ptr(),
            d.as_mut_ptr(),
            d.len(),
        )
    };
    let refused = |k: i64, d: &[u8]| {
        let end = d.iter().position(|&b| b == 0).unwrap_or(d.len());
        let msg = String::from_utf8_lossy(&d[..end]).into_owned();
        Error::new(if msg.is_empty() {
            format!("brep conversion: geometry-core failure {k}")
        } else {
            msg
        })
    };
    let n = call(std::ptr::null_mut(), 0, &mut report, &mut detail);
    if n <= 0 {
        return Err(refused(n, &detail));
    }
    let mut out = vec![0u8; n as usize];
    let k = call(out.as_mut_ptr(), out.len(), &mut report, &mut detail);
    if k <= 0 || k as usize > out.len() {
        return Err(refused(k, &detail));
    }
    out.truncate(k as usize);
    Ok((out, report[0] == 1.0))
}
#[cfg(not(has_geometry_core))]
pub fn shape_from_brep_data(_: &[u8], _: f64, _: f64) -> Result<(Vec<u8>, bool)> {
    Err(Error::new(NOT_BUILT))
}

/// How many distinct faces use each unique edge of an exact shape (geometry_core
/// `edge_face_counts_v1`, measured by OCCT on the exact topology, never a mesh).
#[cfg(has_geometry_core)]
pub fn edge_face_counts(bintools: &[u8]) -> Result<Vec<u32>> {
    let n = unsafe {
        sys::narwhal_geometry_core_edge_face_counts_v1(
            bintools.as_ptr(),
            bintools.len(),
            std::ptr::null_mut(),
            0,
        )
    };
    if n < 0 {
        return Err(Error::new(format!("edge faces: geometry-core failure {n}")));
    }
    let mut out = vec![0u32; n as usize];
    if out.is_empty() {
        return Ok(out);
    }
    let k = unsafe {
        sys::narwhal_geometry_core_edge_face_counts_v1(
            bintools.as_ptr(),
            bintools.len(),
            out.as_mut_ptr(),
            out.len(),
        )
    };
    if k != n {
        return Err(Error::new(format!("edge faces: geometry-core failure {k}")));
    }
    Ok(out)
}
#[cfg(not(has_geometry_core))]
pub fn edge_face_counts(_: &[u8]) -> Result<Vec<u32>> {
    Err(Error::new(NOT_BUILT))
}

/// geometry_core `sub_objects_v1`: up to `count` faces (`kind` 1), edges (2) or vertices (3)
/// from 0-based `first`, as `{"total": n, "rows": [...]}`.
#[cfg(has_geometry_core)]
pub fn sub_objects(shape: &[u8], kind: u32, first: usize, count: usize) -> Result<Value> {
    let json = two_pass("sub-objects", |o, c| unsafe {
        sys::narwhal_geometry_core_sub_objects_v1(
            shape.as_ptr(),
            shape.len(),
            kind,
            first,
            count,
            o,
            c,
        )
    })?;
    serde_json::from_slice(&json).map_err(|_| Error::new("sub-objects: malformed reply"))
}
#[cfg(not(has_geometry_core))]
pub fn sub_objects(_: &[u8], _: u32, _: usize, _: usize) -> Result<Value> {
    Err(Error::new(NOT_BUILT))
}

/// geometry_core `shape_identity_v1`: equal bytes for two encodings of one shape.
#[cfg(has_geometry_core)]
pub fn shape_identity(shape: &[u8]) -> Result<Vec<u8>> {
    two_pass("shape identity", |o, c| unsafe {
        sys::narwhal_geometry_core_shape_identity_v1(shape.as_ptr(), shape.len(), o, c)
    })
}
#[cfg(not(has_geometry_core))]
pub fn shape_identity(_: &[u8]) -> Result<Vec<u8>> {
    Err(Error::new(NOT_BUILT))
}

/// geometry_core `bevel_affected_edges_v1`: the sorted edge ids a fillet or chamfer of
/// `chosen` reaches (a tangent chain grows the set).
#[cfg(has_geometry_core)]
pub fn bevel_affected_edges(
    shape: &[u8],
    chamfer: bool,
    size: f64,
    chosen: &[u64],
) -> Result<Vec<u64>> {
    let call = |out: *mut u64, capacity: usize| unsafe {
        sys::narwhal_geometry_core_bevel_affected_edges_v1(
            shape.as_ptr(),
            shape.len(),
            u32::from(chamfer),
            size,
            chosen.as_ptr(),
            chosen.len(),
            out,
            capacity,
        )
    };
    let n = call(std::ptr::null_mut(), 0);
    if n < 0 {
        return Err(Error::new(format!(
            "bevel edges: geometry-core failure {n}"
        )));
    }
    let mut out = vec![0u64; n as usize];
    if n > 0 && call(out.as_mut_ptr(), out.len()) != n {
        return Err(Error::new("bevel edges: the result size changed"));
    }
    Ok(out)
}
#[cfg(not(has_geometry_core))]
pub fn bevel_affected_edges(_: &[u8], _: bool, _: f64, _: &[u64]) -> Result<Vec<u64>> {
    Err(Error::new(NOT_BUILT))
}

/// A curve or points ("NHC1") as exact OCCT topology (geometry_core wire_from_nhc_v1): a
/// wire of one edge on the curve's exact NURBS form, or vertices.
#[cfg(has_geometry_core)]
pub fn exact_shape_from_nhc(nhc: &[u8]) -> Result<Vec<u8>> {
    two_pass("exact wire", |o, c| unsafe {
        sys::narwhal_geometry_core_wire_from_nhc_v1(
            nhc.as_ptr(),
            nhc.len(),
            DEFAULT_BINTOOLS_FORMAT,
            o,
            c,
        )
    })
}
#[cfg(not(has_geometry_core))]
pub fn exact_shape_from_nhc(_: &[u8]) -> Result<Vec<u8>> {
    Err(Error::new(NOT_BUILT))
}
