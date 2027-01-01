//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! OURS: `EdgeContinuity` on exact OCCT shapes. The distance, the angle and the curvatures of
//! two faces along the edge they share, or along two naked edges beside each other, measured
//! on the faces' own surfaces. Nothing is changed.
use crate::*;

/// Doubles for each sample: the point on the first and on the other face (3 each), their
/// distance, the angle in radians by which the faces are not tangent there, their normal
/// curvatures across the edge (towards the same side), and 1 where these three are defined.
pub const EDGE_CONTINUITY_VALUES: usize = 11;
const MAX_SAMPLES: u32 = 10_000;

extern "C" {
    fn narwhal_occt_adapter_edge_continuity(
        input: *const u8,
        length: usize,
        a: u32,
        b: u32,
        shared: i32,
        samples: u32,
        output: *mut f64,
        reason: *mut u32,
    ) -> i32;
}

/// `input`: a BinTools compound of the picked object, or of the two picked objects. With
/// `shared` the two faces at edge `a` of its first part are compared, else the faces at the
/// naked edges `a` of its first and `b` of its last part (0-based `TopExp::MapShapes` order
/// in that part), at `samples` evenly spaced parameters of edge `a`, ends included. A
/// refusal (`ERROR_POLICY_REFUSED`) gives its `reason`: 1 no such edge, 2 the edge is not
/// between two faces, 3 the two edges are not both naked, 4 no exact curve or trim there.
/// # Safety
/// `input` readable for `length` bytes; `output` writable for `samples` times
/// [`EDGE_CONTINUITY_VALUES`] doubles, `reason` for one value; the spans must not overlap.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_edge_continuity_v1(
    input: *const u8,
    length: usize,
    a: u32,
    b: u32,
    shared: i32,
    samples: u32,
    output: *mut f64,
    reason: *mut u32,
) -> i32 {
    if length == 0 || length > MAX_BUFFER_BYTES || samples > MAX_SAMPLES {
        return ERROR_LIMIT_EXCEEDED as i32;
    }
    let count = samples as usize * EDGE_CONTINUITY_VALUES;
    let bytes = count * size_of::<f64>();
    if samples < 2
        || !span_metadata_is_valid(input, length)
        || !span_metadata_is_valid(output.cast_const(), count)
        || !span_metadata_is_valid(reason.cast_const(), 1)
        || spans_overlap(input, length, output.cast(), bytes)
        || spans_overlap(input, length, reason.cast(), size_of::<u32>())
        || spans_overlap(output.cast(), bytes, reason.cast(), size_of::<u32>())
    {
        return ERROR_INVALID_ARGUMENT as i32;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let status = unsafe {
            narwhal_occt_adapter_edge_continuity(
                input, length, a, b, shared, samples, output, reason,
            )
        };
        if status == ADAPTER_OK {
            0
        } else {
            adapter_error(status) as i32
        }
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE as i32)
}

