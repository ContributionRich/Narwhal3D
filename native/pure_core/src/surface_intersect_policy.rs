//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Surface x surface and solid x solid intersection pairing, admission, and
//! canonical edge-ordering policy (Issue #461).
//!
//! Open CASCADE (`BRepAlgoAPI_Section`) owns exact analytic surface/solid
//! sectioning in `narwhal3d/kernel/occt_backend.py`; Rust owns all portable
//! pairing, exact-curve admission (anti-polyline enforcement), and canonical
//! deterministic ordering of section edges.

use crate::{checked_slice, raw_span_is_valid};
use std::mem::size_of;
use std::ptr;

pub const OK: i32 = 0;
pub const ERR_SHORT: i32 = 1;
pub const ERR_ABI: i32 = -1;
pub const ERR_INPUT: i32 = -2;
pub const ERR_POLYLINE: i32 = -3;

pub const EDGE_KIND_LINE: u32 = 1;
pub const EDGE_KIND_CIRCLE: u32 = 2;
pub const EDGE_KIND_ARC: u32 = 3;
pub const EDGE_KIND_NURBS: u32 = 4;
pub const EDGE_KIND_POLYLINE: u32 = 5;

/// Upper bound on surfaces per `Intersect` call (4096 surfaces => 8,386,560 pairs).
pub const MAX_SURFACES: usize = 4_096;
/// Upper bound on section edges per pair.
pub const MAX_SECTION_EDGES: usize = 262_144;

const QUANT_SCALE: f64 = 1.0e6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SectionPolicyError {
    InvalidInput,
    PolylineRefused,
}

