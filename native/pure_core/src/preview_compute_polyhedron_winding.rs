//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Exact planar-polyhedron signed-volume and winding guard for subobject-move admission.
//!
//! Computes the signed volume of a closed planar polyhedron specified by 3-D vertex
//! coordinates and 1-based oriented face loops (outer loops wound outward, hole loops
//! wound opposite):
//!
//!   V = (1 / 6) * sum_{loop} dot(Newell(loop), p0)
//!
//! where `Newell(loop)` is the unnormalized Newell area vector (twice the signed area
//! vector of the loop) and `p0` is the first vertex of the loop.
//!
//! Authority: exact all-planar polyhedron numeric admission only; this never estimates a
//! curved solid from mesh triangles. Sibling planar-area utilities live in
//! `crate::planar_area`.

use crate::nearest::{region, separate};

/// Null, misaligned, overflowing, or overlapping pointer.
pub const ERR_NULL: i32 = -1;
/// Non-finite coordinate/result, malformed loop length, out-of-range 1-based index, or cap exceeded.
pub const ERR_INPUT: i32 = -2;

/// Upper bound on vertex count (3_000_000 `f64`s = 24 MiB).
pub const MAX_VERTICES: usize = 1_000_000;
/// Upper bound on total face-loop count across all faces.
pub const MAX_LOOPS: usize = 1_000_000;
/// Upper bound on total 1-based vertex indices across all loops.
pub const MAX_INDICES: usize = 4_000_000;

/// Errors returned by [`polyhedron_signed_volume`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolyhedronWindingError {
    /// Vertex, loop, or index count exceeds the bounded admission cap.
    LimitExceeded,
    /// Vertex array length is not a multiple of 3.
    MalformedVertexBuffer,
    /// A vertex coordinate or intermediate/final sum is non-finite.
    NonFinite,
    /// A face loop has fewer than 3 vertices.
    LoopTooShort,
    /// Sum of `loop_lengths` does not match `loop_indices.len()`.
    LengthMismatch,
    /// A 1-based vertex index is 0 or exceeds the vertex count.
    IndexOutOfRange,
}

#[inline]
fn vertex_xyz(
    vertices: &[f64],
    one_based_index: u32,
    vertex_count: usize,
) -> Result<[f64; 3], PolyhedronWindingError> {
    if one_based_index == 0 {
        return Err(PolyhedronWindingError::IndexOutOfRange);
    }
    let idx = (one_based_index - 1) as usize;
    if idx >= vertex_count {
        return Err(PolyhedronWindingError::IndexOutOfRange);
    }
    let base = idx
        .checked_mul(3)
        .ok_or(PolyhedronWindingError::IndexOutOfRange)?;
    let x = *vertices
        .get(base)
        .ok_or(PolyhedronWindingError::IndexOutOfRange)?;
    let y = *vertices
        .get(base + 1)
        .ok_or(PolyhedronWindingError::IndexOutOfRange)?;
    let z = *vertices
        .get(base + 2)
        .ok_or(PolyhedronWindingError::IndexOutOfRange)?;
    Ok([x, y, z])
}

/// Unnormalized Newell area vector (twice the polygon area vector) for a single 1-based loop.
fn newell_area_vector(
    vertices: &[f64],
    vertex_count: usize,
    face_loop: &[u32],
) -> Result<[f64; 3], PolyhedronWindingError> {
    let n = face_loop.len();
    if n < 3 {
        return Err(PolyhedronWindingError::LoopTooShort);
    }
    let mut nx = 0.0_f64;
    let mut ny = 0.0_f64;
    let mut nz = 0.0_f64;
    for i in 0..n {
        let j0 = *face_loop
            .get(i)
            .ok_or(PolyhedronWindingError::LengthMismatch)?;
        let next = if i + 1 < n { i + 1 } else { 0 };
        let j1 = *face_loop
            .get(next)
            .ok_or(PolyhedronWindingError::LengthMismatch)?;
        let [x0, y0, z0] = vertex_xyz(vertices, j0, vertex_count)?;
        let [x1, y1, z1] = vertex_xyz(vertices, j1, vertex_count)?;
        nx += (y0 - y1) * (z0 + z1);
        ny += (z0 - z1) * (x0 + x1);
        nz += (x0 - x1) * (y0 + y1);
    }
    if !nx.is_finite() || !ny.is_finite() || !nz.is_finite() {
        return Err(PolyhedronWindingError::NonFinite);
    }
    Ok([nx, ny, nz])
}

