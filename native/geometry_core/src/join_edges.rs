//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! OURS: `JoinEdge` on exact OCCT shapes. Two picked naked edges become one shared edge
//! whose tolerance covers their measured separation; no surface, curve or trim is moved,
//! refitted or re-approximated. A pair that does not correspond over its whole length, a gap
//! as large as a neighbouring feature or an invalid result is refused by reason.
use crate::*;

/// Doubles in a report: the largest separation, the joined edge's tolerance, the naked
/// edges left, 1 for a closed solid, and the refusal reason (0: joined).
pub const JOIN_EDGES_REPORT: usize = 5;

extern "C" {
    fn narwhal_occt_adapter_join_edges(
        input: *const u8,
        length: usize,
        a: u32,
        b: u32,
        tolerance: f64,
        format: u32,
        report: *mut f64,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
}

/// `input`: a BinTools compound of the picked object, or of the two picked objects. Edge
/// `a` of its first part and edge `b` of its last (0-based `TopExp::MapShapes` order in
/// that part) joined into one surface, polysurface or solid, written as BinTools at
/// `format` (1..=4). `tolerance` is the document's: ends that slide along the other edge by
/// no more than it, or than the gap, still pair up. Two-pass buffer contract as
/// `delete_faces_v1`; `report` is filled on every pass, also on a refusal.
/// # Safety
/// `input` readable for `length` bytes; `report` writable for [`JOIN_EDGES_REPORT`] doubles;
/// `output` writable for `capacity` bytes; the spans must not overlap.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_join_edges_v1(
    input: *const u8,
    length: usize,
    a: u32,
    b: u32,
    tolerance: f64,
    format: u32,
    report: *mut f64,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    let report_bytes = JOIN_EDGES_REPORT * size_of::<f64>();
    if !span_metadata_is_valid(input, length)
        || !span_metadata_is_valid(report.cast_const(), JOIN_EDGES_REPORT)
        || !output_metadata_is_valid(output, capacity)
        || spans_overlap(input, length, output, capacity)
        || spans_overlap(input, length, report.cast(), report_bytes)
        || spans_overlap(report.cast(), report_bytes, output, capacity)
        || !(tolerance.is_finite() && tolerance > 0.0)
        || !(1..=4).contains(&format)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut required = 0;
        let status = unsafe {
            narwhal_occt_adapter_join_edges(
                input,
                length,
                a,
                b,
                tolerance,
                format,
                report,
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
    fn narwhal_occt_adapter_join_edges_fixture(
        kind: u32,
        gap: f64,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
}

/// Test-only (host suites): a compound with a pair of edges `gap` apart, BinTools v3 --
/// kind 0 two planar unit squares side by side. Returns the byte count (with
/// `capacity == 0`: the size needed) or a negative core error.
/// # Safety
/// `output` writable for `capacity` bytes.
#[cfg(any(test, feature = "test-fixtures"))]
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_join_edges_fixture_v1(
    kind: u32,
    gap: f64,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if kind > 8 || capacity > MAX_BUFFER_BYTES || (capacity != 0 && output.is_null()) {
        return ERROR_INVALID_ARGUMENT;
    }
    let mut required = 0;
    let status = unsafe {
        narwhal_occt_adapter_join_edges_fixture(kind, gap, output, capacity, &mut required)
    };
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
    use narwhal_detmath::DetMath;

    const GAP: f64 = 0.05;
    const TOL: f64 = 0.01;
    const PARTIAL: f64 = 3.0;

    fn fixture(kind: u32, gap: f64) -> Vec<u8> {
        let call = |o: *mut u8, c: usize| unsafe {
            narwhal_geometry_core_join_edges_fixture_v1(kind, gap, o, c)
        };
        let n = call(ptr::null_mut(), 0);
        assert!(n > 0, "fixture {kind}: {n}");
        let mut b = vec![0u8; n as usize];
        assert_eq!(call(b.as_mut_ptr(), b.len()), n);
        b
    }

    type Joined = (Vec<u8>, [f64; JOIN_EDGES_REPORT]);

    fn join(input: &[u8], a: u32, b: u32) -> Result<Joined, (i64, f64)> {
        let mut report = [f64::NAN; JOIN_EDGES_REPORT];
        let mut call = |o: *mut u8, c: usize| {
            let n = unsafe {
                narwhal_geometry_core_join_edges_v1(
                    input.as_ptr(),
                    input.len(),
                    a,
                    b,
                    TOL,
                    3,
                    report.as_mut_ptr(),
                    o,
                    c,
                )
            };
            (n, report)
        };
        let (n, r) = call(ptr::null_mut(), 0);
        if n < 0 {
            return Err((n, r[4]));
        }
        let mut out = vec![0u8; n as usize];
        assert_eq!(call(out.as_mut_ptr(), out.len()), (n, r));
        Ok((out, r))
    }

    fn summary(b: &[u8]) -> [f64; SUMMARY_VALUES] {
        let mut out = [0.0; SUMMARY_VALUES];
        let status = unsafe {
            narwhal_geometry_core_shape_summary_v1(b.as_ptr(), b.len(), out.as_mut_ptr())
        };
        assert_eq!(status, 0);
        out
    }

    /// Every pair (of up to `n` x `n` edges) that joins with a separation of about `gap`.
    fn joins(input: &[u8], n: u32, gap: f64) -> Vec<(u32, u32, Joined)> {
        let mut found = Vec::new();
        for a in 0..n {
            for b in 0..n {
                if let Ok(j) = join(input, a, b) {
                    if (j.1[0] - gap).abs() < 1e-9 {
                        found.push((a, b, j));
                    }
                }
            }
        }
        found
    }

    #[test]
    fn two_squares_apart_become_one_open_shell_with_the_gap_reported() {
        for kind in [0, 1] {
            let source = fixture(kind, GAP);
            let found = joins(&source, 4, GAP);
            assert_eq!(found.len(), 1, "kind {kind}: only the facing sides");
            let (_, _, (shape, r)) = &found[0];
            assert!((r[0] - GAP).abs() < 1e-9, "separation {}", r[0]);
            assert!(r[1] >= r[0] && r[1] < GAP * 1.001, "tolerance {}", r[1]);
            assert_eq!((r[2], r[3], r[4]), (6.0, 0.0, 0.0));
            let s = summary(shape);
            assert_eq!((s[1], s[3], s[22]), (1.0, 2.0, 2.0), "valid, two planes");
        }
    }

    #[test]
    fn an_overlap_of_only_a_part_is_refused() {
        for kind in [2, 3] {
            let source = fixture(kind, GAP);
            assert!(joins(&source, 4, GAP).is_empty(), "kind {kind}");
            let partial = (0..4)
                .flat_map(|a| (0..4).map(move |b| (a, b)))
                .filter(|&(a, b)| join(&source, a, b) == Err((ERROR_POLICY_REFUSED, PARTIAL)))
                .count();
            assert!(partial > 0, "kind {kind}: named a partial overlap");
        }
    }

    #[test]
    fn a_lid_joins_side_by_side_until_the_box_is_closed() {
        // The lid is one gap above the open box, or right on it: one join shares one side.
        for gap in [GAP, 0.0] {
            let source = fixture(4, gap);
            let found = joins(&source, 12, gap);
            assert_eq!(found.len(), 4, "each rim edge with the lid edge above it");
            let r = found[0].2 .1;
            assert_eq!(
                (r[2], r[3]),
                (6.0, 0.0),
                "three rim and three lid edges left"
            );
            // Then the other three in the one object that is left.
            let mut shape = found[0].2 .0.clone();
            let mut last = r;
            for _ in 0..3 {
                let pack = compound(&shape);
                let next = (0..15u32)
                    .flat_map(|a| (a + 1..15).map(move |b| (a, b)))
                    .filter_map(|(a, b)| join(&pack, a, b).ok())
                    .find(|j| (j.1[0] - gap).abs() < 1e-9)
                    .expect("another pair");
                assert_eq!(next.1[2], last[2] - 2.0);
                (shape, last) = next;
            }
            assert_eq!((last[2], last[3]), (0.0, 1.0), "a closed solid");
            let s = summary(&shape);
            assert_eq!((s[1], s[2], s[3], s[22]), (1.0, 1.0, 6.0, 6.0));
        }
    }

    /// `shape` alone in a compound.
    fn compound(shape: &[u8]) -> Vec<u8> {
        let mut input = (shape.len() as u64).to_le_bytes().to_vec();
        input.extend_from_slice(shape);
        let call = |o: *mut u8, c: usize| unsafe {
            crate::exact_conversion::narwhal_geometry_core_compound_v1(
                input.as_ptr(),
                input.len(),
                o,
                c,
            )
        };
        let n = call(ptr::null_mut(), 0);
        assert!(n > 0);
        let mut out = vec![0u8; n as usize];
        assert_eq!(call(out.as_mut_ptr(), out.len()), n);
        out
    }

    #[test]
    fn an_arc_joins_a_spline_edge_that_runs_at_another_speed() {
        let source = fixture(5, GAP);
        let found = joins(&source, 4, GAP);
        assert_eq!(found.len(), 1);
        let r = found[0].2 .1;
        assert!(
            r[1] >= GAP && r[1] < GAP * 1.01,
            "the trim follows: {}",
            r[1]
        );
        let s = summary(&found[0].2 .0);
        assert_eq!(
            (s[1], s[4], s[22]),
            (1.0, 1.0, 2.0),
            "the cylinder stays one"
        );
    }

    #[test]
    fn a_slit_in_one_wall_and_between_two_faces_of_one_surface_closes() {
        let slit = fixture(6, GAP);
        let chord = 4.0 * (GAP / 4.0).dsin();
        let found = joins(&slit, 4, chord);
        assert_eq!(found.len(), 2, "either edge first");
        let s = summary(&found[0].2 .0);
        assert_eq!((s[1], s[4], s[22]), (1.0, 1.0, 1.0));
        assert_eq!(found[0].2 .1[2], 2.0, "the two rims stay naked");

        let shell = fixture(7, GAP);
        let found = joins(&shell, 12, GAP);
        assert_eq!(found.len(), 2, "either edge first");
        let s = summary(&found[0].2 .0);
        assert_eq!((s[1], s[3], s[22]), (1.0, 3.0, 3.0));
    }

    #[test]
    fn wrong_edges_wide_gaps_and_garbage_are_refused_by_reason() {
        let slit = fixture(6, GAP);
        assert_eq!(join(&slit, 1, 1), Err((ERROR_POLICY_REFUSED, 1.0)));
        assert_eq!(join(&slit, 0, 99), Err((ERROR_POLICY_REFUSED, 1.0)));
        // An inner edge of the shell of three.
        let shell = fixture(7, GAP);
        let shared = (0..10).filter(|&a| join(&shell, a, (a + 1) % 10) == Err((-7, 2.0)));
        assert!(shared.count() > 0, "an edge of two faces is not naked");
        // Half a side apart: as large as the squares' own features.
        let wide = fixture(0, 0.5);
        assert!(joins(&wide, 4, 0.5).is_empty());
        let far = (0..16).filter(|k| join(&wide, k / 4, k % 4) == Err((-7, 4.0)));
        assert!(far.count() > 0, "named too far apart");
        assert!(join(&[1, 2, 3], 0, 1).is_err());
    }
}
