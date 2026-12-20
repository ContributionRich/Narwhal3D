//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Deterministic non-manifold edge detection for openNURBS B-rep trims and
//! polygon meshes (triangles and quads).
//!
//! A B-rep edge is non-manifold when referenced by `>= 3` distinct faces
//! (same-face seam trims are deduplicated per `(edge_idx, face_idx)` pair;
//! negative singular trim edge indices are ignored).
//!
//! A mesh edge is non-manifold when bordered by `>= 3` distinct faces after
//! welding vertices within `tol` (default [`DEFAULT_MESH_WELD_TOL`] = `1e-9`)
//! via an invariant 27-neighbor spatial cell grid.

use crate::{checked_slice, raw_span_is_valid};
use std::collections::btree_map::Entry;
use std::collections::BTreeMap;
use std::mem::size_of;
use std::ptr;

/// Default vertex-welding tolerance (in model units) for mesh non-manifold
/// edge detection (`1e-9`).
///
/// Chosen three orders of magnitude above IEEE-754 `f64` rounding jitter and
/// `1e-11`-scale duplicate-vertex offsets while staying orders of magnitude
/// finer than standard CAD modeling tolerances (`>= 1e-6`), so unwelded
/// coincident corners along a shared edge weld without collapsing valid
/// small mesh features.
pub const DEFAULT_MESH_WELD_TOL: f64 = 1e-9;

/// Maximum input records admitted in a single non-manifold query.
pub const MAX_NON_MANIFOLD_RECORDS: usize = 4_194_304;

/// C ABI status: success (`*out_has_non_manifold` set to `0` or `1`).
pub const STATUS_OK: i32 = 0;
/// C ABI status: null, misaligned, address-wrapping, or overlapping pointer.
pub const STATUS_POINTER_ERROR: i32 = -1;
/// C ABI status: invalid counts, indices, tolerance, or non-finite values.
pub const STATUS_INVALID_INPUT: i32 = -2;

const MAX_GRID_COORD: f64 = 4_500_000_000_000_000.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NonManifoldError {
    InvalidInput,
    LimitExceeded,
}

/// Return `true` when any B-rep edge (`edge_idx >= 0`) is referenced by
/// 3 or more distinct B-rep faces.
///
/// Multiple trims of the same edge on the same face (such as a closed-surface
/// seam) are deduplicated per `(edge_idx, face_idx)` pair so they count as 1
/// face. Negative edge indices (singular trims) are ignored.
pub fn brep_has_non_manifold_edge(
    trim_face_indices: &[u32],
    trim_edge_indices: &[i32],
) -> Result<bool, NonManifoldError> {
    if trim_face_indices.len() != trim_edge_indices.len() {
        return Err(NonManifoldError::InvalidInput);
    }
    if trim_face_indices.len() > MAX_NON_MANIFOLD_RECORDS {
        return Err(NonManifoldError::LimitExceeded);
    }

    let mut pairs: Vec<(i32, u32)> = trim_edge_indices
        .iter()
        .zip(trim_face_indices.iter())
        .filter_map(|(&edge_idx, &face_idx)| (edge_idx >= 0).then_some((edge_idx, face_idx)))
        .collect();
    if pairs.len() < 3 {
        return Ok(false);
    }

    pairs.sort_unstable();
    pairs.dedup();

    let mut current_edge: Option<i32> = None;
    let mut face_count: usize = 0;
    for (edge_idx, _) in pairs {
        if current_edge == Some(edge_idx) {
            face_count += 1;
        } else {
            current_edge = Some(edge_idx);
            face_count = 1;
        }
        if face_count >= 3 {
            return Ok(true);
        }
    }
    Ok(false)
}

#[inline]
fn cell_coord(value: f64, inv_tol: f64) -> Result<i64, NonManifoldError> {
    if !value.is_finite() {
        return Err(NonManifoldError::InvalidInput);
    }
    let scaled = (value * inv_tol).floor();
    if !scaled.is_finite() || scaled.abs() > MAX_GRID_COORD {
        return Err(NonManifoldError::InvalidInput);
    }
    Ok(scaled as i64)
}