impl SectionPolicyError {
    #[must_use]
    pub const fn code(self) -> i32 {
        match self {
            Self::InvalidInput => ERR_INPUT,
            Self::PolylineRefused => ERR_POLYLINE,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SectionEdgeDescriptor {
    pub kind: u32,
    pub degree: u32,
    pub pole_count: u32,
    pub closed: bool,
    pub start: [f64; 3],
    pub end: [f64; 3],
    pub mid: [f64; 3],
}

/// Produce the deterministic unordered pair schedule `(i, j)` with
/// `0 <= i < j < surface_count` in canonical lexicographic order.
pub fn plan_surface_pairs(surface_count: usize) -> Result<Vec<(usize, usize)>, SectionPolicyError> {
    if surface_count > MAX_SURFACES {
        return Err(SectionPolicyError::InvalidInput);
    }
    let pair_count = surface_count
        .checked_mul(surface_count.saturating_sub(1))
        .map(|n| n / 2)
        .ok_or(SectionPolicyError::InvalidInput)?;
    let mut pairs = Vec::with_capacity(pair_count);
    for i in 0..surface_count {
        for j in (i + 1)..surface_count {
            pairs.push((i, j));
        }
    }
    Ok(pairs)
}

fn all_finite(p: [f64; 3]) -> bool {
    p[0].is_finite() && p[1].is_finite() && p[2].is_finite()
}

fn validate_edge(edge: &SectionEdgeDescriptor) -> Result<(), SectionPolicyError> {
    if !all_finite(edge.start) || !all_finite(edge.end) || !all_finite(edge.mid) {
        return Err(SectionPolicyError::InvalidInput);
    }
    match edge.kind {
        EDGE_KIND_POLYLINE => Err(SectionPolicyError::PolylineRefused),
        EDGE_KIND_LINE => {
            if edge.degree != 1 || edge.pole_count != 2 {
                return Err(SectionPolicyError::PolylineRefused);
            }
            Ok(())
        }
        EDGE_KIND_CIRCLE | EDGE_KIND_ARC => {
            if edge.degree < 2 {
                return Err(SectionPolicyError::PolylineRefused);
            }
            Ok(())
        }
        EDGE_KIND_NURBS => {
            if edge.degree == 0 || edge.pole_count < 2 {
                return Err(SectionPolicyError::InvalidInput);
            }
            if edge.degree < 2 && edge.pole_count > 2 {
                return Err(SectionPolicyError::PolylineRefused);
            }
            Ok(())
        }
        _ => Err(SectionPolicyError::InvalidInput),
    }
}

fn quantize_coord(v: f64) -> i64 {
    let scaled = (v * QUANT_SCALE).round();
    if scaled >= i64::MAX as f64 {
        i64::MAX
    } else if scaled <= i64::MIN as f64 {
        i64::MIN
    } else {
        let q = scaled as i64;
        if q == 0 {
            0
        } else {
            q
        }
    }
}

fn quantize_pt(p: [f64; 3]) -> [i64; 3] {
    [
        quantize_coord(p[0]),
        quantize_coord(p[1]),
        quantize_coord(p[2]),
    ]
}

fn canonical_key(edge: &SectionEdgeDescriptor) -> (u8, [i64; 3], [i64; 3], [i64; 3]) {
    let a = quantize_pt(edge.start);
    let b = quantize_pt(edge.end);
    let m = quantize_pt(edge.mid);
    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
    let open_rank = if edge.closed { 0 } else { 1 };
    (open_rank, lo, m, hi)
}

/// Validate all section edge descriptors (refusing polylines and non-finite data)
/// and return a canonical deterministic permutation of `0..edges.len()`.
pub fn order_section_edges(
    edges: &[SectionEdgeDescriptor],
) -> Result<Vec<usize>, SectionPolicyError> {
    if edges.len() > MAX_SECTION_EDGES {
        return Err(SectionPolicyError::InvalidInput);
    }
    let mut keyed = Vec::with_capacity(edges.len());
    for (idx, edge) in edges.iter().enumerate() {
        validate_edge(edge)?;
        keyed.push((canonical_key(edge), idx));
    }
    keyed.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    Ok(keyed.into_iter().map(|(_, idx)| idx).collect())
}

fn ranges_overlap<T, U>(a: *const T, a_len: usize, b: *const U, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let Some(a_bytes) = a_len.checked_mul(size_of::<T>()) else {
        return true;
    };
    let Some(b_bytes) = b_len.checked_mul(size_of::<U>()) else {
        return true;
    };
    let a0 = a as usize;
    let b0 = b as usize;
    let Some(a1) = a0.checked_add(a_bytes) else {
        return true;
    };
    let Some(b1) = b0.checked_add(b_bytes) else {
        return true;
    };
    a0 < b1 && b0 < a1
}

fn write_usize_out(out: *mut usize, capacity: usize, values: &[usize]) -> i32 {
    if capacity < values.len() {
        return ERR_SHORT;
    }
    if !values.is_empty() {
        if !raw_span_is_valid(out, values.len()) {
            return ERR_ABI;
        }
        // SAFETY: `raw_span_is_valid` verified non-null, alignment, and non-overflowing
        // span, and the caller guarantees `out` points to `capacity >= values.len()`
        // writable `usize` slots disjoint from all input buffers.
        unsafe {
            ptr::copy_nonoverlapping(values.as_ptr(), out, values.len());
        }
    }
    OK
}

/// C ABI two-pass surface-pair planner.
///
/// Writes the required pair count to `*out_count`. Each pair occupies 2 `usize`
/// slots `[i, j]` in `out_pairs` (so `out_pairs` must hold at least `2 * capacity`
/// `usize` values). Never modifies `*out_count` on `ERR_ABI`.
///
/// # Safety
/// `out_count` must be a valid writable pointer; if `capacity > 0`, `out_pairs`
/// must point to `2 * capacity` writable `usize` slots disjoint from `out_count`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_plan_surface_pairs_v1(
    surface_count: usize,
    out_pairs: *mut usize,
    capacity: usize,
    out_count: *mut usize,
) -> i32 {
    if !raw_span_is_valid(out_count, 1) {
        return ERR_ABI;
    }
    let Some(out_slots) = capacity.checked_mul(2) else {
        return ERR_ABI;
    };
    if capacity > 0
        && (!raw_span_is_valid(out_pairs, out_slots)
            || ranges_overlap(out_pairs, out_slots, out_count, 1))
    {
        return ERR_ABI;
    }
    if surface_count > MAX_SURFACES {
        unsafe { *out_count = 0 };
        return ERR_INPUT;
    }
    let Some(pair_count) = surface_count
        .checked_mul(surface_count.saturating_sub(1))
        .map(|n| n / 2)
    else {
        unsafe { *out_count = 0 };
        return ERR_INPUT;
    };
    unsafe { *out_count = pair_count };
    if capacity < pair_count {
        return ERR_SHORT;
    }
    if pair_count == 0 {
        return OK;
    }
    let pairs = match plan_surface_pairs(surface_count) {
        Ok(p) => p,
        Err(err) => {
            unsafe { *out_count = 0 };
            return err.code();
        }
    };
    let Some(flat_len) = pairs.len().checked_mul(2) else {
        return ERR_ABI;
    };
    let mut flat = Vec::with_capacity(flat_len);
    for (i, j) in pairs {
        flat.push(i);
        flat.push(j);
    }
    write_usize_out(out_pairs, out_slots, &flat)
}

/// C ABI two-pass section-edge validator and canonical ordering planner.
///
/// Never modifies `*out_count` on `ERR_ABI`.
///
/// # Safety
/// Every non-empty input slice must point to valid readable memory of the
/// corresponding length (`count` for `kinds`/`degrees`/`pole_counts`/`closed`,
/// `3 * count` for `starts`/`ends`/`mids`). `out_count` must be writable, and
/// if `capacity > 0`, `out_order` must point to `capacity` writable `usize` slots
/// disjoint from `out_count` and all input buffers.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_order_section_edges_v1(
    kinds: *const u32,
    degrees: *const u32,
    pole_counts: *const u32,
    closed: *const u8,
    starts: *const f64,
    ends: *const f64,
    mids: *const f64,
    count: usize,
    out_order: *mut usize,
    capacity: usize,
    out_count: *mut usize,
) -> i32 {
    if !raw_span_is_valid(out_count, 1) {
        return ERR_ABI;
    }
    if capacity > 0
        && (!raw_span_is_valid(out_order, capacity)
            || ranges_overlap(out_order, capacity, out_count, 1))
    {
        return ERR_ABI;
    }
    if count > MAX_SECTION_EDGES {
        unsafe { *out_count = 0 };
        return ERR_INPUT;
    }
    let Some(coord_len) = count.checked_mul(3) else {
        unsafe { *out_count = 0 };
        return ERR_INPUT;
    };
    let (
        Some(kinds_s),
        Some(degrees_s),
        Some(poles_s),
        Some(closed_s),
        Some(starts_s),
        Some(ends_s),
        Some(mids_s),
    ) = (
        unsafe { checked_slice(kinds, count) },
        unsafe { checked_slice(degrees, count) },
        unsafe { checked_slice(pole_counts, count) },
        unsafe { checked_slice(closed, count) },
        unsafe { checked_slice(starts, coord_len) },
        unsafe { checked_slice(ends, coord_len) },
        unsafe { checked_slice(mids, coord_len) },
    )
    else {
        return ERR_ABI;
    };

    if count > 0
        && (ranges_overlap(out_count, 1, kinds, count)
            || ranges_overlap(out_count, 1, degrees, count)
            || ranges_overlap(out_count, 1, pole_counts, count)
            || ranges_overlap(out_count, 1, closed, count)
            || ranges_overlap(out_count, 1, starts, coord_len)
            || ranges_overlap(out_count, 1, ends, coord_len)
            || ranges_overlap(out_count, 1, mids, coord_len)
            || (capacity > 0
                && (ranges_overlap(out_order, capacity, kinds, count)
                    || ranges_overlap(out_order, capacity, degrees, count)
                    || ranges_overlap(out_order, capacity, pole_counts, count)
                    || ranges_overlap(out_order, capacity, closed, count)
                    || ranges_overlap(out_order, capacity, starts, coord_len)
                    || ranges_overlap(out_order, capacity, ends, coord_len)
                    || ranges_overlap(out_order, capacity, mids, coord_len))))
    {
        return ERR_ABI;
    }

    let mut edges = Vec::with_capacity(count);
    for i in 0..count {
        if closed_s[i] > 1 {
            unsafe { *out_count = 0 };
            return ERR_INPUT;
        }
        let base = 3 * i;
        edges.push(SectionEdgeDescriptor {
            kind: kinds_s[i],
            degree: degrees_s[i],
            pole_count: poles_s[i],
            closed: closed_s[i] == 1,
            start: [starts_s[base], starts_s[base + 1], starts_s[base + 2]],
            end: [ends_s[base], ends_s[base + 1], ends_s[base + 2]],
            mid: [mids_s[base], mids_s[base + 1], mids_s[base + 2]],
        });
    }

    let order = match order_section_edges(&edges) {
        Ok(o) => o,
        Err(err) => {
            unsafe { *out_count = 0 };
            return err.code();
        }
    };
    unsafe { *out_count = order.len() };
    write_usize_out(out_order, capacity, &order)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::FRAC_1_SQRT_2;

    fn desc(
        kind: u32,
        degree: u32,
        pole_count: u32,
        closed: bool,
        start: [f64; 3],
        end: [f64; 3],
        mid: [f64; 3],
    ) -> SectionEdgeDescriptor {
        SectionEdgeDescriptor {
            kind,
            degree,
            pole_count,
            closed,
            start,
            end,
            mid,
        }
    }

    #[test]
    fn plan_pairs_small_counts() {
        assert_eq!(plan_surface_pairs(0).unwrap(), vec![]);
        assert_eq!(plan_surface_pairs(1).unwrap(), vec![]);
        assert_eq!(plan_surface_pairs(2).unwrap(), vec![(0, 1)]);
        assert_eq!(plan_surface_pairs(3).unwrap(), vec![(0, 1), (0, 2), (1, 2)]);
        assert_eq!(
            plan_surface_pairs(4).unwrap(),
            vec![(0, 1), (0, 2), (0, 3), (1, 2), (1, 3), (2, 3)]
        );
    }

    #[test]
    fn plan_pairs_refuses_excessive_count() {
        assert_eq!(
            plan_surface_pairs(MAX_SURFACES + 1),
            Err(SectionPolicyError::InvalidInput)
        );
    }

    #[test]
    fn refuses_polylines_and_degree1_multi_pole_nurbs() {
        let poly = desc(
            EDGE_KIND_POLYLINE,
            1,
            12,
            true,
            [5.0, 0.0, 4.0],
            [5.0, 0.0, 4.0],
            [-5.0, 0.0, 4.0],
        );
        assert_eq!(
            order_section_edges(&[poly]),
            Err(SectionPolicyError::PolylineRefused)
        );

        let deg1_nurbs = desc(
            EDGE_KIND_NURBS,
            1,
            20,
            true,
            [5.0, 0.0, 4.0],
            [5.0, 0.0, 4.0],
            [-5.0, 0.0, 4.0],
        );
        assert_eq!(
            order_section_edges(&[deg1_nurbs]),
            Err(SectionPolicyError::PolylineRefused)
        );

        let bad_line = desc(
            EDGE_KIND_LINE,
            1,
            3,
            false,
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.5, 0.0, 0.0],
        );
        assert_eq!(
            order_section_edges(&[bad_line]),
            Err(SectionPolicyError::PolylineRefused)
        );
    }

