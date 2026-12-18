//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! OURS: rotate or scale sub-object parts (faces, edges or vertices) of an exact OCCT solid
//! by a similarity, rebuilt topology-locally (`cpp/part_transform.inc`). Faces that move
//! with the parts are transformed exactly; each adjacent face is re-solved exactly (a plane
//! through its new boundary, a cylinder or cone between two coaxial circles) or the edit is
//! refused with a reason. Never tessellated, never refit.
use crate::document_master::is_similarity;
use crate::*;

extern "C" {
    fn narwhal_occt_adapter_part_transform(
        input: *const u8,
        length: usize,
        kind: u32,
        parts: *const u32,
        count: usize,
        matrix: *const f64,
        format: u32,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
        reason: *mut i32,
    ) -> i32;
}

/// Part kinds.
pub const PART_FACE: u32 = 1;
pub const PART_EDGE: u32 = 2;
pub const PART_VERTEX: u32 = 3;

/// Refusal reasons written to `reason` with `ERROR_POLICY_REFUSED`.
pub const REASON_NOT_SOLID: i32 = 1;
pub const REASON_PART_INDEX: i32 = 2;
pub const REASON_CURVED_EDGE: i32 = 3;
pub const REASON_NOT_PLANAR: i32 = 4;
pub const REASON_CURVED_FACE: i32 = 5;
pub const REASON_INVALID_RESULT: i32 = 6;
pub const REASON_INNER_LOOPS: i32 = 7;

/// The longest part list accepted.
pub const MAX_PARTS: usize = 1 << 16;

