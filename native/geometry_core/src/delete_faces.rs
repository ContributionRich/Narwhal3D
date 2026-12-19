//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! OURS: `DeleteFace` on an exact OCCT master. The chosen faces are removed and the rest
//! are returned, untouched, as ONE open shell master (a polysurface): the kept faces are the
//! source's own faces, never refit, healed or tessellated. A result OCCT's checker rejects
//! is refused (`ERROR_POLICY_REFUSED`), as are an empty, repeated or out-of-range choice
//! and a choice of every face.
use crate::*;

extern "C" {
    fn narwhal_occt_adapter_delete_faces(
        input: *const u8,
        length: usize,
        faces: *const u32,
        count: usize,
        format: u32,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
}

/// The longest face list accepted.
pub const MAX_FACES: usize = 1 << 16;

/// The master `input` (BinTools) without the faces `faces[..count]` -- 0-based indices in
/// `TopExp::MapShapes(TopAbs_FACE)` order -- as an open shell written as BinTools at
/// `format` (the document's bintools_format, 1..=4). Two-pass buffer contract as
/// `cap_exact_v1`: returns the byte count (with `capacity == 0`: the size needed), or a
/// negative core error; errors never publish partial output.
/// # Safety
/// `input` readable for `length` bytes, `faces` for `count` u32; `output` writable for
/// `capacity` bytes; the spans must not overlap.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_delete_faces_v1(
    input: *const u8,
    length: usize,
    faces: *const u32,
    count: usize,
    format: u32,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES || count > MAX_FACES
    {
        return ERROR_LIMIT_EXCEEDED;
    }
    if count == 0
        || !span_metadata_is_valid(input, length)
        || !span_metadata_is_valid(faces, count)
        || (capacity != 0 && !span_metadata_is_valid(output, capacity))
        || spans_overlap(input, length, output, capacity)
        || spans_overlap(faces.cast::<u8>(), count * 4, output, capacity)
        || !(1..=4).contains(&format)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut required = 0;
        let status = unsafe {
            narwhal_occt_adapter_delete_faces(
                input,
                length,
                faces,
                count,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document_master::{narwhal_geometry_core_shape_summary_v1, SUMMARY_VALUES};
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

    /// Every face of `b` as exact numbers (type, orientation, UV bounds, frame, radius).
    fn fingerprints(b: &[u8]) -> Vec<[u64; 16]> {
        let mut all = Vec::new();
        for i in 0.. {
            let mut out = [0.0f64; 16];
            let status = unsafe {
                narwhal_occt_adapter_face_fingerprint(b.as_ptr(), b.len(), i, out.as_mut_ptr())
            };
            if status != 0 {
                break;
            }
            all.push(out.map(f64::to_bits));
        }
        all
    }

    fn make_box() -> Vec<u8> {
        let n = unsafe { narwhal_geometry_core_make_box_brep(2.0, 3.0, 4.0, ptr::null_mut(), 0) };
        let mut b = vec![0u8; n as usize];
        unsafe { narwhal_geometry_core_make_box_brep(2.0, 3.0, 4.0, b.as_mut_ptr(), b.len()) };
        b
    }

    /// `BRepPrimAPI_MakeCylinder(3, 5)`: faces lateral, top, bottom.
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

    fn delete(b: &[u8], faces: &[u32]) -> Result<Vec<u8>, i64> {
        let call = |out: *mut u8, cap: usize| unsafe {
            narwhal_geometry_core_delete_faces_v1(
                b.as_ptr(),
                b.len(),
                faces.as_ptr(),
                faces.len(),
                3,
                out,
                cap,
            )
        };
        let n = call(ptr::null_mut(), 0);
        if n < 0 {
            return Err(n);
        }
        let mut out = vec![0u8; n as usize];
        assert_eq!(call(out.as_mut_ptr(), out.len()), n);
        Ok(out)
    }

    const SHELL: f64 = 3.0; // TopAbs_SHELL
    const PLANE: usize = 3; // 3 + GeomAbs_Plane
    const CYLINDER: usize = 4; // 3 + GeomAbs_Cylinder

    #[test]
    fn a_box_without_its_top_is_five_exact_planes_and_not_airtight() {
        let source = make_box();
        let before = summary(&source);
        // BRepPrimAPI_MakeBox faces: Xmin, Xmax, Ymin, Ymax, Zmin, Zmax.
        let open = delete(&source, &[5]).unwrap();
        let s = summary(&open);
        assert_eq!(s[0], SHELL);
        assert_eq!(s[1], 1.0, "valid");
        assert_eq!(s[2], 0.0, "not airtight");
        assert_eq!(s[22], 5.0);
        assert_eq!(s[PLANE], 5.0, "five planes, no facets");
        assert!(s[21].is_nan(), "no volume for an open shell");
        assert_eq!(s[15..21], before[15..21], "the kept faces did not move");
    }

    #[test]
    fn a_cylinder_without_one_cap_keeps_its_exact_cylinder_face() {
        let open = delete(&cylinder(), &[1]).unwrap();
        let s = summary(&open);
        assert_eq!((s[0], s[1], s[2]), (SHELL, 1.0, 0.0));
        assert_eq!((s[CYLINDER], s[PLANE], s[22]), (1.0, 1.0, 2.0));
    }

    #[test]
    fn empty_repeated_out_of_range_and_every_face_are_refused() {
        let source = make_box();
        assert_eq!(delete(&source, &[]), Err(ERROR_INVALID_ARGUMENT));
        assert_eq!(delete(&source, &[2, 2]), Err(ERROR_POLICY_REFUSED));
        assert_eq!(delete(&source, &[6]), Err(ERROR_POLICY_REFUSED));
        assert_eq!(
            delete(&source, &[0, 1, 2, 3, 4, 5]),
            Err(ERROR_POLICY_REFUSED)
        );
    }

    #[test]
    fn every_kept_face_keeps_its_exact_surface_parameters_bit_for_bit() {
        for (source, gone) in [(make_box(), 5usize), (cylinder(), 1)] {
            let before = fingerprints(&source);
            let after = fingerprints(&delete(&source, &[gone as u32]).unwrap());
            let mut kept = before.clone();
            kept.remove(gone);
            assert_eq!(after.len(), kept.len());
            for face in &after {
                assert!(kept.contains(face), "a kept face changed: {face:?}");
            }
            assert!(!after.contains(&before[gone]), "the deleted face is gone");
        }
    }
}