#[inline]
fn within_tol(a: [f64; 3], b: [f64; 3], tol: f64) -> bool {
    let dx = (a[0] - b[0]).abs();
    let dy = (a[1] - b[1]).abs();
    let dz = (a[2] - b[2]).abs();
    if dx > tol || dy > tol || dz > tol {
        return false;
    }
    let nx = dx / tol;
    let ny = dy / tol;
    let nz = dz / tol;
    nx * nx + ny * ny + nz * nz <= 1.0
}

fn weld_mesh_vertices(verts: &[f64], tol: f64) -> Result<Vec<u32>, NonManifoldError> {
    if !verts.len().is_multiple_of(3) {
        return Err(NonManifoldError::InvalidInput);
    }
    if !tol.is_finite() || tol <= 0.0 {
        return Err(NonManifoldError::InvalidInput);
    }
    let inv_tol = 1.0_f64 / tol;
    if !inv_tol.is_finite() {
        return Err(NonManifoldError::InvalidInput);
    }
    let n_verts = verts.len() / 3;
    if n_verts > MAX_NON_MANIFOLD_RECORDS {
        return Err(NonManifoldError::LimitExceeded);
    }
    if n_verts > u32::MAX as usize {
        return Err(NonManifoldError::InvalidInput);
    }

    let mut grid: BTreeMap<[i64; 3], Vec<u32>> = BTreeMap::new();
    let mut canonical: Vec<[f64; 3]> = Vec::with_capacity(n_verts);
    let mut vid_map: Vec<u32> = Vec::with_capacity(n_verts);

    for v in verts.chunks_exact(3) {
        let Some(&[x, y, z]) = v.first_chunk::<3>() else {
            return Err(NonManifoldError::InvalidInput);
        };
        let p = [x, y, z];
        let cx = cell_coord(x, inv_tol)?;
        let cy = cell_coord(y, inv_tol)?;
        let cz = cell_coord(z, inv_tol)?;

        let mut matched: Option<u32> = None;
        'search: for dx in -1_i64..=1 {
            for dy in -1_i64..=1 {
                for dz in -1_i64..=1 {
                    if let Some(bucket) = grid.get(&[cx + dx, cy + dy, cz + dz]) {
                        for &cand_id in bucket {
                            if let Some(&q) = canonical.get(cand_id as usize) {
                                if within_tol(p, q, tol) {
                                    matched = Some(cand_id);
                                    break 'search;
                                }
                            }
                        }
                    }
                }
            }
        }

        let id = match matched {
            Some(existing) => existing,
            None => {
                let next = canonical.len() as u32;
                canonical.push(p);
                grid.entry([cx, cy, cz]).or_default().push(next);
                next
            }
        };
        vid_map.push(id);
    }

    Ok(vid_map)
}

