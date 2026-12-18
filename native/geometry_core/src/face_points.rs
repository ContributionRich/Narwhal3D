//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! OURS: control-point editing of a trimmed face (`cpp/face_points.inc`). The underlying NURBS
//! surface's control points move; the knots, and so the parameter domain, are unchanged, so
//! every trim keeps its exact 2D curve and the face is rebuilt on the new surface from them.
//! Never tessellated; a face whose trims cannot stay valid is refused with a reason.
use crate::*;

extern "C" {
    fn narwhal_occt_adapter_face_points(
        input: *const u8,
        length: usize,
        moves: *const f64,
        count: usize,
        format: u32,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
        reason: *mut i32,
    ) -> i32;
}

/// Refusal reasons written to `reason` with `ERROR_POLICY_REFUSED`.
pub const REASON_NOT_ONE_FACE: i32 = 1;
pub const REASON_SURFACE: i32 = 2;
pub const REASON_INDEX: i32 = 3;
pub const REASON_PARAMETERS: i32 = 4;
pub const REASON_TRIM: i32 = 5;
pub const REASON_INVALID_RESULT: i32 = 6;

/// The longest move list accepted.
pub const MAX_MOVES: usize = 1 << 16;

/// The one face in `input` (BinTools; a face, or a shell or compound holding one face) with
/// control points moved: `moves` holds `count` records of 5 doubles `[i, j, dx, dy, dz]`
/// (0-based control-point indices in U and V of the face's NURBS surface -- a plane is its
/// degree-1 NURBS over the face's UV box, 2 x 2 points -- and a world displacement). Trims
/// keep their exact 2D curves. Written as BinTools at `format` (1..=4), two-pass as
/// `cap_exact_v1`. `ERROR_INVALID_ARGUMENT` for a bad argument or an empty list;
/// `ERROR_POLICY_REFUSED` with `*reason` set to a `REASON_*` code; `*reason` is 0 otherwise.
/// # Safety
/// `input` readable for `length` bytes, `moves` for `5 * count` f64, `reason` writable;
/// `output` writable for `capacity` bytes; spans must not overlap.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_face_points_v1(
    input: *const u8,
    length: usize,
    moves: *const f64,
    count: usize,
    format: u32,
    output: *mut u8,
    capacity: usize,
    reason: *mut i32,
) -> i64 {
    if !span_metadata_is_valid(reason.cast_const(), 1) {
        return ERROR_INVALID_ARGUMENT;
    }
    unsafe { reason.write(0) };
    if length == 0 || length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES || count > MAX_MOVES
    {
        return ERROR_LIMIT_EXCEEDED;
    }
    if count == 0
        || !span_metadata_is_valid(input, length)
        || !span_metadata_is_valid(moves, 5 * count)
        || (capacity != 0 && !span_metadata_is_valid(output, capacity))
        || spans_overlap(input, length, output, capacity)
        || spans_overlap(moves.cast::<u8>(), 40 * count, output, capacity)
        || !(1..=4).contains(&format)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    let values = unsafe { std::slice::from_raw_parts(moves, 5 * count) };
    if values.iter().any(|v| !v.is_finite()) {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut required = 0;
        let mut why = 0;
        let status = unsafe {
            narwhal_occt_adapter_face_points(
                input,
                length,
                moves,
                count,
                format,
                output,
                capacity,
                &mut required,
                &mut why,
            )
        };
        unsafe { reason.write(why) };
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document_master::{narwhal_geometry_core_shape_summary_v1, SUMMARY_VALUES};
    use std::ptr;

    extern "C" {
        fn narwhal_occt_adapter_holed_plane_fixture(
            output: *mut u8,
            capacity: usize,
            required: *mut usize,
        ) -> i32;
        fn narwhal_occt_adapter_face_trims(input: *const u8, length: usize, out: *mut f64) -> i32;
    }

    fn holed() -> Vec<u8> {
        let mut n = 0;
        unsafe { narwhal_occt_adapter_holed_plane_fixture(ptr::null_mut(), 0, &mut n) };
        let mut b = vec![0u8; n];
        assert_eq!(
            unsafe { narwhal_occt_adapter_holed_plane_fixture(b.as_mut_ptr(), n, &mut n) },
            0
        );
        b
    }

    fn trims(b: &[u8]) -> [f64; 7] {
        let mut out = [0.0; 7];
        assert_eq!(
            unsafe { narwhal_occt_adapter_face_trims(b.as_ptr(), b.len(), out.as_mut_ptr()) },
            0
        );
        out
    }

    fn edit(b: &[u8], moves: &[[f64; 5]]) -> Result<Vec<u8>, (i64, i32)> {
        let mut reason = -1;
        let call = |out: *mut u8, cap: usize, reason: &mut i32| unsafe {
            narwhal_geometry_core_face_points_v1(
                b.as_ptr(),
                b.len(),
                moves.as_ptr().cast(),
                moves.len(),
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

    const PLANE: f64 = 0.0; // GeomAbs_Plane
    const BSPLINE: f64 = 6.0; // GeomAbs_BSplineSurface

    #[test]
    fn moving_a_corner_point_keeps_the_hole_an_exact_uv_circle() {
        let source = holed();
        let before = trims(&source);
        assert_eq!(before, [PLANE, 2.0, 1.0, 1.0, 5.0, 5.0, 2.0]);
        // the plane's degree-1 NURBS has 2 x 2 points; lift the (10, 10) corner by 3
        let after_bytes = edit(&source, &[[1.0, 1.0, 0.0, 0.0, 3.0]]).unwrap();
        let after = trims(&after_bytes);
        assert_eq!(after[0], BSPLINE, "the face is now a NURBS surface");
        assert_eq!(
            (after[1], after[2]),
            (2.0, 1.0),
            "outer loop and hole, valid"
        );
        assert_eq!(after[3], 1.0, "the hole is still one exact 2D circle");
        assert_eq!(
            after[4..7].iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            before[4..7].iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            "the same circle in UV, bit for bit"
        );
        let mut s = [0.0; SUMMARY_VALUES];
        assert_eq!(
            unsafe {
                narwhal_geometry_core_shape_summary_v1(
                    after_bytes.as_ptr(),
                    after_bytes.len(),
                    s.as_mut_ptr(),
                )
            },
            0
        );
        assert_eq!((s[1], s[22]), (1.0, 1.0), "one valid face");
        assert!(s[20] > 2.0 && s[20] < 3.0 + 1e-6, "lifted, z max {}", s[20]);
    }

    #[test]
    fn bad_indices_and_shapes_are_refused_by_reason() {
        let source = holed();
        assert_eq!(
            edit(&source, &[[2.0, 0.0, 0.0, 0.0, 1.0]]),
            Err((ERROR_POLICY_REFUSED, REASON_INDEX))
        );
        assert_eq!(
            edit(&source, &[[0.5, 0.0, 0.0, 0.0, 1.0]]),
            Err((ERROR_POLICY_REFUSED, REASON_INDEX))
        );
        assert_eq!(edit(&source, &[]).unwrap_err().0, ERROR_INVALID_ARGUMENT);
        let n = unsafe { narwhal_geometry_core_make_box_brep(1.0, 1.0, 1.0, ptr::null_mut(), 0) };
        let mut cube = vec![0u8; n as usize];
        unsafe {
            narwhal_geometry_core_make_box_brep(1.0, 1.0, 1.0, cube.as_mut_ptr(), n as usize)
        };
        assert_eq!(
            edit(&cube, &[[0.0, 0.0, 0.0, 0.0, 1.0]]),
            Err((ERROR_POLICY_REFUSED, REASON_NOT_ONE_FACE))
        );
    }
}
