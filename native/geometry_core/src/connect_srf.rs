//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! OURS: `ConnectSrf` on two exact single-face masters (`cpp/connect_srf.inc`): each planar
//! face extended past its picked straight edge to the exact line where the two planes meet
//! and trimmed there. Curved faces, curved edges and planes that cannot meet are refused by
//! reason (`ERROR_POLICY_REFUSED` with `*reason` set), never approximated.
use crate::*;

extern "C" {
    fn narwhal_occt_adapter_connect_srf(
        a: *const u8,
        a_length: usize,
        edge_a: u32,
        b: *const u8,
        b_length: usize,
        edge_b: u32,
        which: u32,
        format: u32,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
        reason: *mut i32,
    ) -> i32;
}

/// Refusal reasons written to `*reason` with `ERROR_POLICY_REFUSED`.
pub const REASON_NOT_PLANAR: i32 = 1;
pub const REASON_CANNOT_MEET: i32 = 2;
pub const REASON_EDGE_NOT_STRAIGHT: i32 = 3;
pub const REASON_CROSSES_EDGE: i32 = 4;
pub const REASON_NOT_ONE_FACE: i32 = 5;
pub const REASON_NO_SUCH_EDGE: i32 = 6;

/// Face `a` (BinTools, one face) extended past its edge `edge_a` and face `b` past `edge_b`
/// (0-based `TopExp::MapShapes(TopAbs_EDGE)` order) to the line where they meet, trimmed
/// there; `which` 0 writes `a`'s result, 1 `b`'s, as BinTools at `format` (1..=4). Two-pass
/// buffer contract as `delete_faces_v1`.
/// # Safety
/// `a`/`b` readable for their lengths; `output` writable for `capacity` bytes; `reason`
/// writable; the spans must not overlap.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_geometry_core_connect_srf_v1(
    a: *const u8,
    a_length: usize,
    edge_a: u32,
    b: *const u8,
    b_length: usize,
    edge_b: u32,
    which: u32,
    format: u32,
    output: *mut u8,
    capacity: usize,
    reason: *mut i32,
) -> i64 {
    if a_length == 0
        || b_length == 0
        || a_length > MAX_BUFFER_BYTES
        || b_length > MAX_BUFFER_BYTES
        || capacity > MAX_BUFFER_BYTES
    {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !span_metadata_is_valid(a, a_length)
        || !span_metadata_is_valid(b, b_length)
        || (capacity != 0 && !span_metadata_is_valid(output, capacity))
        || spans_overlap(a, a_length, output, capacity)
        || spans_overlap(b, b_length, output, capacity)
        || reason.is_null()
        || which > 1
        || !(1..=4).contains(&format)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut required = 0;
        let status = unsafe {
            narwhal_occt_adapter_connect_srf(
                a,
                a_length,
                edge_a,
                b,
                b_length,
                edge_b,
                which,
                format,
                output,
                capacity,
                &mut required,
                reason,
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
    fn narwhal_occt_adapter_connect_srf_fixture(
        kind: u32,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
}

/// Test-only (host suites): a ConnectSrf input face, BinTools v3 (see `connect_srf.inc`).
/// Returns the byte count (with `capacity == 0`: the size needed) or a negative error.
/// # Safety
/// `output` writable for `capacity` bytes.
#[cfg(any(test, feature = "test-fixtures"))]
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_connect_srf_fixture_v1(
    kind: u32,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if kind > 4 || capacity > MAX_BUFFER_BYTES || (capacity != 0 && output.is_null()) {
        return ERROR_INVALID_ARGUMENT;
    }
    let mut required = 0;
    let status =
        unsafe { narwhal_occt_adapter_connect_srf_fixture(kind, output, capacity, &mut required) };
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
        let n = unsafe { narwhal_geometry_core_connect_srf_fixture_v1(kind, ptr::null_mut(), 0) };
        assert!(n > 0);
        let mut b = vec![0u8; n as usize];
        assert_eq!(
            unsafe { narwhal_geometry_core_connect_srf_fixture_v1(kind, b.as_mut_ptr(), b.len()) },
            n
        );
        b
    }

    fn connect(a: &[u8], ea: u32, b: &[u8], eb: u32, which: u32) -> Result<Vec<u8>, (i64, i32)> {
        let mut reason = 0;
        let call = |out: *mut u8, cap: usize, reason: &mut i32| unsafe {
            narwhal_geometry_core_connect_srf_v1(
                a.as_ptr(),
                a.len(),
                ea,
                b.as_ptr(),
                b.len(),
                eb,
                which,
                3,
                out,
                cap,
                reason,
            )
        };
        let n = call(ptr::null_mut(), 0, &mut reason);
        if n < 0 {
            return Err((n, reason));
        }
        let mut out = vec![0u8; n as usize];
        assert_eq!(call(out.as_mut_ptr(), out.len(), &mut reason), n);
        Ok(out)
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

    /// Bounds (xmin, ymin, zmin, xmax, ymax, zmax): summary values 15..21.
    fn bounds(b: &[u8]) -> [f64; 6] {
        let s = summary(b);
        [s[15], s[16], s[17], s[18], s[19], s[20]]
    }

    /// The number of distinct edges of a BinTools shape.
    fn edge_count(b: &[u8]) -> u32 {
        unsafe { narwhal_occt_adapter_edge_count(b.as_ptr(), b.len()) as u32 }
    }

    fn close(a: [f64; 6], b: [f64; 6]) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() <= 1e-9)
    }

    /// Two perpendicular squares one unit apart: connecting A's x = 2 edge and B's z = 1
    /// edge extends A to x = 3 and B down to z = 0, meeting on the line x = 3, z = 0. Both
    /// stay one PLANE face.
    #[test]
    fn perpendicular_planes_meet_at_their_intersection_line() {
        let (a, b) = (fixture(0), fixture(1));
        let want_a = [0.0, 0.0, 0.0, 3.0, 2.0, 0.0];
        let want_b = [3.0, 0.0, 0.0, 3.0, 2.0, 3.0];
        let mut found = None;
        for ea in 0..edge_count(&a) {
            for eb in 0..edge_count(&b) {
                let (Ok(ra), Ok(rb)) = (connect(&a, ea, &b, eb, 0), connect(&a, ea, &b, eb, 1))
                else {
                    continue;
                };
                if close(bounds(&ra), want_a) && close(bounds(&rb), want_b) {
                    found = Some((ra, rb));
                }
            }
        }
        let (ra, rb) = found.expect("one edge pair meets on x = 3, z = 0");
        for r in [&ra, &rb] {
            let s = summary(r);
            assert_eq!(
                (s[1], s[3], s[22]),
                (1.0, 1.0, 1.0),
                "valid, one PLANE face"
            );
        }
    }

    /// A square crossing the other's plane is cut back to the line (z = 0), not extended.
    #[test]
    fn a_face_across_the_line_is_trimmed_to_it() {
        let (a, b) = (fixture(0), fixture(4));
        let mut trimmed = Vec::new();
        for ea in 0..edge_count(&a) {
            for eb in 0..edge_count(&b) {
                if let Ok(rb) = connect(&a, ea, &b, eb, 1) {
                    trimmed.push(bounds(&rb));
                }
            }
        }
        assert!(
            trimmed
                .iter()
                .any(|t| close(*t, [1.5, 0.0, 0.0, 1.5, 2.0, 1.0])),
            "{trimmed:?}"
        );
    }

    #[test]
    fn parallel_curved_and_bad_edges_are_refused_by_reason() {
        let (a, par, cyl, b) = (fixture(0), fixture(2), fixture(3), fixture(1));
        assert_eq!(
            connect(&a, 0, &par, 0, 0),
            Err((ERROR_POLICY_REFUSED, REASON_CANNOT_MEET))
        );
        assert_eq!(
            connect(&a, 0, &cyl, 0, 0),
            Err((ERROR_POLICY_REFUSED, REASON_NOT_PLANAR))
        );
        assert_eq!(
            connect(&a, 99, &b, 0, 0),
            Err((ERROR_POLICY_REFUSED, REASON_NO_SUCH_EDGE))
        );
        assert!(connect(&[1, 2, 3], 0, &b, 0, 0).is_err());
    }
}