/// Return `true` when any mesh edge is bordered by 3 or more distinct faces
/// after welding vertices within Euclidean distance `tol`.
///
/// `verts` contains flat `[x, y, z]` coordinates (`3 * n_verts`).
/// `faces` contains flat `[a, b, c, d]` vertex indices (`4 * n_faces`), where
/// `c == d` encodes a triangle `(a, b, c)` and `c != d` encodes a quad `(a, b, c, d)`.
pub fn mesh_has_non_manifold_edge(
    verts: &[f64],
    faces: &[u32],
    tol: f64,
) -> Result<bool, NonManifoldError> {
    if !faces.len().is_multiple_of(4) {
        return Err(NonManifoldError::InvalidInput);
    }
    let n_faces = faces.len() / 4;
    if n_faces > MAX_NON_MANIFOLD_RECORDS {
        return Err(NonManifoldError::LimitExceeded);
    }

    let vid_map = weld_mesh_vertices(verts, tol)?;

    for &idx in faces {
        if vid_map.get(idx as usize).is_none() {
            return Err(NonManifoldError::InvalidInput);
        }
    }

    let mut edge_counts: BTreeMap<(u32, u32), u32> = BTreeMap::new();

    for face in faces.chunks_exact(4) {
        let Some(&[a, b, c, d]) = face.first_chunk::<4>() else {
            return Err(NonManifoldError::InvalidInput);
        };
        let ra = *vid_map
            .get(a as usize)
            .ok_or(NonManifoldError::InvalidInput)?;
        let rb = *vid_map
            .get(b as usize)
            .ok_or(NonManifoldError::InvalidInput)?;
        let rc = *vid_map
            .get(c as usize)
            .ok_or(NonManifoldError::InvalidInput)?;
        let rd = *vid_map
            .get(d as usize)
            .ok_or(NonManifoldError::InvalidInput)?;

        let (corners, n_corners): ([u32; 4], usize) = if c == d || rc == rd {
            ([ra, rb, rc, 0], 3)
        } else {
            ([ra, rb, rc, rd], 4)
        };

        let mut seen_in_face: [(u32, u32); 4] = [(0, 0); 4];
        let mut seen_len: usize = 0;

        for k in 0..n_corners {
            let Some(&u) = corners.get(k) else {
                continue;
            };
            let Some(&v) = corners.get((k + 1) % n_corners) else {
                continue;
            };
            if u == v {
                continue;
            }
            let edge = if u < v { (u, v) } else { (v, u) };
            let already_seen = seen_in_face
                .get(..seen_len)
                .is_some_and(|slice| slice.contains(&edge));
            if already_seen {
                continue;
            }
            if let Some(slot) = seen_in_face.get_mut(seen_len) {
                *slot = edge;
                seen_len += 1;
            }

            let count = match edge_counts.entry(edge) {
                Entry::Occupied(mut entry) => {
                    let next = entry.get().saturating_add(1);
                    entry.insert(next);
                    next
                }
                Entry::Vacant(entry) => {
                    entry.insert(1);
                    1
                }
            };
            if count >= 3 {
                return Ok(true);
            }
        }
    }

    Ok(false)
}

#[inline]
fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if !raw_span_is_valid(ptr, len) {
        return None;
    }
    let bytes = len.checked_mul(size_of::<T>())?;
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

#[inline]
fn spans_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 != a.1 && b.0 != b.1 && a.0 < b.1 && b.0 < a.1
}

/// Check whether an openNURBS B-rep has any non-manifold edge (`>= 3` distinct faces).
///
/// Returns `0` on success (`*out_has_non_manifold` written as `0` or `1`),
/// `-1` on null/misaligned/wrapping/overlapping pointers, and `-2` on invalid input.
///
/// # Safety
/// - `out_has_non_manifold` must point to a live, writable `u8` (may be uninitialized)
///   disjoint from all input buffers.
/// - When `n_trims > 0`, `trim_face_indices` and `trim_edge_indices` must each
///   reference `n_trims` initialized values.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_brep_has_non_manifold_edge_v1(
    trim_face_indices: *const u32,
    trim_edge_indices: *const i32,
    n_trims: usize,
    out_has_non_manifold: *mut u8,
) -> i32 {
    if out_has_non_manifold.is_null() {
        return STATUS_POINTER_ERROR;
    }
    let Some(out_span) = byte_range(out_has_non_manifold.cast_const(), 1) else {
        return STATUS_POINTER_ERROR;
    };
    if n_trims > MAX_NON_MANIFOLD_RECORDS {
        return STATUS_INVALID_INPUT;
    }
    let Some(faces_span) = byte_range(trim_face_indices, n_trims) else {
        return STATUS_POINTER_ERROR;
    };
    let Some(edges_span) = byte_range(trim_edge_indices, n_trims) else {
        return STATUS_POINTER_ERROR;
    };
    if spans_overlap(faces_span, out_span) || spans_overlap(edges_span, out_span) {
        return STATUS_POINTER_ERROR;
    }

    let (Some(face_indices), Some(edge_indices)) = (
        unsafe { checked_slice(trim_face_indices, n_trims) },
        unsafe { checked_slice(trim_edge_indices, n_trims) },
    ) else {
        return STATUS_POINTER_ERROR;
    };

    match brep_has_non_manifold_edge(face_indices, edge_indices) {
        Ok(found) => {
            unsafe {
                ptr::write(out_has_non_manifold, u8::from(found));
            }
            STATUS_OK
        }
        Err(_) => STATUS_INVALID_INPUT,
    }
}

