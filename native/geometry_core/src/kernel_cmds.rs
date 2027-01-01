//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! OURS: DraftAnglePoint and RemoveAllNakedMicroEdges on exact OCCT shapes
//! (`cpp/kernel_cmds.inc`). DraftAnglePoint solves on the exact surface: the point is the
//! surface's own, and its draft angle is the asked one within 1e-10 degrees, or it refuses.
//! RemoveAllNakedMicroEdges takes naked edges shorter than a tolerance out of their loops
//! with ShapeFix; surfaces, shared edges and the curves of every other edge stay as they are.
use crate::*;

/// Doubles in a DraftAnglePoint report: the point, its face (0-based), the angle reached,
/// and the refusal reason (0 none, 1 no face, 2 not reached near the point, 3 no normal).
pub const DRAFT_ANGLE_POINT_REPORT: usize = 6;
/// Doubles in a RemoveAllNakedMicroEdges report: edges removed, naked micro edges left, the
/// refusal reason (0 none, 1 no valid shape, 2 no faces).
pub const NAKED_MICRO_EDGES_REPORT: usize = 3;

extern "C" {
    fn narwhal_occt_adapter_draft_angle_point(
        input: *const u8,
        length: usize,
        near: *const f64,
        pull: *const f64,
        angle: f64,
        report: *mut f64,
    ) -> i32;
    fn narwhal_occt_adapter_remove_naked_micro_edges(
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

/// The point of the BinTools shape `input` nearest `near` (3 doubles) where the draft angle
/// to `pull` (3 doubles, not zero) is `angle` degrees (-90 < angle < 90). Returns 0, or a
/// negative core error; `report` is filled also on a refusal (-7).
/// # Safety
/// `input` readable for `length` bytes; `near` and `pull` readable for 3 doubles; `report`
/// writable for [`DRAFT_ANGLE_POINT_REPORT`] doubles.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_draft_angle_point_v1(
    input: *const u8,
    length: usize,
    near: *const f64,
    pull: *const f64,
    angle: f64,
    report: *mut f64,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    let report_bytes = DRAFT_ANGLE_POINT_REPORT * size_of::<f64>();
    if !span_metadata_is_valid(input, length)
        || !span_metadata_is_valid(near, 3)
        || !span_metadata_is_valid(pull, 3)
        || !span_metadata_is_valid(report.cast_const(), DRAFT_ANGLE_POINT_REPORT)
        || spans_overlap(input, length, report.cast(), report_bytes)
        || angle.is_nan()
        || angle.abs() >= 90.0
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let status = unsafe {
            narwhal_occt_adapter_draft_angle_point(input, length, near, pull, angle, report)
        };
        if status == ADAPTER_OK {
            0
        } else {
            adapter_error(status)
        }
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// The BinTools shape `input` without its naked edges shorter than `tolerance`, at `format`
/// (1..=4). Returns 0 when no edge was removed: the input stands as it is. Two-pass buffer
/// contract as `delete_faces_v1`; `report` is filled on every pass, also on a refusal.
/// # Safety
/// `input` readable for `length` bytes; `report` writable for [`NAKED_MICRO_EDGES_REPORT`]
/// doubles; `output` writable for `capacity` bytes; the spans must not overlap.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_remove_naked_micro_edges_v1(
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
    let report_bytes = NAKED_MICRO_EDGES_REPORT * size_of::<f64>();
    if !span_metadata_is_valid(input, length)
        || !span_metadata_is_valid(report.cast_const(), NAKED_MICRO_EDGES_REPORT)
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
            narwhal_occt_adapter_remove_naked_micro_edges(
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
    fn narwhal_occt_adapter_kernel_cmds_fixture(
        kind: u32,
        size: f64,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
}

/// Test-only (host suites), BinTools v3: kind 0 a planar square 10x10 whose outer loop has a
/// naked edge `size` long at its corner (0, 10) (none when `size` is 0), 1 a closed cone
/// whose side has a draft angle of 5 degrees to +z (r 3 at z 0, height 4), 2 a sphere r 2.
/// Returns the byte count (with `capacity == 0`: the size needed) or a negative core error.
/// # Safety
/// `output` writable for `capacity` bytes.
#[cfg(any(test, feature = "test-fixtures"))]
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_kernel_cmds_fixture_v1(
    kind: u32,
    size: f64,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if kind > 2 || capacity > MAX_BUFFER_BYTES || (capacity != 0 && output.is_null()) {
        return ERROR_INVALID_ARGUMENT;
    }
    let mut required = 0;
    let status = unsafe {
        narwhal_occt_adapter_kernel_cmds_fixture(kind, size, output, capacity, &mut required)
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

    fn fixture(kind: u32, size: f64) -> Vec<u8> {
        let call = |o: *mut u8, c: usize| unsafe {
            narwhal_geometry_core_kernel_cmds_fixture_v1(kind, size, o, c)
        };
        let n = call(ptr::null_mut(), 0);
        assert!(n > 0, "fixture {kind}: {n}");
        let mut b = vec![0u8; n as usize];
        assert_eq!(call(b.as_mut_ptr(), b.len()), n);
        b
    }

    type Point = Result<[f64; DRAFT_ANGLE_POINT_REPORT], (i64, [f64; DRAFT_ANGLE_POINT_REPORT])>;

    fn point(input: &[u8], near: [f64; 3], pull: [f64; 3], angle: f64) -> Point {
        let mut r = [f64::NAN; DRAFT_ANGLE_POINT_REPORT];
        let n = unsafe {
            narwhal_geometry_core_draft_angle_point_v1(
                input.as_ptr(),
                input.len(),
                near.as_ptr(),
                pull.as_ptr(),
                angle,
                r.as_mut_ptr(),
            )
        };
        if n == 0 {
            Ok(r)
        } else {
            Err((n, r))
        }
    }

    type Removed = Result<(Option<Vec<u8>>, [f64; NAKED_MICRO_EDGES_REPORT]), (i64, f64)>;

    fn remove(input: &[u8], tolerance: f64) -> Removed {
        let mut report = [f64::NAN; NAKED_MICRO_EDGES_REPORT];
        let mut call = |o: *mut u8, c: usize| {
            let n = unsafe {
                narwhal_geometry_core_remove_naked_micro_edges_v1(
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
            return Err((n, r[2]));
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

    /// The exact 3-D curves of every edge, sampled at 5 parameters each (edge_curves_v1 is
    /// not needed: the ends and middles of the edge chain records tell the curves apart).
    fn edge_ends(b: &[u8]) -> Vec<[f64; 6]> {
        let mut out = vec![0.0; 15 * 64];
        let n = unsafe {
            crate::exact_conversion::narwhal_geometry_core_edge_chain_records_v1(
                b.as_ptr(),
                b.len(),
                out.as_mut_ptr(),
                out.len(),
            )
        };
        assert!(n > 0, "{n}");
        (0..n as usize)
            .map(|k| std::array::from_fn(|c| out[15 * k + 3 + c]))
            .collect()
    }

    /// MEASURED (this test): the cone's side is reached at 5 degrees on the side itself, the
    /// point is on the exact cone (radius at its height), and the angle is exact.
    #[test]
    fn a_five_degree_cone_side_gives_a_point_on_the_side() {
        let cone = fixture(1, 0.0);
        let r = point(&cone, [3.2, 0.0, 1.0], [0., 0., 1.], 5.0).unwrap();
        let radius = 3.0 - r[2] * (5.0f64).to_radians().dtan();
        assert!(
            ((r[0] * r[0] + r[1] * r[1]).sqrt() - radius).abs() < 1e-9,
            "{r:?}"
        );
        assert!((r[4] - 5.0).abs() < 1e-10, "{r:?}");
        assert!(r[2] > 0.0 && r[2] < 4.0, "{r:?}");
    }

    /// A sphere: the point is at the latitude of the angle, z = r sin(angle), found by the
    /// steps from far off it.
    #[test]
    fn a_sphere_gives_the_latitude_of_the_angle() {
        let sphere = fixture(2, 0.0);
        for angle in [5.0, 30.0, -40.0] {
            let r = point(&sphere, [2.0, 0.3, 0.9], [0., 0., 1.], angle).unwrap();
            let want = 2.0 * angle.to_radians().dsin();
            assert!((r[2] - want).abs() < 1e-9, "{angle}: {r:?}");
            let len = (r[0] * r[0] + r[1] * r[1] + r[2] * r[2]).sqrt();
            assert!((len - 2.0).abs() < 1e-9, "{angle}: on the sphere {r:?}");
        }
    }

    /// A plane never reaches another angle; garbage is refused.
    #[test]
    fn an_angle_not_reached_is_refused() {
        let square = fixture(0, 0.0);
        let e = point(&square, [5., 5., 0.], [0., 0., 1.], 5.0).unwrap_err();
        assert_eq!((e.0, e.1[5]), (ERROR_POLICY_REFUSED, 2.0));
        let cone = fixture(1, 0.0);
        assert_eq!(
            point(&cone, [3., 0., 1.], [0., 0., 0.], 5.0).unwrap_err().0,
            ERROR_INVALID_ARGUMENT
        );
        assert_eq!(
            point(&cone, [3., 0., 1.], [0., 0., 1.], 90.0)
                .unwrap_err()
                .0,
            ERROR_INVALID_ARGUMENT
        );
        assert!(point(&[1, 2, 3], [0.; 3], [0., 0., 1.], 5.0).is_err());
    }

    /// Acceptance: the micro edge goes, the other edges keep their ends, and the face is
    /// still one valid planar face.
    #[test]
    fn a_micro_edge_in_the_outer_loop_is_removed() {
        let source = fixture(0, 1e-4);
        let before = edge_ends(&source);
        assert_eq!(before.len(), 5);
        let (made, r) = remove(&source, 1e-3).unwrap();
        let made = made.expect("one micro edge");
        assert_eq!(r, [1.0, 0.0, 0.0]);
        let after = edge_ends(&made);
        assert_eq!(after.len(), 4);
        let long: Vec<_> = before
            .into_iter()
            .filter(|e| ((e[0] - e[3]).dpowi(2) + (e[1] - e[4]).dpowi(2)).sqrt() > 1e-3)
            .collect();
        assert_eq!(long.len(), 4);
        for e in &long {
            assert!(after.contains(e), "{e:?} is kept exactly: {after:?}");
        }
        assert_eq!(summary(&made)[3], 1.0);
        assert_eq!(remove(&made, 1e-3).unwrap(), (None, [0.0; 3]));
    }

    /// Nothing below the tolerance, or no micro edge at all: no change.
    #[test]
    fn nothing_to_remove_leaves_the_shape() {
        assert_eq!(remove(&fixture(0, 0.0), 1e-3).unwrap(), (None, [0.0; 3]));
        assert_eq!(remove(&fixture(0, 1e-4), 1e-5).unwrap(), (None, [0.0; 3]));
        assert_eq!(remove(&fixture(1, 0.0), 1e-3).unwrap(), (None, [0.0; 3]));
        assert!(remove(&[1, 2, 3], 1e-3).is_err());
        assert_eq!(
            remove(&fixture(0, 1e-4), 0.0).unwrap_err().0,
            ERROR_INVALID_ARGUMENT
        );
    }
}
