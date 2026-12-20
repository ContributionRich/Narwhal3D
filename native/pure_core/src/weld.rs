//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Quantized mesh vertex welding with index remapping.
//!
//! Matches Python's former `bridge._weld_with_remap` bit-identically:
//! - Quantization factor is `1.0 / tol` (with `PROXY_WELD_TOL = 1e-7`).
//! - Each coordinate is rounded with IEEE-754 round-half-to-even (`f64::round_ties_even`),
//!   canonicalizing `-0.0` to `+0.0` so signed zeros bucket identically.
//! - First occurrence wins: output vertices stay in first-seen order with the first
//!   vertex's exact `f64` coordinates unchanged.
//! - `remap[i]` maps every input vertex `i` to its output vertex index.
//! - Triangles with any two equal remapped corners are dropped; surviving triangles keep
//!   their corner order.
#[cfg(test)]
use crate::detmath::DetMath;

use std::collections::hash_map::Entry;
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::mem::size_of;
use std::ptr;

/// Deterministic, dependency-free hasher with SplitMix64 finalizer for `[u64; 3]` keys.
#[derive(Default)]
struct KeyHasher(u64);

impl Hasher for KeyHasher {
    #[inline]
    fn finish(&self) -> u64 {
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0.rotate_left(5) ^ (b as u64)).wrapping_mul(0x517cc1b727220a95);
        }
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0 ^ i).wrapping_mul(0x9e3779b97f4a7c15);
        self.0 ^= self.0 >> 32;
    }
}

/// Result of welding a triangle mesh.
#[derive(Debug, Clone, PartialEq)]
pub struct WeldedMesh {
    /// Flat `x, y, z` coordinates of welded vertices (`3 * n_out_verts`).
    pub verts: Vec<f64>,
    /// Flat `a, b, c` vertex indices of surviving triangles (`3 * n_out_tris`).
    pub tris: Vec<u32>,
    /// Per-input-vertex mapping to welded vertex index (`n_in_verts`).
    pub remap: Vec<u32>,
}

/// Result of welding a triangle mesh along with remapped edge pairs.
#[derive(Debug, Clone, PartialEq)]
pub struct WeldedMeshEdges {
    /// Flat `x, y, z` coordinates of welded vertices (`3 * n_out_verts`).
    pub verts: Vec<f64>,
    /// Flat `a, b, c` vertex indices of surviving triangles (`3 * n_out_tris`).
    pub tris: Vec<u32>,
    /// Flat `a, b` vertex indices of canonicalized, deduplicated, sorted edges (`2 * n_out_edges`).
    pub edges: Vec<u32>,
}

#[inline]
fn quantize_coord(v: f64, quant: f64) -> Option<u64> {
    if !v.is_finite() {
        return None;
    }
    let scaled = v * quant;
    if !scaled.is_finite() {
        return None;
    }
    let rounded = scaled.round_ties_even();
    // Canonicalize -0.0 to +0.0; every finite rounded f64 is an exact mathematical integer
    // with a unique bit pattern once signed zero is normalized.
    Some(if rounded == 0.0 {
        0u64
    } else {
        rounded.to_bits()
    })
}

/// Weld coincident vertices on the quantized grid `round_ties_even(coord * (1.0 / tol))`.
///
/// Returns `None` if `verts` or `tris` lengths are not multiples of 3, `tol` is not
/// finite and positive (or `1.0 / tol` overflows), `verts.len() / 3 > u32::MAX`,
/// any coordinate or scaled coordinate is non-finite, or any triangle index is out of range.
pub fn weld_mesh(verts: &[f64], tris: &[u32], tol: f64) -> Option<WeldedMesh> {
    if !verts.len().is_multiple_of(3) || !tris.len().is_multiple_of(3) {
        return None;
    }
    if !tol.is_finite() || tol <= 0.0 {
        return None;
    }
    let quant = 1.0_f64 / tol;
    if !quant.is_finite() {
        return None;
    }
    let n_verts = verts.len() / 3;
    if n_verts > u32::MAX as usize {
        return None;
    }

    let mut index: HashMap<[u64; 3], u32, BuildHasherDefault<KeyHasher>> =
        HashMap::with_capacity_and_hasher(n_verts, BuildHasherDefault::default());
    let mut out_verts = Vec::with_capacity(verts.len());
    let mut remap = Vec::with_capacity(n_verts);

    for v in verts.chunks_exact(3) {
        let key = [
            quantize_coord(v[0], quant)?,
            quantize_coord(v[1], quant)?,
            quantize_coord(v[2], quant)?,
        ];
        let j = match index.entry(key) {
            Entry::Occupied(entry) => *entry.get(),
            Entry::Vacant(entry) => {
                let next = (out_verts.len() / 3) as u32;
                entry.insert(next);
                out_verts.extend_from_slice(v);
                next
            }
        };
        remap.push(j);
    }

    let mut out_tris = Vec::with_capacity(tris.len());
    for tri in tris.chunks_exact(3) {
        let ra = *remap.get(tri[0] as usize)?;
        let rb = *remap.get(tri[1] as usize)?;
        let rc = *remap.get(tri[2] as usize)?;
        if ra == rb || rb == rc || ra == rc {
            continue;
        }
        out_tris.extend_from_slice(&[ra, rb, rc]);
    }

    Some(WeldedMesh {
        verts: out_verts,
        tris: out_tris,
        remap,
    })
}

/// Weld coincident vertices and remap, canonicalize (`min <= max`), deduplicate,
/// and lexicographically sort edge vertex pairs.
///
/// Returns `None` under the same conditions as [`weld_mesh`], or if `edges.len()` is odd
/// or any edge endpoint index is out of range.
pub fn weld_mesh_with_edges(
    verts: &[f64],
    tris: &[u32],
    edges: &[u32],
    tol: f64,
) -> Option<WeldedMeshEdges> {
    if !edges.len().is_multiple_of(2) {
        return None;
    }
    let welded = weld_mesh(verts, tris, tol)?;
    let mut pairs: Vec<[u32; 2]> = Vec::with_capacity(edges.len() / 2);
    for edge in edges.chunks_exact(2) {
        let ra = *welded.remap.get(edge[0] as usize)?;
        let rb = *welded.remap.get(edge[1] as usize)?;
        if ra == rb {
            continue;
        }
        pairs.push(if ra <= rb { [ra, rb] } else { [rb, ra] });
    }
    pairs.sort_unstable();
    pairs.dedup();
    let mut out_edges = Vec::with_capacity(pairs.len() * 2);
    for [a, b] in pairs {
        out_edges.push(a);
        out_edges.push(b);
    }
    Some(WeldedMeshEdges {
        verts: welded.verts,
        tris: welded.tris,
        edges: out_edges,
    })
}