/// Check whether a polygon mesh has any non-manifold edge (`>= 3` faces) after
/// welding coincident vertices within `tol`.
///
/// `verts` has length `3 * n_verts`; `faces` has length `4 * n_faces` (`[a, b, c, d]`,
/// with `c == d` for triangles).
/// Returns `0` on success (`*out_has_non_manifold` written as `0` or `1`),
/// `-1` on null/misaligned/wrapping/overlapping pointers, and `-2` on invalid input.
///
/// # Safety
/// - `out_has_non_manifold` must point to a live, writable `u8` (may be uninitialized)
///   disjoint from all input buffers.
/// - When `n_verts > 0`, `verts` must reference `3 * n_verts` initialized `f64` values.
/// - When `n_faces > 0`, `faces` must reference `4 * n_faces` initialized `u32` values.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_mesh_has_non_manifold_edge_v1(
    verts: *const f64,
    n_verts: usize,
    faces: *const u32,
    n_faces: usize,
    tol: f64,
    out_has_non_manifold: *mut u8,
) -> i32 {
    if out_has_non_manifold.is_null() {
        return STATUS_POINTER_ERROR;
    }
    let Some(out_span) = byte_range(out_has_non_manifold.cast_const(), 1) else {
        return STATUS_POINTER_ERROR;
    };
    if n_verts > MAX_NON_MANIFOLD_RECORDS || n_faces > MAX_NON_MANIFOLD_RECORDS {
        return STATUS_INVALID_INPUT;
    }
    let Some(verts_len) = n_verts.checked_mul(3) else {
        return STATUS_INVALID_INPUT;
    };
    let Some(faces_len) = n_faces.checked_mul(4) else {
        return STATUS_INVALID_INPUT;
    };

    let Some(verts_span) = byte_range(verts, verts_len) else {
        return STATUS_POINTER_ERROR;
    };
    let Some(faces_span) = byte_range(faces, faces_len) else {
        return STATUS_POINTER_ERROR;
    };
    if spans_overlap(verts_span, out_span) || spans_overlap(faces_span, out_span) {
        return STATUS_POINTER_ERROR;
    }

    let (Some(verts_slice), Some(faces_slice)) =
        (unsafe { checked_slice(verts, verts_len) }, unsafe {
            checked_slice(faces, faces_len)
        })
    else {
        return STATUS_POINTER_ERROR;
    };

    match mesh_has_non_manifold_edge(verts_slice, faces_slice, tol) {
        Ok(found) => {
            unsafe {
                ptr::write(out_has_non_manifold, u8::from(found));
            }
            STATUS_OK
        }
        Err(_) => STATUS_INVALID_INPUT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    #[test]
    fn brep_detects_three_faces_and_ignores_seam_or_negative_trims() {
        assert_eq!(brep_has_non_manifold_edge(&[], &[]), Ok(false));

        // Manifold shared edge between face 0 and face 1.
        assert_eq!(brep_has_non_manifold_edge(&[0, 1], &[5, 5]), Ok(false));

        // Closed-face seam: edge 5 appears twice on face 0 and once on face 1 (2 distinct faces).
        assert_eq!(
            brep_has_non_manifold_edge(&[0, 0, 1], &[5, 5, 5]),
            Ok(false)
        );

        // Singular trims (edge_idx < 0) are ignored even if repeated 4+ times.
        assert_eq!(
            brep_has_non_manifold_edge(&[0, 1, 2, 3], &[-1, -1, -1, -1]),
            Ok(false)
        );

        // Three distinct faces sharing edge 7 -> non-manifold.
        assert_eq!(
            brep_has_non_manifold_edge(&[0, 1, 2, 0], &[7, 7, 7, 3]),
            Ok(true)
        );
    }

    #[test]
    fn mesh_detects_three_triangles_and_quads_sharing_edge() {
        let verts = [
            0.0, 0.0, 0.0, // 0
            1.0, 0.0, 0.0, // 1
            0.0, 1.0, 0.0, // 2
            0.0, -1.0, 0.0, // 3
            0.0, 0.0, 1.0, // 4
        ];
        // Two triangles sharing edge (0, 1): manifold.
        let manifold_tris = [0, 1, 2, 2, 0, 1, 3, 3];
        assert_eq!(
            mesh_has_non_manifold_edge(&verts, &manifold_tris, DEFAULT_MESH_WELD_TOL),
            Ok(false)
        );

        // Three triangles sharing edge (0, 1): non-manifold.
        let nm_tris = [0, 1, 2, 2, 0, 1, 3, 3, 0, 1, 4, 4];
        assert_eq!(
            mesh_has_non_manifold_edge(&verts, &nm_tris, DEFAULT_MESH_WELD_TOL),
            Ok(true)
        );

        // Three quads sharing edge (0, 1): non-manifold.
        let quad_verts = [
            0.0, 0.0, 0.0, // 0
            1.0, 0.0, 0.0, // 1
            1.0, 1.0, 0.0, // 2
            0.0, 1.0, 0.0, // 3
            1.0, -1.0, 0.0, // 4
            0.0, -1.0, 0.0, // 5
            1.0, 0.0, 1.0, // 6
            0.0, 0.0, 1.0, // 7
        ];
        let manifold_quads = [0, 1, 2, 3, 1, 0, 5, 4];
        assert_eq!(
            mesh_has_non_manifold_edge(&quad_verts, &manifold_quads, DEFAULT_MESH_WELD_TOL),
            Ok(false)
        );
        let nm_quads = [0, 1, 2, 3, 1, 0, 5, 4, 0, 1, 6, 7];
        assert_eq!(
            mesh_has_non_manifold_edge(&quad_verts, &nm_quads, DEFAULT_MESH_WELD_TOL),
            Ok(true)
        );
    }

    #[test]
    fn mesh_welds_unwelded_duplicate_vertices_within_tolerance() {
        // Three triangles sharing an edge along (0.5e-9, 0, 0) -- (1, 0, 0),
        // where the third triangle uses duplicated unwelded vertices offset by 1e-11
        // (and straddling the 0.5e-9 cell boundary). Fails without tolerance welding.
        let verts = [
            0.5e-9,
            0.0,
            0.0, // 0
            1.0,
            0.0,
            0.0, // 1
            0.0,
            1.0,
            0.0, // 2
            0.0,
            -1.0,
            0.0, // 3
            0.5e-9 + 1e-11,
            -1e-11,
            1e-11, // 4 (duplicate of 0 within 1e-9)
            1.0 - 1e-11,
            1e-11,
            -1e-11, // 5 (duplicate of 1 within 1e-9)
            0.0,
            0.0,
            1.0, // 6
        ];
        let faces = [
            0, 1, 2, 2, // tri 1 on (0, 1)
            0, 1, 3, 3, // tri 2 on (0, 1)
            4, 5, 6, 6, // tri 3 on unwelded duplicate (4, 5)
        ];

        assert_eq!(
            mesh_has_non_manifold_edge(&verts, &faces, DEFAULT_MESH_WELD_TOL),
            Ok(true)
        );
        // Tighter tolerance (1e-12) than the 1e-11 offset does NOT weld -> returns false.
        assert_eq!(mesh_has_non_manifold_edge(&verts, &faces, 1e-12), Ok(false));
    }

    #[test]
    fn mesh_does_not_weld_distinct_vertices_outside_tolerance() {
        let verts = [
            0.0, 0.0, 0.0, // 0
            1.0, 0.0, 0.0, // 1
            0.0, 1.0, 0.0, // 2
            0.0, -1.0, 0.0, // 3
            1e-6, 0.0, 0.0, // 4 (outside DEFAULT_MESH_WELD_TOL = 1e-9)
            1.0, 1e-6, 0.0, // 5
            0.0, 0.0, 1.0, // 6
        ];
        let faces = [0, 1, 2, 2, 0, 1, 3, 3, 4, 5, 6, 6];
        assert_eq!(
            mesh_has_non_manifold_edge(&verts, &faces, DEFAULT_MESH_WELD_TOL),
            Ok(false)
        );
    }

    #[test]
    fn ffi_brep_and_mesh_handle_maybe_uninit_and_reject_bad_pointers_and_inputs() {
        let brep_faces = [0_u32, 1, 2];
        let brep_edges = [4_i32, 4, 4];
        let mut out = MaybeUninit::<u8>::uninit();
        let rc = unsafe {
            narwhal_pure_core_brep_has_non_manifold_edge_v1(
                brep_faces.as_ptr(),
                brep_edges.as_ptr(),
                brep_faces.len(),
                out.as_mut_ptr(),
            )
        };
        assert_eq!(rc, STATUS_OK);
        assert_eq!(unsafe { out.assume_init() }, 1);

        // Null output pointer -> POINTER_ERROR.
        let rc_null_out = unsafe {
            narwhal_pure_core_brep_has_non_manifold_edge_v1(
                brep_faces.as_ptr(),
                brep_edges.as_ptr(),
                brep_faces.len(),
                ptr::null_mut(),
            )
        };
        assert_eq!(rc_null_out, STATUS_POINTER_ERROR);

        // Overlapping input/output -> POINTER_ERROR without mutating buffer.
        let mut shared = [0xAA_u8; 16];
        let rc_overlap = unsafe {
            narwhal_pure_core_brep_has_non_manifold_edge_v1(
                shared.as_ptr().cast::<u32>(),
                brep_edges.as_ptr(),
                0,
                shared.as_mut_ptr(),
            )
        };
        assert_eq!(rc_overlap, STATUS_OK); // empty input span has 0 bytes, no overlap

        let mut overlap_edges = [0_i32; 2];
        let rc_overlap_real = unsafe {
            narwhal_pure_core_brep_has_non_manifold_edge_v1(
                brep_faces.as_ptr(),
                overlap_edges.as_ptr(),
                2,
                overlap_edges.as_mut_ptr().cast::<u8>(),
            )
        };
        assert_eq!(rc_overlap_real, STATUS_POINTER_ERROR);

        // Mesh C ABI MaybeUninit success + invalid tolerance / out-of-range index rejections.
        let verts = [
            0.0,
            0.0,
            0.0,
            1.0,
            0.0,
            0.0,
            0.0,
            1.0,
            0.0,
            0.0,
            -1.0,
            0.0,
            1e-11,
            0.0,
            0.0,
            1.0 + 1e-11,
            0.0,
            0.0,
            0.0,
            0.0,
            1.0,
        ];
        let faces = [0_u32, 1, 2, 2, 0, 1, 3, 3, 4, 5, 6, 6];
        let mut out_mesh = MaybeUninit::<u8>::uninit();
        let rc_mesh = unsafe {
            narwhal_pure_core_mesh_has_non_manifold_edge_v1(
                verts.as_ptr(),
                7,
                faces.as_ptr(),
                3,
                DEFAULT_MESH_WELD_TOL,
                out_mesh.as_mut_ptr(),
            )
        };
        assert_eq!(rc_mesh, STATUS_OK);
        assert_eq!(unsafe { out_mesh.assume_init() }, 1);

        let bad_faces = [0_u32, 1, 99, 99];
        let rc_bad_idx = unsafe {
            narwhal_pure_core_mesh_has_non_manifold_edge_v1(
                verts.as_ptr(),
                7,
                bad_faces.as_ptr(),
                1,
                DEFAULT_MESH_WELD_TOL,
                out_mesh.as_mut_ptr(),
            )
        };
        assert_eq!(rc_bad_idx, STATUS_INVALID_INPUT);

        let rc_bad_tol = unsafe {
            narwhal_pure_core_mesh_has_non_manifold_edge_v1(
                verts.as_ptr(),
                7,
                faces.as_ptr(),
                3,
                0.0,
                out_mesh.as_mut_ptr(),
            )
        };
        assert_eq!(rc_bad_tol, STATUS_INVALID_INPUT);

        // Out-of-range vertex index in a trailing face must still return InvalidInput
        // even when earlier faces already establish a non-manifold edge.
        let trailing_bad_faces = [0_u32, 1, 2, 2, 0, 1, 3, 3, 0, 1, 6, 6, 0, 1, 99, 99];
        assert_eq!(
            mesh_has_non_manifold_edge(&verts, &trailing_bad_faces, DEFAULT_MESH_WELD_TOL),
            Err(NonManifoldError::InvalidInput)
        );
    }
}