extern "C" {
    #[cfg(any(test, feature = "test-fixtures"))]
    fn narwhal_occt_adapter_edge_continuity_fixture(
        kind: u32,
        size: f64,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
}

/// Test-only (host suites): a compound of faces to compare, BinTools v3 (the kinds are told
/// in cpp/edge_continuity.inc). Returns the byte count (with `capacity == 0`: the size
/// needed) or a negative core error.
/// # Safety
/// `output` writable for `capacity` bytes.
#[cfg(any(test, feature = "test-fixtures"))]
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_edge_continuity_fixture_v1(
    kind: u32,
    size: f64,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if capacity > MAX_BUFFER_BYTES || (capacity != 0 && output.is_null()) {
        return ERROR_INVALID_ARGUMENT;
    }
    let mut required = 0;
    let status = unsafe {
        narwhal_occt_adapter_edge_continuity_fixture(kind, size, output, capacity, &mut required)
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
    use std::f64::consts::FRAC_PI_2;

    const N: usize = 17;
    type Row = [f64; EDGE_CONTINUITY_VALUES];

    fn fixture(kind: u32, size: f64) -> Vec<u8> {
        let call = |o: *mut u8, c: usize| unsafe {
            narwhal_geometry_core_edge_continuity_fixture_v1(kind, size, o, c)
        };
        let n = call(ptr::null_mut(), 0);
        assert!(n > 0, "fixture {kind}: {n}");
        let mut b = vec![0u8; n as usize];
        assert_eq!(call(b.as_mut_ptr(), b.len()), n);
        b
    }

    /// The samples, or the refusal reason. `b`: none for the two faces of edge `a`.
    fn measure(input: &[u8], a: u32, b: Option<u32>) -> Result<Vec<Row>, u32> {
        let mut out = vec![[f64::NAN; EDGE_CONTINUITY_VALUES]; N];
        let mut reason = 99;
        let status = unsafe {
            narwhal_geometry_core_edge_continuity_v1(
                input.as_ptr(),
                input.len(),
                a,
                b.unwrap_or(a),
                i32::from(b.is_none()),
                N as u32,
                out.as_mut_ptr().cast(),
                &mut reason,
            )
        };
        match status {
            0 => Ok(out),
            s if i64::from(s) == ERROR_POLICY_REFUSED => Err(reason),
            s => panic!("status {s}"),
        }
    }

    fn most(rows: &[Row], of: impl Fn(&Row) -> f64) -> f64 {
        rows.iter().map(of).fold(f64::NEG_INFINITY, f64::max)
    }

    /// The pair of naked edges of the two parts that lie on each other.
    fn touching(input: &[u8]) -> Vec<Row> {
        let mut found = Vec::new();
        for a in 0..4 {
            for b in 0..4 {
                let rows = measure(input, a, Some(b)).unwrap();
                if most(&rows, |r| r[6]) < 1e-9 {
                    found.push(rows);
                }
            }
        }
        assert_eq!(found.len(), 1);
        found.remove(0)
    }

    #[test]
    fn every_edge_of_a_box_turns_by_a_right_angle() {
        let input = fixture(0, 0.0);
        for a in 0..12 {
            let rows = measure(&input, a, None).unwrap();
            for r in &rows {
                assert!(r[6] < 1e-12 && (r[7] - FRAC_PI_2).abs() < 1e-12, "{r:?}");
                assert_eq!((r[8].abs(), r[9].abs(), r[10]), (0.0, 0.0, 1.0));
                assert_eq!(r[..3], r[3..6]);
            }
            // The samples run from one end of the edge to the other.
            let long = |k: usize| (rows[N - 1][k] - rows[0][k]).abs();
            assert!([2.0, 3.0, 4.0].contains(&(long(0) + long(1) + long(2))));
        }
        assert_eq!(measure(&input, 12, None), Err(1));
    }

    #[test]
    fn a_fillet_is_tangent_and_bends_by_its_radius() {
        let input = fixture(1, 0.5);
        let mut tangent = 0;
        for a in 0..15 {
            let rows = measure(&input, a, None).unwrap();
            if most(&rows, |r| r[7]) > 1e-6 {
                continue;
            }
            tangent += 1;
            for r in &rows {
                let (flat, round) = (r[8].abs().min(r[9].abs()), r[8].abs().max(r[9].abs()));
                assert!(flat < 1e-9 && (round - 2.0).abs() < 1e-9, "{r:?}");
            }
        }
        assert_eq!(tangent, 2, "where the rounding meets the two flat faces");
    }

    #[test]
    fn two_planes_give_their_angle_whichever_way_they_face() {
        for kind in [2, 3] {
            for angle in [0.0, 0.3, 2.0] {
                let rows = touching(&fixture(kind, angle));
                for r in &rows {
                    assert!((r[7] - angle).abs() < 1e-7, "{kind}: {angle}: {r:?}");
                }
            }
        }
    }

    #[test]
    fn edges_apart_give_their_distance_and_one_naked_edge_no_other_face() {
        let input = fixture(4, 0.25);
        let near = (0..16).filter(|k| {
            let rows = measure(&input, k / 4, Some(k % 4)).unwrap();
            rows.iter().all(|r| (r[6] - 0.25).abs() < 1e-12)
        });
        assert_eq!(near.count(), 1);
        assert_eq!(measure(&input, 0, None), Err(2));
        assert_eq!(measure(&input, 0, Some(9)), Err(1));
        assert_eq!(measure(&fixture(0, 0.0), 0, Some(1)), Err(3));
    }

    /// A seam is between one face and itself: smooth, with the same curvature on both sides.
    #[test]
    fn a_seam_has_the_same_curvature_on_both_sides() {
        let input = fixture(5, 0.5);
        let smooth = (0..3).filter(|a| {
            let rows = measure(&input, *a, None).unwrap();
            rows.iter().all(|r| {
                r[7] < 1e-9 && (r[8] - r[9]).abs() < 1e-9 && (r[8].abs() - 2.0).abs() < 1e-9
            })
        });
        assert_eq!(smooth.count(), 1);
    }

    /// The side a surface bends to counts, not only how much.
    #[test]
    fn curvatures_have_the_side_they_bend_to() {
        for (kind, size, want) in [(6, 2.0, 0.5), (6, 1.0, 1.0), (7, 2.0, -0.5), (7, 1.0, -1.0)] {
            let rows = touching(&fixture(kind, size));
            for r in &rows {
                assert!(r[7] < 1e-7, "tangent: {r:?}");
                let turn = if r[8] > 0.0 { 1.0 } else { -1.0 };
                let (first, other) = (turn * r[8], turn * r[9]);
                assert!((first - 0.5).abs() < 1e-9, "{kind} {size}: {r:?}");
                assert!((other - want).abs() < 1e-9, "{kind} {size}: {r:?}");
            }
        }
    }

    #[test]
    fn garbage_is_refused() {
        let mut out = [0.0; 2 * EDGE_CONTINUITY_VALUES];
        let mut reason = 0;
        let mut call = |b: &[u8], n: u32| unsafe {
            narwhal_geometry_core_edge_continuity_v1(
                b.as_ptr(),
                b.len(),
                0,
                0,
                1,
                n,
                out.as_mut_ptr(),
                &mut reason,
            )
        };
        assert!(call(&[1, 2, 3], 2) < 0);
        assert_eq!(i64::from(call(&[1, 2, 3], 1)), ERROR_INVALID_ARGUMENT);
        assert_eq!(i64::from(call(&[], 2)), ERROR_LIMIT_EXCEEDED);
    }
}