#[inline]
fn byte_span<T>(ptr: *const T, len: usize) -> (usize, usize) {
    (ptr as usize, len.saturating_mul(size_of::<T>()))
}

#[inline]
fn spans_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    if a.1 == 0 || b.1 == 0 {
        return false;
    }
    let a_end = a.0.saturating_add(a.1);
    let b_end = b.0.saturating_add(b.1);
    a.0 < b_end && b.0 < a_end
}

#[inline]
fn spans_disjoint(in_spans: &[(usize, usize)], out_spans: &[(usize, usize)]) -> bool {
    for (i, &out_i) in out_spans.iter().enumerate() {
        for &out_j in &out_spans[i + 1..] {
            if spans_overlap(out_i, out_j) {
                return false;
            }
        }
        for &in_k in in_spans {
            if spans_overlap(out_i, in_k) {
                return false;
            }
        }
    }
    true
}

/// Weld coincident mesh vertices on a quantized grid with round-half-to-even ties.
///
/// Returns `0` on success, `-1` on invalid input, and `-2` on output refusal
/// (null/misaligned/overflowing output pointer, insufficient capacity, or overlapping spans).
/// No output is written before all validation and computation succeed.
///
/// # Safety
/// - When `n_verts > 0`, `in_verts` must reference `3 * n_verts` initialized `f64` values.
/// - When `n_tris > 0`, `in_tris` must reference `3 * n_tris` initialized `u32` values.
/// - All output pointers must reference writable, non-overlapping caller-owned memory
///   (uninitialized output buffers such as `MaybeUninit` are supported).
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_weld_mesh_v1(
    in_verts: *const f64,
    n_verts: usize,
    in_tris: *const u32,
    n_tris: usize,
    tol: f64,
    out_verts: *mut f64,
    out_verts_cap: usize,
    out_tris: *mut u32,
    out_tris_cap: usize,
    out_remap: *mut u32,
    out_remap_cap: usize,
    out_n_verts: *mut usize,
    out_n_tris: *mut usize,
) -> i32 {
    if n_verts > u32::MAX as usize {
        return -1;
    }
    let Some(in_verts_len) = n_verts.checked_mul(3) else {
        return -1;
    };
    let Some(in_tris_len) = n_tris.checked_mul(3) else {
        return -1;
    };
    let Some(verts_slice) = (unsafe { crate::checked_slice(in_verts, in_verts_len) }) else {
        return -1;
    };
    let Some(tris_slice) = (unsafe { crate::checked_slice(in_tris, in_tris_len) }) else {
        return -1;
    };
    let Some(welded) = weld_mesh(verts_slice, tris_slice, tol) else {
        return -1;
    };

    let need_v = welded.verts.len();
    let need_t = welded.tris.len();
    let need_r = welded.remap.len();

    if out_verts_cap < need_v
        || out_tris_cap < need_t
        || out_remap_cap < need_r
        || !crate::raw_span_is_valid(out_verts.cast_const(), need_v)
        || !crate::raw_span_is_valid(out_tris.cast_const(), need_t)
        || !crate::raw_span_is_valid(out_remap.cast_const(), need_r)
        || !crate::raw_span_is_valid(out_n_verts.cast_const(), 1)
        || !crate::raw_span_is_valid(out_n_tris.cast_const(), 1)
    {
        return -2;
    }

    let in_spans = [
        byte_span(in_verts, in_verts_len),
        byte_span(in_tris, in_tris_len),
    ];
    let out_spans = [
        byte_span(out_verts.cast_const(), need_v),
        byte_span(out_tris.cast_const(), need_t),
        byte_span(out_remap.cast_const(), need_r),
        byte_span(out_n_verts.cast_const(), 1),
        byte_span(out_n_tris.cast_const(), 1),
    ];

    if !spans_disjoint(&in_spans, &out_spans) {
        return -2;
    }

    // SAFETY: All output spans have been validated for non-null, alignment, non-wrapping
    // length, sufficient capacity, and pairwise disjointness from every other buffer.
    // Using `copy_nonoverlapping` and `ptr::write` avoids forming `&mut [T]` over
    // potentially uninitialized (`MaybeUninit`) caller memory.
    unsafe {
        if need_v > 0 {
            ptr::copy_nonoverlapping(welded.verts.as_ptr(), out_verts, need_v);
        }
        if need_t > 0 {
            ptr::copy_nonoverlapping(welded.tris.as_ptr(), out_tris, need_t);
        }
        if need_r > 0 {
            ptr::copy_nonoverlapping(welded.remap.as_ptr(), out_remap, need_r);
        }
        out_n_verts.write(need_v / 3);
        out_n_tris.write(need_t / 3);
    }

    0
}