/// The one solid in `input` (BinTools) with the parts `parts[..count]` of `kind`
/// (`PART_FACE`/`PART_EDGE`/`PART_VERTEX`; 0-based `TopExp::MapShapes` order) moved by the
/// row-major 4x4 similarity `matrix` (world coordinates: to rotate or scale about a point
/// `p`, pass `T(p) * L * T(-p)`), written as BinTools at `format` (1..=4). Returns the byte
/// count (two-pass, as `cap_exact_v1`), `ERROR_INVALID_ARGUMENT` for a bad argument, an
/// empty list or a matrix that is not a similarity, or `ERROR_POLICY_REFUSED` with
/// `*reason` set to a `REASON_*` code. `*reason` is 0 otherwise.
/// # Safety
/// `input` readable for `length` bytes, `parts` for `count` u32, `matrix` for 16 f64,
/// `reason` writable; `output` writable for `capacity` bytes; spans must not overlap.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_part_transform_v1(
    input: *const u8,
    length: usize,
    kind: u32,
    parts: *const u32,
    count: usize,
    matrix: *const f64,
    format: u32,
    output: *mut u8,
    capacity: usize,
    reason: *mut i32,
) -> i64 {
    if !span_metadata_is_valid(reason.cast_const(), 1) {
        return ERROR_INVALID_ARGUMENT;
    }
    unsafe { reason.write(0) };
    if length == 0 || length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES || count > MAX_PARTS
    {
        return ERROR_LIMIT_EXCEEDED;
    }
    if count == 0
        || !(PART_FACE..=PART_VERTEX).contains(&kind)
        || !span_metadata_is_valid(input, length)
        || !span_metadata_is_valid(parts, count)
        || !span_metadata_is_valid(matrix, 16)
        || (capacity != 0 && !span_metadata_is_valid(output, capacity))
        || spans_overlap(input, length, output, capacity)
        || spans_overlap(parts.cast::<u8>(), count * 4, output, capacity)
        || !(1..=4).contains(&format)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    let m: [f64; 16] = unsafe { std::ptr::read_unaligned(matrix.cast::<[f64; 16]>()) };
    if m.iter().any(|v| !v.is_finite())
        || m[12] != 0.0
        || m[13] != 0.0
        || m[14] != 0.0
        || m[15] != 1.0
        || !is_similarity(&m)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut required = 0;
        let mut why = 0;
        let status = unsafe {
            narwhal_occt_adapter_part_transform(
                input,
                length,
                kind,
                parts,
                count,
                m.as_ptr(),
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
    use narwhal_detmath::DetMath;
    use std::f64::consts::PI;
    use std::ptr;

    extern "C" {
        fn narwhal_occt_adapter_cap_fixture(
            kind: u32,
            output: *mut u8,
            capacity: usize,
            required: *mut usize,
        ) -> i32;
        fn narwhal_occt_adapter_face_fingerprint(
            input: *const u8,
            length: usize,
            index: u32,
            out: *mut f64,
        ) -> i32;
    }

    fn make_box() -> Vec<u8> {
        let n =
            unsafe { narwhal_geometry_core_make_box_brep(10.0, 10.0, 10.0, ptr::null_mut(), 0) };
        let mut b = vec![0u8; n as usize];
        unsafe { narwhal_geometry_core_make_box_brep(10.0, 10.0, 10.0, b.as_mut_ptr(), b.len()) };
        b
    }

    /// `BRepPrimAPI_MakeCylinder(3, 5)`: faces lateral, top (z = 5), bottom.
    fn cylinder() -> Vec<u8> {
        let mut n = 0;
        unsafe { narwhal_occt_adapter_cap_fixture(3, ptr::null_mut(), 0, &mut n) };
        let mut b = vec![0u8; n];
        assert_eq!(
            unsafe { narwhal_occt_adapter_cap_fixture(3, b.as_mut_ptr(), n, &mut n) },
            0
        );
        b
    }

    fn summary(b: &[u8]) -> [f64; SUMMARY_VALUES] {
        let mut out = [0.0; SUMMARY_VALUES];
        let status = unsafe {
            narwhal_geometry_core_shape_summary_v1(b.as_ptr(), b.len(), out.as_mut_ptr())
        };
        assert_eq!(status, 0);
        out
    }

    fn fingerprints(b: &[u8]) -> Vec<[u64; 16]> {
        let mut all = Vec::new();
        for i in 0.. {
            let mut out = [0.0f64; 16];
            if unsafe {
                narwhal_occt_adapter_face_fingerprint(b.as_ptr(), b.len(), i, out.as_mut_ptr())
            } != 0
            {
                break;
            }
            all.push(out.map(f64::to_bits));
        }
        all
    }

    fn xform(b: &[u8], kind: u32, parts: &[u32], m: &[f64; 16]) -> Result<Vec<u8>, (i64, i32)> {
        let mut reason = -1;
        let call = |out: *mut u8, cap: usize, reason: &mut i32| unsafe {
            narwhal_geometry_core_part_transform_v1(
                b.as_ptr(),
                b.len(),
                kind,
                parts.as_ptr(),
                parts.len(),
                m.as_ptr(),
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
        assert_eq!(reason, 0);
        let mut out = vec![0u8; n as usize];
        assert_eq!(call(out.as_mut_ptr(), out.len(), &mut reason), n);
        Ok(out)
    }

    /// `T(p) * L * T(-p)` for a row-major 3x3 `l`.
    fn about(p: [f64; 3], l: [[f64; 3]; 3]) -> [f64; 16] {
        let mut m = [0.0; 16];
        for r in 0..3 {
            let lp: f64 = (0..3).map(|c| l[r][c] * p[c]).sum();
            m[4 * r..4 * r + 3].copy_from_slice(&l[r]);
            m[4 * r + 3] = p[r] - lp;
        }
        m[15] = 1.0;
        m
    }

    fn rot_x(a: f64) -> [[f64; 3]; 3] {
        let (s, c) = a.dsin_cos();
        [[1.0, 0.0, 0.0], [0.0, c, -s], [0.0, s, c]]
    }

    const SOLID: f64 = 2.0; // TopAbs_SOLID
    const PLANE: usize = 3; // 3 + GeomAbs_Plane
    const CYLINDER: usize = 4;
    const CONE: usize = 5;

    #[test]
    fn tilting_a_box_top_ten_degrees_keeps_a_valid_solid_of_six_planes() {
        let source = make_box();
        // BRepPrimAPI_MakeBox faces: Xmin, Xmax, Ymin, Ymax, Zmin, Zmax.
        let a = 10f64.to_radians();
        let out = xform(&source, PART_FACE, &[5], &about([5.0, 5.0, 10.0], rot_x(a))).unwrap();
        let s = summary(&out);
        assert_eq!(
            (s[0], s[1], s[2]),
            (SOLID, 1.0, 1.0),
            "valid airtight solid"
        );
        assert_eq!((s[PLANE], s[22]), (6.0, 6.0), "the side faces stay planar");
        // the YZ section is the quad (0,0) (10,0) (5+5c, 10+5s) (5-5c, 10-5s), extruded 10 in X
        let (sn, c) = a.dsin_cos();
        let q = [
            (0.0, 0.0),
            (10.0, 0.0),
            (5.0 + 5.0 * c, 10.0 + 5.0 * sn),
            (5.0 - 5.0 * c, 10.0 - 5.0 * sn),
        ];
        let area: f64 = (0..4)
            .map(|i| q[i].0 * q[(i + 1) % 4].1 - q[(i + 1) % 4].0 * q[i].1)
            .sum::<f64>()
            / 2.0;
        assert!(
            (s[21] - 10.0 * area).abs() < 1e-9,
            "{} vs {}",
            s[21],
            10.0 * area
        );
        let kept = fingerprints(&source)[4];
        assert!(
            fingerprints(&out).contains(&kept),
            "the bottom face is untouched"
        );
    }

    #[test]
    fn scaling_a_cylinder_cap_one_and_a_half_times_makes_an_exact_cone_side() {
        let s15 = [[1.5, 0.0, 0.0], [0.0, 1.5, 0.0], [0.0, 0.0, 1.5]];
        let out = xform(&cylinder(), PART_FACE, &[1], &about([0.0, 0.0, 5.0], s15)).unwrap();
        let s = summary(&out);
        assert_eq!(
            (s[0], s[1], s[2]),
            (SOLID, 1.0, 1.0),
            "valid airtight solid"
        );
        assert_eq!(
            (s[CONE], s[PLANE], s[CYLINDER], s[22]),
            (1.0, 2.0, 0.0, 3.0)
        );
        let frustum = PI * 5.0 / 3.0 * (9.0 + 3.0 * 4.5 + 4.5 * 4.5);
        assert!((s[21] - frustum).abs() < 1e-9, "{} vs {frustum}", s[21]);
    }

    #[test]
    fn edits_that_cannot_stay_exact_are_refused_by_reason() {
        let a = 10f64.to_radians();
        let (sn, c) = a.dsin_cos();
        let spin = [[c, -sn, 0.0], [sn, c, 0.0], [0.0, 0.0, 1.0]];
        let box_ = make_box();
        let refused = |e: Result<Vec<u8>, (i64, i32)>| e.unwrap_err();
        assert_eq!(
            refused(xform(
                &box_,
                PART_FACE,
                &[5],
                &about([5.0, 5.0, 10.0], spin)
            )),
            (ERROR_POLICY_REFUSED, REASON_NOT_PLANAR),
            "twisting the top makes the sides non-planar"
        );
        assert_eq!(
            refused(xform(
                &cylinder(),
                PART_FACE,
                &[1],
                &about([0.0, 0.0, 5.0], rot_x(a))
            )),
            (ERROR_POLICY_REFUSED, REASON_CURVED_FACE),
            "a tilted cap leaves no exact cylinder or cone"
        );
        let id = about(
            [0.0; 3],
            [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        );
        assert_eq!(
            refused(xform(&box_, PART_FACE, &[6], &id)),
            (ERROR_POLICY_REFUSED, REASON_PART_INDEX)
        );
        assert_eq!(
            refused(xform(&box_, PART_FACE, &[2, 2], &id)),
            (ERROR_POLICY_REFUSED, REASON_PART_INDEX)
        );
        assert_eq!(
            refused(xform(&box_, PART_FACE, &[], &id)).0,
            ERROR_INVALID_ARGUMENT
        );
        let mut shear = id;
        shear[1] = 0.5;
        assert_eq!(
            refused(xform(&box_, PART_FACE, &[5], &shear)).0,
            ERROR_INVALID_ARGUMENT
        );
    }
}