    #[test]
    fn admits_exact_circle_arc_nurbs_and_straight_line() {
        let edges = vec![
            desc(
                EDGE_KIND_LINE,
                1,
                2,
                false,
                [0.0, 0.0, 0.0],
                [10.0, 0.0, 0.0],
                [5.0, 0.0, 0.0],
            ),
            desc(
                EDGE_KIND_CIRCLE,
                2,
                7,
                true,
                [5.0, 0.0, 4.0],
                [5.0, 0.0, 4.0],
                [-5.0, 0.0, 4.0],
            ),
            desc(
                EDGE_KIND_NURBS,
                3,
                18,
                true,
                [0.0, 4.0, 3.0],
                [0.0, 4.0, 3.0],
                [0.0, 5.0, 0.0],
            ),
            desc(
                EDGE_KIND_ARC,
                2,
                3,
                false,
                [1.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [FRAC_1_SQRT_2, FRAC_1_SQRT_2, 0.0],
            ),
        ];
        let order = order_section_edges(&edges).unwrap();
        // Closed curves (indices 2 and 1) come before open curves (indices 0 and 3).
        assert_eq!(order, vec![2, 1, 0, 3]);
    }

    #[test]
    fn refuses_non_finite_coordinates() {
        let bad = desc(
            EDGE_KIND_CIRCLE,
            2,
            7,
            true,
            [f64::NAN, 0.0, 4.0],
            [5.0, 0.0, 4.0],
            [-5.0, 0.0, 4.0],
        );
        assert_eq!(
            order_section_edges(&[bad]),
            Err(SectionPolicyError::InvalidInput)
        );
    }

    #[test]
    fn ordering_is_permutation_invariant() {
        let a = desc(
            EDGE_KIND_NURBS,
            3,
            16,
            true,
            [0.0, -4.0, 3.0],
            [0.0, -4.0, 3.0],
            [0.0, -5.0, 0.0],
        );
        let b = desc(
            EDGE_KIND_NURBS,
            3,
            16,
            true,
            [0.0, 4.0, 3.0],
            [0.0, 4.0, 3.0],
            [0.0, 5.0, 0.0],
        );
        let o1 = order_section_edges(&[a, b]).unwrap();
        let o2 = order_section_edges(&[b, a]).unwrap();
        assert_eq!(o1, vec![0, 1]);
        assert_eq!(o2, vec![1, 0]);
    }

    #[test]
    fn ffi_two_pass_pairs_and_edges() {
        let mut count = 99usize;
        let code =
            unsafe { narwhal_pure_core_plan_surface_pairs_v1(3, ptr::null_mut(), 0, &mut count) };
        assert_eq!(code, ERR_SHORT);
        assert_eq!(count, 3);

        let mut buf = [0usize; 6];
        let code =
            unsafe { narwhal_pure_core_plan_surface_pairs_v1(3, buf.as_mut_ptr(), 3, &mut count) };
        assert_eq!(code, OK);
        assert_eq!(count, 3);
        assert_eq!(buf, [0, 1, 0, 2, 1, 2]);

        let kinds = [EDGE_KIND_LINE, EDGE_KIND_CIRCLE];
        let degrees = [1u32, 2u32];
        let poles = [2u32, 7u32];
        let closed = [0u8, 1u8];
        let starts = [0.0, 0.0, 0.0, 5.0, 0.0, 4.0];
        let ends = [1.0, 0.0, 0.0, 5.0, 0.0, 4.0];
        let mids = [0.5, 0.0, 0.0, -5.0, 0.0, 4.0];
        let mut out_count = 0usize;
        let code = unsafe {
            narwhal_pure_core_order_section_edges_v1(
                kinds.as_ptr(),
                degrees.as_ptr(),
                poles.as_ptr(),
                closed.as_ptr(),
                starts.as_ptr(),
                ends.as_ptr(),
                mids.as_ptr(),
                2,
                ptr::null_mut(),
                0,
                &mut out_count,
            )
        };
        assert_eq!(code, ERR_SHORT);
        assert_eq!(out_count, 2);

        let mut order = [0usize; 2];
        let code = unsafe {
            narwhal_pure_core_order_section_edges_v1(
                kinds.as_ptr(),
                degrees.as_ptr(),
                poles.as_ptr(),
                closed.as_ptr(),
                starts.as_ptr(),
                ends.as_ptr(),
                mids.as_ptr(),
                2,
                order.as_mut_ptr(),
                2,
                &mut out_count,
            )
        };
        assert_eq!(code, OK);
        assert_eq!(out_count, 2);
        assert_eq!(order, [1, 0]);
    }

    #[test]
    fn ffi_safety_null_misaligned_overlap_and_errors() {
        // 1. Null / misaligned out_count and out_pairs in plan_surface_pairs_v1
        assert_eq!(
            unsafe {
                narwhal_pure_core_plan_surface_pairs_v1(3, ptr::null_mut(), 0, ptr::null_mut())
            },
            ERR_ABI
        );
        let mut raw_bytes = [0u8; 32];
        let misaligned = unsafe { raw_bytes.as_mut_ptr().add(1) } as *mut usize;
        assert_eq!(
            unsafe { narwhal_pure_core_plan_surface_pairs_v1(3, ptr::null_mut(), 0, misaligned) },
            ERR_ABI
        );
        let mut sentinel = 77usize;
        // Null out_pairs with non-zero capacity must return ERR_ABI without clobbering *out_count
        assert_eq!(
            unsafe {
                narwhal_pure_core_plan_surface_pairs_v1(3, ptr::null_mut(), 3, &mut sentinel)
            },
            ERR_ABI
        );
        assert_eq!(sentinel, 77);
        // Misaligned out_pairs must return ERR_ABI without clobbering *out_count
        assert_eq!(
            unsafe { narwhal_pure_core_plan_surface_pairs_v1(3, misaligned, 1, &mut sentinel) },
            ERR_ABI
        );
        assert_eq!(sentinel, 77);
        // Overlapping out_pairs and out_count must return ERR_ABI without clobbering *out_count
        let mut shared = [55usize; 6];
        let code = unsafe {
            narwhal_pure_core_plan_surface_pairs_v1(3, shared.as_mut_ptr(), 3, &mut shared[2])
        };
        assert_eq!(code, ERR_ABI);
        assert_eq!(shared[2], 55);
        // O(1) size query for MAX_SURFACES works without allocating 8M pairs
        let mut big_count = 0usize;
        assert_eq!(
            unsafe {
                narwhal_pure_core_plan_surface_pairs_v1(
                    MAX_SURFACES,
                    ptr::null_mut(),
                    0,
                    &mut big_count,
                )
            },
            ERR_SHORT
        );
        assert_eq!(big_count, MAX_SURFACES * (MAX_SURFACES - 1) / 2);

        // 2. Null / misaligned / overlapping / invalid inputs in order_section_edges_v1
        let kinds = [EDGE_KIND_CIRCLE];
        let degrees = [2u32];
        let poles = [7u32];
        let closed = [1u8];
        let starts = [5.0, 0.0, 4.0];
        let ends = [5.0, 0.0, 4.0];
        let mids = [-5.0, 0.0, 4.0];
        let mut order = [0usize; 2];

        // Null out_count
        assert_eq!(
            unsafe {
                narwhal_pure_core_order_section_edges_v1(
                    kinds.as_ptr(),
                    degrees.as_ptr(),
                    poles.as_ptr(),
                    closed.as_ptr(),
                    starts.as_ptr(),
                    ends.as_ptr(),
                    mids.as_ptr(),
                    1,
                    order.as_mut_ptr(),
                    1,
                    ptr::null_mut(),
                )
            },
            ERR_ABI
        );

        // Null out_order with capacity > 0 (must not clobber *out_count)
        let mut oc = 88usize;
        assert_eq!(
            unsafe {
                narwhal_pure_core_order_section_edges_v1(
                    kinds.as_ptr(),
                    degrees.as_ptr(),
                    poles.as_ptr(),
                    closed.as_ptr(),
                    starts.as_ptr(),
                    ends.as_ptr(),
                    mids.as_ptr(),
                    1,
                    ptr::null_mut(),
                    1,
                    &mut oc,
                )
            },
            ERR_ABI
        );
        assert_eq!(oc, 88);

        // Null input pointer with count > 0 (must not clobber *out_count)
        assert_eq!(
            unsafe {
                narwhal_pure_core_order_section_edges_v1(
                    ptr::null(),
                    degrees.as_ptr(),
                    poles.as_ptr(),
                    closed.as_ptr(),
                    starts.as_ptr(),
                    ends.as_ptr(),
                    mids.as_ptr(),
                    1,
                    order.as_mut_ptr(),
                    1,
                    &mut oc,
                )
            },
            ERR_ABI
        );
        assert_eq!(oc, 88);

        // Overlapping out_order and out_count
        let mut overlap_out = [99usize; 2];
        assert_eq!(
            unsafe {
                narwhal_pure_core_order_section_edges_v1(
                    kinds.as_ptr(),
                    degrees.as_ptr(),
                    poles.as_ptr(),
                    closed.as_ptr(),
                    starts.as_ptr(),
                    ends.as_ptr(),
                    mids.as_ptr(),
                    1,
                    overlap_out.as_mut_ptr(),
                    2,
                    &mut overlap_out[1],
                )
            },
            ERR_ABI
        );
        assert_eq!(overlap_out[1], 99);

        // Overlapping out_order and input buffer (`kinds`)
        let mut buf_u32 = [EDGE_KIND_CIRCLE; 4];
        assert_eq!(
            unsafe {
                narwhal_pure_core_order_section_edges_v1(
                    buf_u32.as_ptr(),
                    degrees.as_ptr(),
                    poles.as_ptr(),
                    closed.as_ptr(),
                    starts.as_ptr(),
                    ends.as_ptr(),
                    mids.as_ptr(),
                    1,
                    buf_u32.as_mut_ptr() as *mut usize,
                    1,
                    &mut oc,
                )
            },
            ERR_ABI
        );
        assert_eq!(oc, 88);

        // Overlapping out_count and input buffer (`starts`)
        let mut f_buf = [5.0f64, 0.0, 4.0];
        assert_eq!(
            unsafe {
                narwhal_pure_core_order_section_edges_v1(
                    kinds.as_ptr(),
                    degrees.as_ptr(),
                    poles.as_ptr(),
                    closed.as_ptr(),
                    f_buf.as_ptr(),
                    ends.as_ptr(),
                    mids.as_ptr(),
                    1,
                    order.as_mut_ptr(),
                    1,
                    f_buf.as_mut_ptr() as *mut usize,
                )
            },
            ERR_ABI
        );

        // closed > 1 -> ERR_INPUT
        let bad_closed = [2u8];
        let mut out_c = 77usize;
        assert_eq!(
            unsafe {
                narwhal_pure_core_order_section_edges_v1(
                    kinds.as_ptr(),
                    degrees.as_ptr(),
                    poles.as_ptr(),
                    bad_closed.as_ptr(),
                    starts.as_ptr(),
                    ends.as_ptr(),
                    mids.as_ptr(),
                    1,
                    order.as_mut_ptr(),
                    1,
                    &mut out_c,
                )
            },
            ERR_INPUT
        );
        assert_eq!(out_c, 0);

        // Polyline kind -> ERR_POLYLINE
        let poly_kinds = [EDGE_KIND_POLYLINE];
        let poly_deg = [1u32];
        let mut out_p = 77usize;
        assert_eq!(
            unsafe {
                narwhal_pure_core_order_section_edges_v1(
                    poly_kinds.as_ptr(),
                    poly_deg.as_ptr(),
                    poles.as_ptr(),
                    closed.as_ptr(),
                    starts.as_ptr(),
                    ends.as_ptr(),
                    mids.as_ptr(),
                    1,
                    order.as_mut_ptr(),
                    1,
                    &mut out_p,
                )
            },
            ERR_POLYLINE
        );
        assert_eq!(out_p, 0);
    }
}