/// Weld coincident mesh vertices and remap, canonicalize, deduplicate, and sort edge pairs.
///
/// Returns `0` on success, `-1` on invalid input, and `-2` on output refusal
/// (null/misaligned/overflowing output pointer, insufficient capacity, or overlapping spans).
/// No output is written before all validation and computation succeed.
///
/// # Safety
/// - When `n_verts > 0`, `in_verts` must reference `3 * n_verts` initialized `f64` values.
/// - When `n_tris > 0`, `in_tris` must reference `3 * n_tris` initialized `u32` values.
/// - When `n_edges > 0`, `in_edges` must reference `2 * n_edges` initialized `u32` values.
/// - All output pointers must reference writable, non-overlapping caller-owned memory
///   (uninitialized output buffers such as `MaybeUninit` are supported).
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_weld_mesh_edges_v1(
    in_verts: *const f64,
    n_verts: usize,
    in_tris: *const u32,
    n_tris: usize,
    in_edges: *const u32,
    n_edges: usize,
    tol: f64,
    out_verts: *mut f64,
    out_verts_cap: usize,
    out_tris: *mut u32,
    out_tris_cap: usize,
    out_edges: *mut u32,
    out_edges_cap: usize,
    out_n_verts: *mut usize,
    out_n_tris: *mut usize,
    out_n_edges: *mut usize,
) -> i32 {
    if n_verts > u32::MAX as usize {
        return -1;
    }
    let Some(in_verts_len) = n_verts.checked_mul(3) else {
        return -1;
    };
    let Some(in_tris_len) = n_tris.checked_mul(3) else {
        return -1;
    };
    let Some(in_edges_len) = n_edges.checked_mul(2) else {
        return -1;
    };
    let Some(verts_slice) = (unsafe { crate::checked_slice(in_verts, in_verts_len) }) else {
        return -1;
    };
    let Some(tris_slice) = (unsafe { crate::checked_slice(in_tris, in_tris_len) }) else {
        return -1;
    };
    let Some(edges_slice) = (unsafe { crate::checked_slice(in_edges, in_edges_len) }) else {
        return -1;
    };
    let Some(welded) = weld_mesh_with_edges(verts_slice, tris_slice, edges_slice, tol) else {
        return -1;
    };

    let need_v = welded.verts.len();
    let need_t = welded.tris.len();
    let need_e = welded.edges.len();

    if out_verts_cap < need_v
        || out_tris_cap < need_t
        || out_edges_cap < need_e
        || !crate::raw_span_is_valid(out_verts.cast_const(), need_v)
        || !crate::raw_span_is_valid(out_tris.cast_const(), need_t)
        || !crate::raw_span_is_valid(out_edges.cast_const(), need_e)
        || !crate::raw_span_is_valid(out_n_verts.cast_const(), 1)
        || !crate::raw_span_is_valid(out_n_tris.cast_const(), 1)
        || !crate::raw_span_is_valid(out_n_edges.cast_const(), 1)
    {
        return -2;
    }

    let in_spans = [
        byte_span(in_verts, in_verts_len),
        byte_span(in_tris, in_tris_len),
        byte_span(in_edges, in_edges_len),
    ];
    let out_spans = [
        byte_span(out_verts.cast_const(), need_v),
        byte_span(out_tris.cast_const(), need_t),
        byte_span(out_edges.cast_const(), need_e),
        byte_span(out_n_verts.cast_const(), 1),
        byte_span(out_n_tris.cast_const(), 1),
        byte_span(out_n_edges.cast_const(), 1),
    ];

    if !spans_disjoint(&in_spans, &out_spans) {
        return -2;
    }

    // SAFETY: All output spans have been validated for non-null, alignment, non-wrapping
    // length, sufficient capacity, and pairwise disjointness from every other buffer.
    unsafe {
        if need_v > 0 {
            ptr::copy_nonoverlapping(welded.verts.as_ptr(), out_verts, need_v);
        }
        if need_t > 0 {
            ptr::copy_nonoverlapping(welded.tris.as_ptr(), out_tris, need_t);
        }
        if need_e > 0 {
            ptr::copy_nonoverlapping(welded.edges.as_ptr(), out_edges, need_e);
        }
        out_n_verts.write(need_v / 3);
        out_n_tris.write(need_t / 3);
        out_n_edges.write(need_e / 2);
    }

    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    const PROXY_WELD_TOL: f64 = 1e-7;

    #[test]
    fn golden_cube_with_duplicated_corners() {
        // 6 faces * 4 vertices = 24 input vertices, 12 triangles -> 8 welded vertices, 12 tris.
        let face_verts: [[f64; 3]; 24] = [
            // -Z
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
            // +Z
            [0.0, 0.0, 1.0],
            [1.0, 0.0, 1.0],
            [1.0, 1.0, 1.0],
            [0.0, 1.0, 1.0],
            // -Y (with sub-tolerance seam jitter on duplicates)
            [1e-9, -1e-9, 0.0],
            [1.0 - 2e-9, 1e-9, 0.0],
            [1.0, 0.0, 1.0 + 1e-9],
            [0.0, 0.0, 1.0 - 1e-9],
            // +Y
            [0.0, 1.0, 0.0],
            [1.0, 1.0, 0.0],
            [1.0, 1.0, 1.0],
            [0.0, 1.0, 1.0],
            // -X
            [0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 1.0, 1.0],
            [0.0, 0.0, 1.0],
            // +X
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [1.0, 1.0, 1.0],
            [1.0, 0.0, 1.0],
        ];
        let verts: Vec<f64> = face_verts.into_iter().flatten().collect();
        let mut tris = Vec::new();
        for f in 0..6u32 {
            let b = f * 4;
            tris.extend_from_slice(&[b, b + 1, b + 2, b, b + 2, b + 3]);
        }

        let welded = weld_mesh(&verts, &tris, PROXY_WELD_TOL).unwrap();
        assert_eq!(welded.verts.len(), 8 * 3);
        assert_eq!(welded.tris.len(), 12 * 3);
        // First-occurrence coordinates must be preserved bit-identically (exact 0.0/1.0, not jittered).
        let expected_verts: [f64; 24] = [
            0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 1.0, 0.0,
            1.0, 1.0, 1.0, 1.0, 0.0, 1.0, 1.0,
        ];
        for (got, want) in welded.verts.iter().zip(expected_verts.iter()) {
            assert_eq!(got.to_bits(), want.to_bits());
        }
        assert_eq!(
            welded.remap,
            vec![0, 1, 2, 3, 4, 5, 6, 7, 0, 1, 5, 4, 3, 2, 6, 7, 0, 3, 7, 4, 1, 2, 6, 5]
        );
    }

    #[test]
    fn golden_half_quantum_round_ties_even_and_first_occurrence_wins() {
        // Golden expectations generated from Python bridge._weld_with_remap before retirement.
        let verts = vec![
            0.0, 0.0, 0.0, // bucket (0, 0, 0) -> 0
            0.5e-7, -0.5e-7, 0.0, // ties to even (0, 0, 0) -> welds to 0
            2.0e-7, -2.0e-7, 0.0, // bucket (2, -2, 0) -> 1
            1.5e-7, -1.5e-7, 0.0, // ties to even (2, -2, 0) -> welds to 1
            2.5e-7, -2.5e-7, 0.0, // ties to even (2, -2, 0) -> welds to 1
            3.5e-7, -3.5e-7, 0.0, // ties to even (4, -4, 0) -> 2 (first occurrence)
            4.0e-7, -4.0e-7, 0.0, // bucket (4, -4, 0) -> welds to 2
        ];
        let tris = vec![
            0, 1, 2, // collapses (0, 0, 1)
            0, 2, 5, // survives (0, 1, 2)
            3, 4, 6, // collapses (1, 1, 2)
        ];

        let welded = weld_mesh(&verts, &tris, PROXY_WELD_TOL).unwrap();
        assert_eq!(welded.verts.len(), 3 * 3);
        let expected_verts = [
            0.0_f64, 0.0, 0.0, 2.0e-7, -2.0e-7, 0.0, 3.5e-7, -3.5e-7, 0.0,
        ];
        for (got, want) in welded.verts.iter().zip(expected_verts.iter()) {
            assert_eq!(got.to_bits(), want.to_bits());
        }
        assert_eq!(welded.tris, vec![0, 1, 2]);
        assert_eq!(welded.remap, vec![0, 0, 1, 1, 1, 2, 2]);
    }

    #[test]
    fn golden_signed_zero_and_extreme_finite_values() {
        // -0.2e-7 rounds to -0.0 and +0.2e-7 rounds to +0.0; both must weld to bucket 0,
        // keeping the first occurrence's exact coordinates.
        let verts = vec![
            -0.2e-7, 0.0, 0.0, 0.2e-7, -0.0, 0.0, 1.0e40, 0.0, 0.0, 2.0e40, 0.0, 0.0,
        ];
        let tris = vec![0, 2, 3, 0, 1, 2];
        let welded = weld_mesh(&verts, &tris, PROXY_WELD_TOL).unwrap();
        assert_eq!(welded.remap, vec![0, 0, 1, 2]);
        assert_eq!(welded.tris, vec![0, 1, 2]);
        assert_eq!(welded.verts[0].to_bits(), (-0.2e-7_f64).to_bits());
        assert_eq!(welded.verts[3].to_bits(), (1.0e40_f64).to_bits());
        assert_eq!(welded.verts[6].to_bits(), (2.0e40_f64).to_bits());
    }

    #[test]
    fn golden_collapsed_triangles_dropped_and_order_preserved() {
        let verts = vec![
            0.0, 0.0, 0.0, // 0
            1.0, 0.0, 0.0, // 1
            0.0, 1.0, 0.0, // 2
            1e-9, 0.0, 0.0, // -> 0
        ];
        let tris = vec![
            0, 3, 1, // ra == rb -> drop
            1, 0, 3, // rb == rc -> drop
            3, 2, 0, // ra == rc -> drop
            0, 3, 0, // all equal -> drop
            2, 1, 3, // survives as (2, 1, 0), corner order preserved
        ];
        let welded = weld_mesh(&verts, &tris, PROXY_WELD_TOL).unwrap();
        assert_eq!(welded.verts.len(), 9);
        assert_eq!(welded.tris, vec![2, 1, 0]);
        assert_eq!(welded.remap, vec![0, 1, 2, 0]);
    }

    #[test]
    fn empty_mesh_zero_triangles_and_invalid_inputs() {
        let empty = weld_mesh(&[], &[], PROXY_WELD_TOL).unwrap();
        assert!(empty.verts.is_empty());
        assert!(empty.tris.is_empty());
        assert!(empty.remap.is_empty());

        let verts_only = weld_mesh(&[1.0, 2.0, 3.0, 1.0, 2.0, 3.0], &[], PROXY_WELD_TOL).unwrap();
        assert_eq!(verts_only.verts, vec![1.0, 2.0, 3.0]);
        assert!(verts_only.tris.is_empty());
        assert_eq!(verts_only.remap, vec![0, 0]);

        // Non-finite coordinates, bad tol, out-of-range triangle index, bad slice lengths
        assert!(weld_mesh(&[f64::NAN, 0.0, 0.0], &[], PROXY_WELD_TOL).is_none());
        assert!(weld_mesh(&[f64::INFINITY, 0.0, 0.0], &[], PROXY_WELD_TOL).is_none());
        assert!(weld_mesh(&[f64::MAX, 0.0, 0.0], &[], PROXY_WELD_TOL).is_none()); // scaled overflows
        assert!(weld_mesh(&[0.0, 0.0, 0.0], &[], 0.0).is_none());
        assert!(weld_mesh(&[0.0, 0.0, 0.0], &[], -1e-7).is_none());
        assert!(weld_mesh(&[0.0, 0.0, 0.0], &[], f64::NAN).is_none());
        assert!(weld_mesh(&[0.0, 0.0, 0.0], &[], 1e-320).is_none()); // 1/tol overflows
        assert!(weld_mesh(&[0.0, 0.0, 0.0], &[0, 0, 1], PROXY_WELD_TOL).is_none());
        assert!(weld_mesh(&[0.0, 0.0], &[], PROXY_WELD_TOL).is_none());
        assert!(weld_mesh(&[0.0, 0.0, 0.0], &[0, 0], PROXY_WELD_TOL).is_none());
    }

    #[test]
    fn golden_80_face_scale_mesh_counts() {
        // 80 patches (10x8), each 17x17 = 289 verts and 512 tris -> 23,120 verts, 40,960 tris.
        // Matches the Python golden run: out_verts=20,785, out_tris=40,960.
        let mut verts = Vec::with_capacity(80 * 289 * 3);
        let mut tris = Vec::with_capacity(80 * 512 * 3);
        for fy in 0..8usize {
            for fx in 0..10usize {
                let base = (verts.len() / 3) as u32;
                let jitter = (((fx * 7 + fy * 13) % 5) as isize - 2) as f64 * 1e-8;
                for iy in 0..17usize {
                    for ix in 0..17usize {
                        let x =
                            (fx * 16 + ix) as f64 + if ix == 0 || ix == 16 { jitter } else { 0.0 };
                        let y =
                            (fy * 16 + iy) as f64 + if iy == 0 || iy == 16 { jitter } else { 0.0 };
                        let z = (x * 0.1).dsin() * (y * 0.1).dcos();
                        verts.extend_from_slice(&[x, y, z]);
                    }
                }
                for iy in 0..16u32 {
                    for ix in 0..16u32 {
                        let v0 = base + iy * 17 + ix;
                        let v1 = v0 + 1;
                        let v2 = v0 + 17;
                        let v3 = v2 + 1;
                        tris.extend_from_slice(&[v0, v1, v3, v0, v3, v2]);
                    }
                }
            }
        }
        assert_eq!(verts.len(), 23_120 * 3);
        assert_eq!(tris.len(), 40_960 * 3);
        let welded = weld_mesh(&verts, &tris, PROXY_WELD_TOL).unwrap();
        assert_eq!(welded.verts.len(), 20_785 * 3);
        assert_eq!(welded.tris.len(), 40_960 * 3);
        assert_eq!(welded.remap.len(), 23_120);
    }

    #[test]
    fn ffi_maybe_uninit_outputs_succeed() {
        let in_verts = [
            0.0, 0.0, 0.0, 0.5e-7, -0.5e-7, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0,
        ];
        let in_tris = [0u32, 1, 2, 1, 2, 3];
        let mut out_verts = [MaybeUninit::<f64>::uninit(); 12];
        let mut out_tris = [MaybeUninit::<u32>::uninit(); 6];
        let mut out_remap = [MaybeUninit::<u32>::uninit(); 4];
        let mut out_nv = MaybeUninit::<usize>::uninit();
        let mut out_nt = MaybeUninit::<usize>::uninit();

        let rc = unsafe {
            narwhal_pure_core_weld_mesh_v1(
                in_verts.as_ptr(),
                4,
                in_tris.as_ptr(),
                2,
                PROXY_WELD_TOL,
                out_verts.as_mut_ptr().cast::<f64>(),
                out_verts.len(),
                out_tris.as_mut_ptr().cast::<u32>(),
                out_tris.len(),
                out_remap.as_mut_ptr().cast::<u32>(),
                out_remap.len(),
                out_nv.as_mut_ptr(),
                out_nt.as_mut_ptr(),
            )
        };
        assert_eq!(rc, 0);
        let nv = unsafe { out_nv.assume_init() };
        let nt = unsafe { out_nt.assume_init() };
        assert_eq!(nv, 3);
        assert_eq!(nt, 1);
        let got_v: Vec<f64> = out_verts[..nv * 3]
            .iter()
            .map(|x| unsafe { x.assume_init() })
            .collect();
        let got_t: Vec<u32> = out_tris[..nt * 3]
            .iter()
            .map(|x| unsafe { x.assume_init() })
            .collect();
        let got_r: Vec<u32> = out_remap
            .iter()
            .map(|x| unsafe { x.assume_init() })
            .collect();
        assert_eq!(got_v, vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
        assert_eq!(got_t, vec![0, 1, 2]);
        assert_eq!(got_r, vec![0, 0, 1, 2]);
    }

    #[test]
    fn ffi_rejects_overlap_null_undersized_and_invalid_tol_without_writing() {
        let mut in_verts = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let mut in_tris = [0u32, 1, 2];
        let mut out_v = [999.0; 9];
        let mut out_t = [777u32; 3];
        let mut out_r = [888u32; 3];
        let mut out_nv = 111usize;
        let mut out_nt = 222usize;

        // 1. in_verts overlaps out_verts
        assert_eq!(
            unsafe {
                narwhal_pure_core_weld_mesh_v1(
                    in_verts.as_ptr(),
                    3,
                    in_tris.as_ptr(),
                    1,
                    PROXY_WELD_TOL,
                    in_verts.as_mut_ptr(),
                    9,
                    out_t.as_mut_ptr(),
                    3,
                    out_r.as_mut_ptr(),
                    3,
                    &mut out_nv,
                    &mut out_nt,
                )
            },
            -2
        );
        // 2. in_tris overlaps out_tris
        assert_eq!(
            unsafe {
                narwhal_pure_core_weld_mesh_v1(
                    in_verts.as_ptr(),
                    3,
                    in_tris.as_ptr(),
                    1,
                    PROXY_WELD_TOL,
                    out_v.as_mut_ptr(),
                    9,
                    in_tris.as_mut_ptr(),
                    3,
                    out_r.as_mut_ptr(),
                    3,
                    &mut out_nv,
                    &mut out_nt,
                )
            },
            -2
        );
        // 3. out_tris overlaps out_remap
        assert_eq!(
            unsafe {
                narwhal_pure_core_weld_mesh_v1(
                    in_verts.as_ptr(),
                    3,
                    in_tris.as_ptr(),
                    1,
                    PROXY_WELD_TOL,
                    out_v.as_mut_ptr(),
                    9,
                    out_r.as_mut_ptr(),
                    3,
                    out_r.as_mut_ptr(),
                    3,
                    &mut out_nv,
                    &mut out_nt,
                )
            },
            -2
        );
        // 4. out_n_verts overlaps out_n_tris
        assert_eq!(
            unsafe {
                narwhal_pure_core_weld_mesh_v1(
                    in_verts.as_ptr(),
                    3,
                    in_tris.as_ptr(),
                    1,
                    PROXY_WELD_TOL,
                    out_v.as_mut_ptr(),
                    9,
                    out_t.as_mut_ptr(),
                    3,
                    out_r.as_mut_ptr(),
                    3,
                    &mut out_nv,
                    &mut out_nv,
                )
            },
            -2
        );
        // 5. undersized output buffers
        assert_eq!(
            unsafe {
                narwhal_pure_core_weld_mesh_v1(
                    in_verts.as_ptr(),
                    3,
                    in_tris.as_ptr(),
                    1,
                    PROXY_WELD_TOL,
                    out_v.as_mut_ptr(),
                    8,
                    out_t.as_mut_ptr(),
                    3,
                    out_r.as_mut_ptr(),
                    3,
                    &mut out_nv,
                    &mut out_nt,
                )
            },
            -2
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_weld_mesh_v1(
                    in_verts.as_ptr(),
                    3,
                    in_tris.as_ptr(),
                    1,
                    PROXY_WELD_TOL,
                    out_v.as_mut_ptr(),
                    9,
                    out_t.as_mut_ptr(),
                    2,
                    out_r.as_mut_ptr(),
                    3,
                    &mut out_nv,
                    &mut out_nt,
                )
            },
            -2
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_weld_mesh_v1(
                    in_verts.as_ptr(),
                    3,
                    in_tris.as_ptr(),
                    1,
                    PROXY_WELD_TOL,
                    out_v.as_mut_ptr(),
                    9,
                    out_t.as_mut_ptr(),
                    3,
                    out_r.as_mut_ptr(),
                    2,
                    &mut out_nv,
                    &mut out_nt,
                )
            },
            -2
        );
        // 6. null pointers
        assert_eq!(
            unsafe {
                narwhal_pure_core_weld_mesh_v1(
                    ptr::null(),
                    3,
                    in_tris.as_ptr(),
                    1,
                    PROXY_WELD_TOL,
                    out_v.as_mut_ptr(),
                    9,
                    out_t.as_mut_ptr(),
                    3,
                    out_r.as_mut_ptr(),
                    3,
                    &mut out_nv,
                    &mut out_nt,
                )
            },
            -1
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_weld_mesh_v1(
                    in_verts.as_ptr(),
                    3,
                    in_tris.as_ptr(),
                    1,
                    PROXY_WELD_TOL,
                    ptr::null_mut(),
                    9,
                    out_t.as_mut_ptr(),
                    3,
                    out_r.as_mut_ptr(),
                    3,
                    &mut out_nv,
                    &mut out_nt,
                )
            },
            -2
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_weld_mesh_v1(
                    in_verts.as_ptr(),
                    3,
                    in_tris.as_ptr(),
                    1,
                    PROXY_WELD_TOL,
                    out_v.as_mut_ptr(),
                    9,
                    out_t.as_mut_ptr(),
                    3,
                    out_r.as_mut_ptr(),
                    3,
                    ptr::null_mut(),
                    &mut out_nt,
                )
            },
            -2
        );
        // 7. invalid tol
        assert_eq!(
            unsafe {
                narwhal_pure_core_weld_mesh_v1(
                    in_verts.as_ptr(),
                    3,
                    in_tris.as_ptr(),
                    1,
                    0.0,
                    out_v.as_mut_ptr(),
                    9,
                    out_t.as_mut_ptr(),
                    3,
                    out_r.as_mut_ptr(),
                    3,
                    &mut out_nv,
                    &mut out_nt,
                )
            },
            -1
        );
        // Confirm sentinel outputs were never touched by any failed call.
        assert_eq!(out_v, [999.0; 9]);
        assert_eq!(out_t, [777u32; 3]);
        assert_eq!(out_r, [888u32; 3]);
        assert_eq!(out_nv, 111);
        assert_eq!(out_nt, 222);

        // 8. empty mesh with null data pointers is allowed; only counts are written.
        assert_eq!(
            unsafe {
                narwhal_pure_core_weld_mesh_v1(
                    ptr::null(),
                    0,
                    ptr::null(),
                    0,
                    PROXY_WELD_TOL,
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                    0,
                    &mut out_nv,
                    &mut out_nt,
                )
            },
            0
        );
        assert_eq!(out_nv, 0);
        assert_eq!(out_nt, 0);
    }

    #[test]
    fn weld_mesh_with_edges_canonicalizes_dedups_sorts_and_drops_collapsed() {
        let verts = vec![
            0.0,
            0.0,
            0.0, // 0 -> 0
            1.0,
            0.0,
            0.0, // 1 -> 1
            1.0,
            1.0,
            0.0, // 2 -> 2
            0.0,
            1.0,
            0.0, // 3 -> 3
            1e-9,
            0.0,
            0.0, // 4 -> 0 (duplicate of 0)
            1.0,
            1.0 - 1e-9,
            0.0, // 5 -> 2 (duplicate of 2)
        ];
        let tris = vec![0, 1, 2, 0, 2, 3];
        let edges = vec![
            3, 0, // canonical (0, 3)
            4, 0, // collapses (0, 0) -> drop
            5, 4, // canonical (0, 2)
            2, 0, // duplicate (0, 2)
            2, 1, // canonical (1, 2)
            1, 4, // canonical (0, 1)
        ];
        let welded = weld_mesh_with_edges(&verts, &tris, &edges, PROXY_WELD_TOL).unwrap();
        assert_eq!(welded.verts.len(), 4 * 3);
        assert_eq!(welded.tris, vec![0, 1, 2, 0, 2, 3]);
        assert_eq!(welded.edges, vec![0, 1, 0, 2, 0, 3, 1, 2]);
        // Odd edge length or out-of-range edge index is rejected.
        assert!(weld_mesh_with_edges(&verts, &tris, &[0], PROXY_WELD_TOL).is_none());
        assert!(weld_mesh_with_edges(&verts, &tris, &[0, 99], PROXY_WELD_TOL).is_none());
    }

    #[test]
    fn ffi_weld_mesh_edges_maybe_uninit_and_refusals() {
        let mut in_verts = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1e-9, 0.0, 0.0];
        let mut in_tris = [0u32, 1, 2];
        let mut in_edges = [2u32, 3, 0, 3, 1, 0, 2, 0];
        let mut out_v = [MaybeUninit::<f64>::uninit(); 12];
        let mut out_t = [MaybeUninit::<u32>::uninit(); 3];
        let mut out_e = [MaybeUninit::<u32>::uninit(); 8];
        let mut out_nv = MaybeUninit::<usize>::uninit();
        let mut out_nt = MaybeUninit::<usize>::uninit();
        let mut out_ne = MaybeUninit::<usize>::uninit();

        let rc = unsafe {
            narwhal_pure_core_weld_mesh_edges_v1(
                in_verts.as_ptr(),
                4,
                in_tris.as_ptr(),
                1,
                in_edges.as_ptr(),
                4,
                PROXY_WELD_TOL,
                out_v.as_mut_ptr().cast::<f64>(),
                out_v.len(),
                out_t.as_mut_ptr().cast::<u32>(),
                out_t.len(),
                out_e.as_mut_ptr().cast::<u32>(),
                out_e.len(),
                out_nv.as_mut_ptr(),
                out_nt.as_mut_ptr(),
                out_ne.as_mut_ptr(),
            )
        };
        assert_eq!(rc, 0);
        let nv = unsafe { out_nv.assume_init() };
        let nt = unsafe { out_nt.assume_init() };
        let ne = unsafe { out_ne.assume_init() };
        assert_eq!((nv, nt, ne), (3, 1, 2));
        let got_e: Vec<u32> = out_e[..ne * 2]
            .iter()
            .map(|x| unsafe { x.assume_init() })
            .collect();
        assert_eq!(got_e, vec![0, 1, 0, 2]);

        // Overlap and undersized edge buffer rejections leave sentinels untouched.
        let mut sv = [99.0; 12];
        let mut st = [77u32; 3];
        let mut se = [88u32; 8];
        let mut snv = 11usize;
        let mut snt = 22usize;
        let mut sne = 33usize;
        assert_eq!(
            unsafe {
                narwhal_pure_core_weld_mesh_edges_v1(
                    in_verts.as_ptr(),
                    4,
                    in_tris.as_ptr(),
                    1,
                    in_edges.as_ptr(),
                    4,
                    PROXY_WELD_TOL,
                    sv.as_mut_ptr(),
                    12,
                    st.as_mut_ptr(),
                    3,
                    in_edges.as_mut_ptr(),
                    8,
                    &mut snv,
                    &mut snt,
                    &mut sne,
                )
            },
            -2
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_weld_mesh_edges_v1(
                    in_verts.as_ptr(),
                    4,
                    in_tris.as_ptr(),
                    1,
                    in_edges.as_ptr(),
                    4,
                    PROXY_WELD_TOL,
                    sv.as_mut_ptr(),
                    12,
                    st.as_mut_ptr(),
                    3,
                    se.as_mut_ptr(),
                    3,
                    &mut snv,
                    &mut snt,
                    &mut sne,
                )
            },
            -2
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_weld_mesh_edges_v1(
                    in_verts.as_ptr(),
                    4,
                    in_tris.as_ptr(),
                    1,
                    in_edges.as_ptr(),
                    4,
                    PROXY_WELD_TOL,
                    sv.as_mut_ptr(),
                    12,
                    st.as_mut_ptr(),
                    3,
                    se.as_mut_ptr(),
                    8,
                    &mut snv,
                    &mut snt,
                    ptr::null_mut(),
                )
            },
            -2
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_weld_mesh_edges_v1(
                    in_verts.as_ptr(),
                    4,
                    in_tris.as_ptr(),
                    1,
                    [0u32, 9].as_ptr(),
                    1,
                    PROXY_WELD_TOL,
                    sv.as_mut_ptr(),
                    12,
                    st.as_mut_ptr(),
                    3,
                    se.as_mut_ptr(),
                    8,
                    &mut snv,
                    &mut snt,
                    &mut sne,
                )
            },
            -1
        );
        assert_eq!(sv, [99.0; 12]);
        assert_eq!(st, [77u32; 3]);
        assert_eq!(se, [88u32; 8]);
        assert_eq!((snv, snt, sne), (11, 22, 33));

        // Empty edges with null edge pointers succeeds.
        assert_eq!(
            unsafe {
                narwhal_pure_core_weld_mesh_edges_v1(
                    in_verts.as_mut_ptr(),
                    4,
                    in_tris.as_mut_ptr(),
                    1,
                    ptr::null(),
                    0,
                    PROXY_WELD_TOL,
                    sv.as_mut_ptr(),
                    12,
                    st.as_mut_ptr(),
                    3,
                    ptr::null_mut(),
                    0,
                    &mut snv,
                    &mut snt,
                    &mut sne,
                )
            },
            0
        );
        assert_eq!((snv, snt, sne), (3, 1, 0));

        // Empty mesh with empty edges succeeds; NaN coord and bad triangle index refuse without writing.
        assert_eq!(
            unsafe {
                narwhal_pure_core_weld_mesh_edges_v1(
                    ptr::null(),
                    0,
                    ptr::null(),
                    0,
                    ptr::null(),
                    0,
                    PROXY_WELD_TOL,
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                    0,
                    &mut snv,
                    &mut snt,
                    &mut sne,
                )
            },
            0
        );
        assert_eq!((snv, snt, sne), (0, 0, 0));

        sv = [99.0; 12];
        st = [77u32; 3];
        se = [88u32; 8];
        snv = 11;
        snt = 22;
        sne = 33;
        let nan_verts = [f64::NAN, 0.0, 0.0];
        assert_eq!(
            unsafe {
                narwhal_pure_core_weld_mesh_edges_v1(
                    nan_verts.as_ptr(),
                    1,
                    ptr::null(),
                    0,
                    ptr::null(),
                    0,
                    PROXY_WELD_TOL,
                    sv.as_mut_ptr(),
                    12,
                    st.as_mut_ptr(),
                    3,
                    se.as_mut_ptr(),
                    8,
                    &mut snv,
                    &mut snt,
                    &mut sne,
                )
            },
            -1
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_weld_mesh_edges_v1(
                    in_verts.as_ptr(),
                    4,
                    [0u32, 0, 9].as_ptr(),
                    1,
                    ptr::null(),
                    0,
                    PROXY_WELD_TOL,
                    sv.as_mut_ptr(),
                    12,
                    st.as_mut_ptr(),
                    3,
                    se.as_mut_ptr(),
                    8,
                    &mut snv,
                    &mut snt,
                    &mut sne,
                )
            },
            -1
        );
        assert_eq!(sv, [99.0; 12]);
        assert_eq!(st, [77u32; 3]);
        assert_eq!(se, [88u32; 8]);
        assert_eq!((snv, snt, sne), (11, 22, 33));
    }

    #[test]
    fn golden_530_half_quantum_and_signed_zero_with_edges_ffi() {
        let verts = [
            0.0, 0.0, 0.0, 0.5e-7, -0.5e-7, 0.0, 2.0e-7, -2.0e-7, 0.0, 1.5e-7, -1.5e-7, 0.0,
            2.5e-7, -2.5e-7, 0.0, 3.5e-7, -3.5e-7, 0.0, 4.0e-7, -4.0e-7, 0.0,
        ];
        let tris = [0u32, 1, 2, 0, 2, 5, 3, 4, 6];
        let edges = [1u32, 2, 0, 1, 5, 2, 2, 5, 6, 4];

        let mut out_v = vec![0.0_f64; verts.len()];
        let mut out_t = vec![0u32; tris.len()];
        let mut out_e = vec![0u32; edges.len()];
        let (mut nv, mut nt, mut ne) = (0usize, 0usize, 0usize);
        let rc = unsafe {
            narwhal_pure_core_weld_mesh_edges_v1(
                verts.as_ptr(),
                7,
                tris.as_ptr(),
                3,
                edges.as_ptr(),
                5,
                PROXY_WELD_TOL,
                out_v.as_mut_ptr(),
                out_v.len(),
                out_t.as_mut_ptr(),
                out_t.len(),
                out_e.as_mut_ptr(),
                out_e.len(),
                &mut nv,
                &mut nt,
                &mut ne,
            )
        };
        assert_eq!(rc, 0);
        assert_eq!((nv, nt, ne), (3, 1, 2));
        let expected_v = [
            0.0_f64, 0.0, 0.0, 2.0e-7, -2.0e-7, 0.0, 3.5e-7, -3.5e-7, 0.0,
        ];
        for (got, want) in out_v[..nv * 3].iter().zip(expected_v.iter()) {
            assert_eq!(got.to_bits(), want.to_bits());
        }
        assert_eq!(&out_t[..nt * 3], &[0, 1, 2]);
        assert_eq!(&out_e[..ne * 2], &[0, 1, 1, 2]);

        let sz_verts = [
            -0.2e-7, 0.0, 0.0, 0.2e-7, -0.0, 0.0, 1.0e40, 0.0, 0.0, 2.0e40, 0.0, 0.0,
        ];
        let sz_tris = [0u32, 2, 3, 0, 1, 2];
        let sz_welded = weld_mesh_with_edges(&sz_verts, &sz_tris, &[], PROXY_WELD_TOL).unwrap();
        assert_eq!(sz_welded.verts.len(), 3 * 3);
        assert_eq!(sz_welded.verts[0].to_bits(), (-0.2e-7_f64).to_bits());
        assert_eq!(sz_welded.verts[3].to_bits(), (1.0e40_f64).to_bits());
        assert_eq!(sz_welded.verts[6].to_bits(), (2.0e40_f64).to_bits());
        assert_eq!(sz_welded.tris, vec![0, 1, 2]);
        assert!(sz_welded.edges.is_empty());
    }

    #[test]
    fn golden_80_face_scale_mesh_with_edges_and_ffi() {
        let mut verts = Vec::with_capacity(80 * 289 * 3);
        let mut tris = Vec::with_capacity(80 * 512 * 3);
        let mut edges = Vec::with_capacity(80 * 32 * 2);
        for fy in 0..8usize {
            for fx in 0..10usize {
                let base = (verts.len() / 3) as u32;
                let jitter = (((fx * 7 + fy * 13) % 5) as isize - 2) as f64 * 1e-8;
                for iy in 0..17usize {
                    for ix in 0..17usize {
                        let x =
                            (fx * 16 + ix) as f64 + if ix == 0 || ix == 16 { jitter } else { 0.0 };
                        let y =
                            (fy * 16 + iy) as f64 + if iy == 0 || iy == 16 { jitter } else { 0.0 };
                        let z = (x * 0.1).dsin() * (y * 0.1).dcos();
                        verts.extend_from_slice(&[x, y, z]);
                    }
                }
                for iy in 0..16u32 {
                    for ix in 0..16u32 {
                        let v0 = base + iy * 17 + ix;
                        let v1 = v0 + 1;
                        let v2 = v0 + 17;
                        let v3 = v2 + 1;
                        tris.extend_from_slice(&[v0, v1, v3, v0, v3, v2]);
                    }
                }
                for k in 0..16u32 {
                    edges.extend_from_slice(&[base + k, base + k + 1]);
                    edges.extend_from_slice(&[base + k * 17, base + (k + 1) * 17]);
                }
            }
        }
        let n_in_verts = verts.len() / 3;
        let n_in_tris = tris.len() / 3;
        let n_in_edges = edges.len() / 2;
        assert_eq!((n_in_verts, n_in_tris, n_in_edges), (23_120, 40_960, 2_560));

        let ref_weld = weld_mesh(&verts, &tris, PROXY_WELD_TOL).unwrap();
        let mut want_edges: Vec<[u32; 2]> = edges
            .chunks_exact(2)
            .filter_map(|e| {
                let a = ref_weld.remap[e[0] as usize];
                let b = ref_weld.remap[e[1] as usize];
                (a != b).then_some(if a < b { [a, b] } else { [b, a] })
            })
            .collect();
        want_edges.sort_unstable();
        want_edges.dedup();
        let want_flat: Vec<u32> = want_edges.iter().flat_map(|&[a, b]| [a, b]).collect();

        let mut out_v = vec![0.0_f64; verts.len()];
        let mut out_t = vec![0u32; tris.len()];
        let mut out_e = vec![0u32; edges.len()];
        let (mut nv, mut nt, mut ne) = (0usize, 0usize, 0usize);
        let rc = unsafe {
            narwhal_pure_core_weld_mesh_edges_v1(
                verts.as_ptr(),
                n_in_verts,
                tris.as_ptr(),
                n_in_tris,
                edges.as_ptr(),
                n_in_edges,
                PROXY_WELD_TOL,
                out_v.as_mut_ptr(),
                out_v.len(),
                out_t.as_mut_ptr(),
                out_t.len(),
                out_e.as_mut_ptr(),
                out_e.len(),
                &mut nv,
                &mut nt,
                &mut ne,
            )
        };
        assert_eq!(rc, 0);
        assert_eq!((nv, nt), (20_785, 40_960));
        assert_eq!(ne, want_edges.len());
        assert_eq!(out_v[..nv * 3].len(), ref_weld.verts.len());
        for (got, want) in out_v[..nv * 3].iter().zip(ref_weld.verts.iter()) {
            assert_eq!(got.to_bits(), want.to_bits());
        }
        assert_eq!(&out_t[..nt * 3], ref_weld.tris.as_slice());
        assert_eq!(&out_e[..ne * 2], want_flat.as_slice());

        for pair in out_e[..ne * 2].chunks_exact(2) {
            assert!(pair[0] < pair[1]);
            assert!((pair[1] as usize) < nv);
        }
        for win in want_edges.windows(2) {
            assert!(win[0] < win[1]);
        }
    }
}
