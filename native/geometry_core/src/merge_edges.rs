//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! OURS: `MergeEdge` on an exact OCCT master. Only the picked pair of adjacent edges is
//! joined into one exact edge (UnifySameDomain with every other vertex kept); the faces,
//! their surfaces and every other edge are untouched. A pair that is not adjacent, meets a
//! third edge at its joint, bounds different faces or is kinked is refused
//! (`ERROR_POLICY_REFUSED`) -- never approximated.
use crate::*;

extern "C" {
    fn narwhal_occt_adapter_merge_edges(
        input: *const u8,
        length: usize,
        a: u32,
        b: u32,
        format: u32,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
}

/// The master `input` (BinTools) with edges `a` and `b` -- 0-based indices in
/// `TopExp::MapShapes(TopAbs_EDGE)` order -- joined into one, written as BinTools at
/// `format` (1..=4). Two-pass buffer contract as `delete_faces_v1`.
/// # Safety
/// `input` readable for `length` bytes; `output` writable for `capacity` bytes; the spans
/// must not overlap.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_merge_edges_v1(
    input: *const u8,
    length: usize,
    a: u32,
    b: u32,
    format: u32,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !span_metadata_is_valid(input, length)
        || (capacity != 0 && !span_metadata_is_valid(output, capacity))
        || spans_overlap(input, length, output, capacity)
        || !(1..=4).contains(&format)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut required = 0;
        let status = unsafe {
            narwhal_occt_adapter_merge_edges(
                input,
                length,
                a,
                b,
                format,
                output,
                capacity,
                &mut required,
            )
        };
        if status == ADAPTER_OK || (status == ADAPTER_BUFFER_TOO_SMALL && capacity == 0) {
            if required > MAX_BUFFER_BYTES {
                ERROR_LIMIT_EXCEEDED
            } else {
                required as i64
            }
        } else if status == ADAPTER_BUFFER_TOO_SMALL {
            ERROR_BUFFER_TOO_SMALL
        } else {
            adapter_error(status)
        }
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

extern "C" {
    #[cfg(any(test, feature = "test-fixtures"))]
    fn narwhal_occt_adapter_merge_edges_fixture(
        kind: u32,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
}

/// Test-only (host suites): a MergeEdge input with one split edge, BinTools v3 -- kind 0
/// a 2x3x4 box with its (0,0,0)-(2,0,0) edge split at x=0.5. Returns the byte count
/// (with `capacity == 0`: the size needed) or a negative core error.
/// # Safety
/// `output` writable for `capacity` bytes.
#[cfg(any(test, feature = "test-fixtures"))]
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_merge_edges_fixture_v1(
    kind: u32,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if kind > 4 || capacity > MAX_BUFFER_BYTES || (capacity != 0 && output.is_null()) {
        return ERROR_INVALID_ARGUMENT;
    }
    let mut required = 0;
    let status =
        unsafe { narwhal_occt_adapter_merge_edges_fixture(kind, output, capacity, &mut required) };
    if status == ADAPTER_OK || (status == ADAPTER_BUFFER_TOO_SMALL && capacity == 0) {
        required as i64
    } else {
        adapter_error(status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document_master::{narwhal_geometry_core_shape_summary_v1, SUMMARY_VALUES};
    use std::ptr;

    extern "C" {
        fn narwhal_occt_adapter_edge_count(input: *const u8, length: usize) -> i32;
    }

    fn fixture(kind: u32) -> Vec<u8> {
        let mut n = 0;
        unsafe { narwhal_occt_adapter_merge_edges_fixture(kind, ptr::null_mut(), 0, &mut n) };
        let mut b = vec![0u8; n];
        assert_eq!(
            unsafe { narwhal_occt_adapter_merge_edges_fixture(kind, b.as_mut_ptr(), n, &mut n) },
            0
        );
        b
    }

    fn edges(b: &[u8]) -> i32 {
        unsafe { narwhal_occt_adapter_edge_count(b.as_ptr(), b.len()) }
    }

    fn summary(b: &[u8]) -> [f64; SUMMARY_VALUES] {
        let mut out = [0.0; SUMMARY_VALUES];
        assert_eq!(
            unsafe {
                narwhal_geometry_core_shape_summary_v1(b.as_ptr(), b.len(), out.as_mut_ptr())
            },
            0
        );
        out
    }

    fn merge(b: &[u8], a: u32, c: u32) -> Result<Vec<u8>, i64> {
        let call = |out: *mut u8, cap: usize| unsafe {
            narwhal_geometry_core_merge_edges_v1(b.as_ptr(), b.len(), a, c, 3, out, cap)
        };
        let n = call(ptr::null_mut(), 0);
        if n < 0 {
            return Err(n);
        }
        let mut out = vec![0u8; n as usize];
        assert_eq!(call(out.as_mut_ptr(), out.len()), n);
        Ok(out)
    }

    /// The first pair (i, j) the op accepts, with every refused pair counted.
    fn mergeable_pairs(b: &[u8]) -> Vec<(u32, u32, Vec<u8>)> {
        let n = edges(b) as u32;
        let mut found = Vec::new();
        for i in 0..n {
            for j in i + 1..n {
                if let Ok(out) = merge(b, i, j) {
                    found.push((i, j, out));
                }
            }
        }
        found
    }

    /// Faces by type, bounds and volume must not change; only the edge count drops by one.
    fn assert_same_geometry(before: &[u8], after: &[u8]) {
        let (s0, s1) = (summary(before), summary(after));
        assert_eq!(
            s0[..15],
            s1[..15],
            "shape kind, validity, airtightness and face types"
        );
        for k in 15..22 {
            if s0[k].is_nan() {
                assert!(s1[k].is_nan());
            } else {
                assert!(
                    (s0[k] - s1[k]).abs() <= 1e-9 * s0[k].abs().max(1.0),
                    "value {k}"
                );
            }
        }
        assert_eq!(s0[22], s1[22], "face count");
        assert_eq!(edges(after), edges(before) - 1, "exactly one edge fewer");
    }

    const PLANE: usize = 3;
    const CYLINDER: usize = 4;

    #[test]
    fn a_split_box_edge_merges_back_to_twelve_edges_airtight() {
        let source = fixture(0);
        assert_eq!(edges(&source), 13);
        let pairs = mergeable_pairs(&source);
        assert_eq!(pairs.len(), 1, "only the split pair can merge");
        let merged = &pairs[0].2;
        assert_same_geometry(&source, merged);
        let s = summary(merged);
        assert_eq!((s[1], s[2], s[PLANE], s[22]), (1.0, 1.0, 6.0, 6.0));
        assert!((s[21] - 24.0).abs() < 1e-9, "volume unchanged");
        assert_eq!(mergeable_pairs(merged).len(), 0, "already merged");
    }

    #[test]
    fn a_face_with_a_split_side_goes_from_five_edges_to_four() {
        let source = fixture(1);
        assert_eq!(edges(&source), 5);
        let pairs = mergeable_pairs(&source);
        assert_eq!(pairs.len(), 1);
        assert_same_geometry(&source, &pairs[0].2);
        assert_eq!(edges(&pairs[0].2), 4);
    }

    #[test]
    fn merging_one_split_side_leaves_the_other_split_side_alone() {
        let source = fixture(4);
        assert_eq!(edges(&source), 6);
        let pairs = mergeable_pairs(&source);
        assert_eq!(pairs.len(), 2, "each split side is its own pair");
        for (_, _, merged) in &pairs {
            assert_same_geometry(&source, merged);
            assert_eq!(
                mergeable_pairs(merged).len(),
                1,
                "the other side is still split"
            );
        }
    }

    #[test]
    fn a_split_cylinder_rim_merges_and_keeps_its_exact_cylinder_face() {
        let source = fixture(2);
        let before = edges(&source);
        let pairs = mergeable_pairs(&source);
        assert_eq!(
            pairs.len(),
            1,
            "only the split rim pair; the seam vertex is kept"
        );
        let merged = &pairs[0].2;
        assert_same_geometry(&source, merged);
        let s = summary(merged);
        assert_eq!((s[2], s[CYLINDER], s[PLANE]), (1.0, 1.0, 2.0));
        assert_eq!(edges(merged), before - 1);
    }

    #[test]
    fn kinked_repeated_out_of_range_and_garbage_are_refused() {
        let l_shape = fixture(3);
        assert_eq!(mergeable_pairs(&l_shape).len(), 0, "every corner is a kink");
        let source = fixture(0);
        assert_eq!(merge(&source, 0, 0), Err(ERROR_POLICY_REFUSED));
        assert_eq!(merge(&source, 0, 99), Err(ERROR_POLICY_REFUSED));
        assert!(merge(&[1, 2, 3], 0, 1).is_err(), "not a BinTools shape");
    }
}
