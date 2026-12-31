//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! OURS: `RebuildEdges` on exact OCCT shapes. An edge that lies farther from its faces than
//! the tolerance gets a new 3-D curve from the trims of those faces: exact on a plane and
//! along u or v, else approximated and counted as such. Surfaces, trims, topology and every
//! other edge stay as they are.
use crate::*;

/// Doubles in a report: edges with a new curve, their largest distance from the faces
/// before and after, how many of the new curves are approximations, the edges still farther
/// off than the tolerance, the largest distance of those, the refusal reason (0: none, 1: no
/// valid shape, 2: no faces), and the largest tolerance of the rebuilt edges and their ends.
pub const REBUILD_EDGES_REPORT: usize = 8;

extern "C" {
    fn narwhal_occt_adapter_rebuild_edges(
        input: *const u8,
        length: usize,
        tolerance: f64,
        format: u32,
        report: *mut f64,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
}

/// The BinTools shape `input` with its drifted edges rebuilt, at `format` (1..=4). Returns 0
/// when no edge got a new curve: the input stands as it is. Two-pass buffer contract as
/// `delete_faces_v1`; `report` is filled on every pass, also on a refusal.
/// # Safety
/// `input` readable for `length` bytes; `report` writable for [`REBUILD_EDGES_REPORT`]
/// doubles; `output` writable for `capacity` bytes; the spans must not overlap.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_rebuild_edges_v1(
    input: *const u8,
    length: usize,
    tolerance: f64,
    format: u32,
    report: *mut f64,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    let report_bytes = REBUILD_EDGES_REPORT * size_of::<f64>();
    if !span_metadata_is_valid(input, length)
        || !span_metadata_is_valid(report.cast_const(), REBUILD_EDGES_REPORT)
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
            narwhal_occt_adapter_rebuild_edges(
                input,
                length,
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
    fn narwhal_occt_adapter_rebuild_edges_fixture(
        kind: u32,
        off: f64,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
}

/// Test-only (host suites): a shape with an edge `off` its faces, BinTools v3 -- kind 0 a
/// box 2x3x4 whose upright edge at (2, 3) is moved along x, 1 a cylinder of radius 2 and
/// height 3 whose upper circle is moved up, 2 a piece of a cylinder wall with a slanted side,
/// 3 two squares that share an edge with trims `off` apart, 4 a planar disc, 5 and 6 a
/// piece of the wall with straight sides, as a cylinder and as a B-spline surface. Returns the byte count (with
/// `capacity == 0`: the size needed) or a negative core error.
/// # Safety
/// `output` writable for `capacity` bytes.
#[cfg(any(test, feature = "test-fixtures"))]
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_rebuild_edges_fixture_v1(
    kind: u32,
    off: f64,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if kind > 6 || capacity > MAX_BUFFER_BYTES || (capacity != 0 && output.is_null()) {
        return ERROR_INVALID_ARGUMENT;
    }
    let mut required = 0;
    let status = unsafe {
        narwhal_occt_adapter_rebuild_edges_fixture(kind, off, output, capacity, &mut required)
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
    use crate::exact_conversion::narwhal_geometry_core_tight_bbox_v1;

    const OFF: f64 = 0.01;

    fn fixture(kind: u32, off: f64) -> Vec<u8> {
        let call = |o: *mut u8, c: usize| unsafe {
            narwhal_geometry_core_rebuild_edges_fixture_v1(kind, off, o, c)
        };
        let n = call(ptr::null_mut(), 0);
        assert!(n > 0, "fixture {kind}: {n}");
        let mut b = vec![0u8; n as usize];
        assert_eq!(call(b.as_mut_ptr(), b.len()), n);
        b
    }

    type Report = [f64; REBUILD_EDGES_REPORT];
    type Rebuilt = Result<(Option<Vec<u8>>, Report), (i64, f64)>;

    /// The rebuilt shape (None: nothing to do) and the report.
    fn rebuild(input: &[u8], tolerance: f64) -> Rebuilt {
        let mut report = [f64::NAN; REBUILD_EDGES_REPORT];
        let mut call = |o: *mut u8, c: usize| {
            let n = unsafe {
                narwhal_geometry_core_rebuild_edges_v1(
                    input.as_ptr(),
                    input.len(),
                    tolerance,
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
            return Err((n, r[6]));
        }
        if n == 0 {
            return Ok((None, r));
        }
        let mut out = vec![0u8; n as usize];
        assert_eq!(call(out.as_mut_ptr(), out.len()), (n, r));
        Ok((Some(out), r))
    }

    fn summary(b: &[u8]) -> [f64; SUMMARY_VALUES] {
        let mut out = [0.0; SUMMARY_VALUES];
        let status = unsafe {
            narwhal_geometry_core_shape_summary_v1(b.as_ptr(), b.len(), out.as_mut_ptr())
        };
        assert_eq!(status, 0);
        out
    }

    /// The exact bounds: an edge that sticks out of its faces moves them.
    fn bounds(b: &[u8]) -> [f64; 6] {
        let mut out = [0.0; 6];
        let status = unsafe {
            narwhal_geometry_core_tight_bbox_v1(b.as_ptr(), b.len(), 0, out.as_mut_ptr())
        };
        assert_eq!(status, 0);
        out
    }

    fn near(a: &[f64], b: &[f64], within: f64) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() < within)
    }

    #[test]
    fn a_moved_box_edge_comes_back_onto_both_faces() {
        let source = fixture(0, OFF);
        let (made, r) = rebuild(&source, 1e-5).unwrap();
        let made = made.expect("an edge was off");
        assert_eq!((r[0], r[3], r[4]), (1.0, 0.0, 0.0), "one exact edge");
        assert!((r[1] - OFF).abs() < 1e-9 && r[2] < 1e-9, "{r:?}");
        assert!(r[7] <= 1e-7, "the corners are back too: {r:?}");
        let s = summary(&made);
        assert_eq!((s[1], s[2], s[3], s[22]), (1.0, 1.0, 6.0, 6.0));
        assert!(near(&bounds(&made), &[0., 0., 0., 2., 3., 4.], 1e-6));
        // Nothing is off any more, far below the tolerance.
        assert_eq!(rebuild(&made, 1e-9).unwrap(), (None, [0.0; 8]));
    }

    #[test]
    fn a_circle_comes_back_as_a_circle_on_both_faces() {
        let source = fixture(1, OFF);
        let (made, r) = rebuild(&source, 1e-5).unwrap();
        let made = made.expect("an edge was off");
        assert_eq!((r[0], r[3], r[4]), (1.0, 0.0, 0.0), "one exact edge");
        assert!(r[2] < 1e-9, "{r:?}");
        let s = summary(&made);
        assert_eq!((s[1], s[2], s[4]), (1.0, 1.0, 1.0), "one cylinder face");
        assert!(near(&bounds(&made), &[-2., -2., 0., 2., 2., 3.], 1e-6));
        let made = rebuild(&made, 1e-9).unwrap();
        assert_eq!(made, (None, [0.0; 8]));
    }

    /// One face alone: nothing but its own trim can give the curve.
    #[test]
    fn a_face_alone_gives_the_exact_curve_of_its_trim() {
        for kind in [4, 5, 6] {
            let (made, r) = rebuild(&fixture(kind, OFF), 1e-5).unwrap();
            assert_eq!(
                (r[0], r[3], r[4]),
                (1.0, 0.0, 0.0),
                "{kind}: one exact edge"
            );
            assert!(r[1] > 0.99 * OFF && r[2] < 1e-9, "{kind}: {r:?}");
            assert_eq!(summary(&made.unwrap())[1], 1.0, "{kind}");
        }
    }

    #[test]
    fn a_slanted_side_of_a_cylinder_is_approximated_and_counted() {
        let source = fixture(2, OFF);
        let (made, r) = rebuild(&source, 1e-5).unwrap();
        assert_eq!((r[0], r[3], r[4]), (1.0, 1.0, 0.0));
        assert!(
            (r[1] - OFF).abs() < 1e-5 && r[2] > 0.0 && r[2] < 5e-6,
            "{r:?}"
        );
        assert_eq!(summary(&made.unwrap())[1], 1.0);
    }

    #[test]
    fn edges_within_the_tolerance_stay_as_they_are() {
        for kind in [0, 1, 2, 4, 5, 6] {
            let source = fixture(kind, 0.0);
            assert_eq!(rebuild(&source, 1e-5).unwrap(), (None, [0.0; 8]), "{kind}");
            let source = fixture(kind, OFF);
            assert_eq!(rebuild(&source, 0.1).unwrap(), (None, [0.0; 8]), "{kind}");
        }
    }

    #[test]
    fn an_edge_whose_faces_are_apart_is_left_and_told() {
        let source = fixture(3, OFF);
        let (made, r) = rebuild(&source, 1e-5).unwrap();
        assert_eq!((made, r[0], r[4]), (None, 0.0, 1.0));
        assert!(r[5] > 0.4 * OFF && r[5] < 1.1 * OFF, "{r:?}");
    }

    #[test]
    fn garbage_and_bad_tolerances_are_refused() {
        assert!(rebuild(&[1, 2, 3], 1e-5).is_err());
        let source = fixture(0, OFF);
        for bad in [0.0, -1.0, f64::NAN] {
            assert_eq!(rebuild(&source, bad).unwrap_err().0, ERROR_INVALID_ARGUMENT);
        }
    }
}