/// Compute the signed volume of a planar polyhedron from flat vertex coordinates
/// (`[x0, y0, z0, ...]`), concatenated 1-based face-loop indices, and per-loop lengths.
///
/// Positive for an outward-wound solid, negative for an inward-wound solid.
pub fn polyhedron_signed_volume(
    vertices: &[f64],
    loop_indices: &[u32],
    loop_lengths: &[u32],
) -> Result<f64, PolyhedronWindingError> {
    if !vertices.len().is_multiple_of(3) {
        return Err(PolyhedronWindingError::MalformedVertexBuffer);
    }
    let vertex_count = vertices.len() / 3;
    if vertex_count > MAX_VERTICES
        || loop_lengths.len() > MAX_LOOPS
        || loop_indices.len() > MAX_INDICES
    {
        return Err(PolyhedronWindingError::LimitExceeded);
    }
    if !vertices.iter().all(|v| v.is_finite()) {
        return Err(PolyhedronWindingError::NonFinite);
    }

    let mut offset = 0usize;
    let mut total = 0.0_f64;

    for &raw_len in loop_lengths {
        let len = raw_len as usize;
        if len < 3 {
            return Err(PolyhedronWindingError::LoopTooShort);
        }
        let end = offset
            .checked_add(len)
            .ok_or(PolyhedronWindingError::LengthMismatch)?;
        let face_loop = loop_indices
            .get(offset..end)
            .ok_or(PolyhedronWindingError::LengthMismatch)?;
        offset = end;

        let n = newell_area_vector(vertices, vertex_count, face_loop)?;
        let first_idx = *face_loop
            .first()
            .ok_or(PolyhedronWindingError::LoopTooShort)?;
        let p0 = vertex_xyz(vertices, first_idx, vertex_count)?;
        let contrib = n[0] * p0[0] + n[1] * p0[1] + n[2] * p0[2];
        if !contrib.is_finite() {
            return Err(PolyhedronWindingError::NonFinite);
        }
        total += contrib;
        if !total.is_finite() {
            return Err(PolyhedronWindingError::NonFinite);
        }
    }

    if offset != loop_indices.len() {
        return Err(PolyhedronWindingError::LengthMismatch);
    }

    let volume = total / 6.0;
    if !volume.is_finite() {
        return Err(PolyhedronWindingError::NonFinite);
    }
    Ok(volume)
}

/// Signed volume of a closed planar polyhedron from 1-based oriented face loops.
///
/// Writes the signed volume into `out_volume` and returns `0` on success.
/// Returns `ERR_NULL` (`-1`) if `out_volume` is null/misaligned, any non-empty input pointer is
/// null/misaligned/overflowing, or `out_volume` overlaps any input buffer.
/// Returns `ERR_INPUT` (`-2`) if counts exceed bounds, any coordinate or result is non-finite,
/// any loop has fewer than 3 vertices, `sum(loop_lengths) != index_count`, or any 1-based vertex
/// index is `0` or greater than `vertex_count`.
///
/// `out_volume` is written only on `0` (transactional untouched output on error).
///
/// # Safety
/// `vertices` must be readable for `vertex_count * 3` `f64` values, `loop_indices` for
/// `index_count` `u32` values, `loop_lengths` for `loop_count` `u32` values, and `out_volume`
/// must be writable for 1 `f64` value and disjoint from all input spans.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_polyhedron_signed_volume_v1(
    vertices: *const f64,
    vertex_count: usize,
    loop_indices: *const u32,
    index_count: usize,
    loop_lengths: *const u32,
    loop_count: usize,
    out_volume: *mut f64,
) -> i32 {
    if out_volume.is_null() || !crate::raw_span_is_valid(out_volume.cast_const(), 1) {
        return ERR_NULL;
    }
    let Some(vertex_coords_len) = vertex_count.checked_mul(3) else {
        return ERR_NULL;
    };
    if !crate::raw_span_is_valid(vertices, vertex_coords_len)
        || !crate::raw_span_is_valid(loop_indices, index_count)
        || !crate::raw_span_is_valid(loop_lengths, loop_count)
    {
        return ERR_NULL;
    }
    if vertex_count > MAX_VERTICES || loop_count > MAX_LOOPS || index_count > MAX_INDICES {
        return ERR_INPUT;
    }
    let (Some(vr), Some(ir), Some(lr), Some(or)) = (
        region(vertices, vertex_coords_len),
        region(loop_indices, index_count),
        region(loop_lengths, loop_count),
        region(out_volume.cast_const(), 1),
    ) else {
        return ERR_NULL;
    };
    if !separate(&[vr, ir, lr], &[or]) {
        return ERR_NULL;
    }

    let (Some(verts), Some(indices), Some(lengths)) = (
        unsafe { crate::checked_slice(vertices, vertex_coords_len) },
        unsafe { crate::checked_slice(loop_indices, index_count) },
        unsafe { crate::checked_slice(loop_lengths, loop_count) },
    ) else {
        return ERR_NULL;
    };

    match polyhedron_signed_volume(verts, indices, lengths) {
        Ok(volume) => {
            unsafe {
                std::ptr::write(out_volume, volume);
            }
            0
        }
        Err(_) => ERR_INPUT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_tetrahedron_outward_and_inward() {
        let verts = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
        let outward = [1u32, 3, 2, 1, 2, 4, 1, 4, 3, 2, 3, 4];
        let lens = [3u32, 3, 3, 3];
        let vol = polyhedron_signed_volume(&verts, &outward, &lens).unwrap();
        assert!((vol - (1.0 / 6.0)).abs() <= 1e-15, "got {vol}");

        let inward = [2u32, 3, 1, 4, 2, 1, 3, 4, 1, 4, 3, 2];
        let neg = polyhedron_signed_volume(&verts, &inward, &lens).unwrap();
        assert!((neg + (1.0 / 6.0)).abs() <= 1e-15, "got {neg}");
    }

    #[test]
    fn empty_loops_return_zero_volume() {
        let vol = polyhedron_signed_volume(&[], &[], &[]).unwrap();
        assert_eq!(vol, 0.0);
    }

    #[test]
    fn rejects_zero_index_and_out_of_range_index() {
        let verts = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        assert_eq!(
            polyhedron_signed_volume(&verts, &[0, 2, 3], &[3]),
            Err(PolyhedronWindingError::IndexOutOfRange)
        );
        assert_eq!(
            polyhedron_signed_volume(&verts, &[1, 2, 4], &[3]),
            Err(PolyhedronWindingError::IndexOutOfRange)
        );
    }
}
