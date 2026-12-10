//! SDK conversion boundary: exact elementary support construction at shifted U seams.
//! Raw BinTools callers must isolate untrusted decoding; live SDK handles are serialized by the caller.
use crate::*;

extern "C" {
    fn narwhal_occt_adapter_nurbs_convert_seam_safe(
        input: *const u8,
        length: usize,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
    fn narwhal_occt_adapter_document_differences(
        a: *const u8,
        a_length: usize,
        b: *const u8,
        b_length: usize,
        mode: u32,
        flags: u32,
        volumes: *mut f64,
        support: *mut i32,
        detail: *mut i32,
        retried: *mut i32,
        converted: *mut i32,
    ) -> i32;
    fn narwhal_occt_adapter_face_covers_translated(
        face: *const u8,
        face_length: usize,
        boundary: *const u8,
        boundary_length: usize,
        vec: *const f64,
        covers: *mut i32,
    ) -> i32;
}

/// NURBS conversion without OCCT's periodic/angular seam segmentation defect.
/// # Safety
/// Input/output spans must be live, caller-owned, readable/writable and disjoint.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_nurbs_convert_seam_safe_v1(
    input: *const u8,
    length: usize,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !span_metadata_is_valid(input, length)
        || (capacity != 0 && !span_metadata_is_valid(output, capacity))
        || spans_overlap(input, length, output, capacity)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut required = 0;
        let status = unsafe {
            narwhal_occt_adapter_nurbs_convert_seam_safe(
                input,
                length,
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

/// Result of [`narwhal_geometry_core_document_differences_v1`].
#[repr(C)]
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct NarwhalDocumentDifferencesV1 {
    /// Mode 0: |volume(A - B)| and |volume(B - A)|.
    pub volumes: [f64; 2],
    /// Mode 1: 1 when neither difference leaves a face, edge or vertex.
    pub support: i32,
    /// Set with ERROR_POLICY_REFUSED: 1 invalid result after the NURBS retry, 2 NURBS
    /// conversion failed, 3 unrecognized open residual, 4 intersections failed, 5 Boolean failed.
    pub detail: i32,
    /// 1 when the shared pass was rejected and the NURBS retry ran.
    pub retried: i32,
    /// Faces of the retry's operand copies that are B-spline surfaces (conversion witness).
    pub converted: i32,
}

/// Test seam: treat the shared-filler pass as invalid.
pub const DOCUMENT_DIFFERENCES_FORCE_SHARED_INVALID: u32 = 1;
/// Test seam: the validity checker rejects every shape.
pub const DOCUMENT_DIFFERENCES_CHECKER_REJECTS: u32 = 2;

/// Exact correspondence proof for two live-shape BinTools serializations: both
/// non-destructive differences, with a single seam-safe NURBS retry on an invalid result.
/// `mode` 0 measures exclusive volumes, 1 proves open surface/edge/point support.
/// Returns 0, or a negative error; ERROR_POLICY_REFUSED carries `detail`.
/// # Safety
/// Input spans must be live and readable; `out` must point to one writable result.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_document_differences_v1(
    a: *const u8,
    a_length: usize,
    b: *const u8,
    b_length: usize,
    mode: u32,
    flags: u32,
    out: *mut NarwhalDocumentDifferencesV1,
) -> i64 {
    if a_length == 0 || b_length == 0 || a_length > MAX_BUFFER_BYTES || b_length > MAX_BUFFER_BYTES
    {
        return ERROR_LIMIT_EXCEEDED;
    }
    if mode > 1
        || flags > 3
        || out.is_null()
        || !(out as usize).is_multiple_of(std::mem::align_of::<NarwhalDocumentDifferencesV1>())
        || !span_metadata_is_valid(a, a_length)
        || !span_metadata_is_valid(b, b_length)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut result = NarwhalDocumentDifferencesV1::default();
        let status = unsafe {
            narwhal_occt_adapter_document_differences(
                a,
                a_length,
                b,
                b_length,
                mode,
                flags,
                result.volumes.as_mut_ptr(),
                &mut result.support,
                &mut result.detail,
                &mut result.retried,
                &mut result.converted,
            )
        };
        unsafe { out.write(result) };
        if status == ADAPTER_OK {
            0
        } else {
            adapter_error(status)
        }
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// Does `boundary` cover `face` translated by `vec` (three finite doubles)? Exact OCCT
/// common surface area, as `occt_backend.face_covers_translated_face` used to compute in
/// Python. Writes 1 or 0 to `covers` and returns 0, or a negative error.
/// # Safety
/// Input spans and `vec` (3 doubles) must be readable; `covers` must be one writable i32.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_face_covers_translated_v1(
    face: *const u8,
    face_length: usize,
    boundary: *const u8,
    boundary_length: usize,
    vec: *const f64,
    covers: *mut i32,
) -> i64 {
    if face_length == 0
        || boundary_length == 0
        || face_length > MAX_BUFFER_BYTES
        || boundary_length > MAX_BUFFER_BYTES
    {
        return ERROR_LIMIT_EXCEEDED;
    }
    if vec.is_null()
        || covers.is_null()
        || !(vec as usize).is_multiple_of(std::mem::align_of::<f64>())
        || !(covers as usize).is_multiple_of(std::mem::align_of::<i32>())
        || !span_metadata_is_valid(face, face_length)
        || !span_metadata_is_valid(boundary, boundary_length)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut result = 0i32;
        let status = unsafe {
            narwhal_occt_adapter_face_covers_translated(
                face,
                face_length,
                boundary,
                boundary_length,
                vec,
                &mut result,
            )
        };
        unsafe { covers.write(result) };
        if status == ADAPTER_OK {
            0
        } else {
            adapter_error(status)
        }
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

#[cfg(test)]
mod tests {
    use super::*;
    extern "C" {
        fn narwhal_occt_adapter_conversion_fixture(
            kind: u32,
            output: *mut u8,
            capacity: usize,
            required: *mut usize,
        ) -> i32;
        fn narwhal_occt_adapter_conversion_corner_error(
            input: *const u8,
            length: usize,
            converted: *const u8,
            converted_length: usize,
            error: *mut f64,
        ) -> i32;
    }
    #[test]
    fn angular_endpoint_loci_are_preserved_for_shifted_elementary_surfaces() {
        for kind in 0..4 {
            let mut n = 0;
            assert_eq!(
                unsafe {
                    narwhal_occt_adapter_conversion_fixture(kind, ptr::null_mut(), 0, &mut n)
                },
                1
            );
            let mut source = vec![0; n];
            assert_eq!(
                unsafe {
                    narwhal_occt_adapter_conversion_fixture(kind, source.as_mut_ptr(), n, &mut n)
                },
                0
            );
            let original = source.clone();
            let n = unsafe {
                narwhal_geometry_core_nurbs_convert_seam_safe_v1(
                    source.as_ptr(),
                    source.len(),
                    ptr::null_mut(),
                    0,
                )
            };
            assert!(n > 0, "fixture {kind}: {n}");
            let mut output = vec![0; n as usize];
            assert_eq!(
                unsafe {
                    narwhal_geometry_core_nurbs_convert_seam_safe_v1(
                        source.as_ptr(),
                        source.len(),
                        output.as_mut_ptr(),
                        output.len(),
                    )
                },
                n
            );
            let mut error = 0.;
            assert_eq!(
                unsafe {
                    narwhal_occt_adapter_conversion_corner_error(
                        source.as_ptr(),
                        source.len(),
                        output.as_ptr(),
                        output.len(),
                        &mut error,
                    )
                },
                0
            );
            assert!(error < 1e-12, "fixture {kind}: changed seam locus {error}");
            assert_eq!(source, original);
        }
    }
    #[test]
    fn transport_rejects_overlapping_null_and_oversize_spans() {
        let mut data = [0x5a; 8];
        unsafe {
            assert_eq!(
                narwhal_geometry_core_nurbs_convert_seam_safe_v1(
                    ptr::null(),
                    1,
                    ptr::null_mut(),
                    0
                ),
                ERROR_INVALID_ARGUMENT
            );
            assert_eq!(
                narwhal_geometry_core_nurbs_convert_seam_safe_v1(
                    ptr::null(),
                    MAX_BUFFER_BYTES + 1,
                    ptr::null_mut(),
                    0
                ),
                ERROR_LIMIT_EXCEEDED
            );
            assert_eq!(
                narwhal_geometry_core_nurbs_convert_seam_safe_v1(
                    data.as_ptr(),
                    data.len(),
                    data.as_mut_ptr(),
                    data.len()
                ),
                ERROR_INVALID_ARGUMENT
            );
        }
        assert_eq!(data, [0x5a; 8]);
    }

    fn box_bytes(dx: f64, dy: f64, dz: f64) -> Vec<u8> {
        let n =
            unsafe { crate::narwhal_geometry_core_make_box_brep(dx, dy, dz, ptr::null_mut(), 0) };
        assert!(n > 0);
        let mut out = vec![0; n as usize];
        assert_eq!(
            unsafe {
                crate::narwhal_geometry_core_make_box_brep(dx, dy, dz, out.as_mut_ptr(), out.len())
            },
            n
        );
        out
    }

    fn differences(
        a: &[u8],
        b: &[u8],
        mode: u32,
        flags: u32,
    ) -> (i64, NarwhalDocumentDifferencesV1) {
        let mut out = NarwhalDocumentDifferencesV1::default();
        let status = unsafe {
            narwhal_geometry_core_document_differences_v1(
                a.as_ptr(),
                a.len(),
                b.as_ptr(),
                b.len(),
                mode,
                flags,
                &mut out,
            )
        };
        (status, out)
    }

    #[test]
    fn exclusive_volumes_are_exact_both_ways() {
        // Independent oracle: the boxes share the origin, so B - A is 2*3*1 and A - B is empty.
        let (a, b) = (box_bytes(2., 3., 4.), box_bytes(2., 3., 5.));
        let (status, out) = differences(&a, &b, 0, 0);
        assert_eq!(status, 0);
        assert!(out.volumes[0].abs() < 1e-9, "{out:?}");
        assert!((out.volumes[1] - 6.0).abs() < 1e-9, "{out:?}");
        assert_eq!(out.retried, 0);
        let (status, out) = differences(&a, &a, 0, 0);
        assert_eq!((status, out.volumes), (0, [0.0, 0.0]));
    }

    #[test]
    fn invalid_shared_pass_retries_on_nurbs_copies_and_stays_a_proof() {
        let (a, b) = (box_bytes(2., 3., 4.), box_bytes(2., 3., 5.));
        let (status, out) = differences(&a, &a, 0, DOCUMENT_DIFFERENCES_FORCE_SHARED_INVALID);
        assert_eq!(
            (status, out.retried, out.converted, out.volumes),
            (0, 1, 12, [0.0, 0.0])
        );
        let (status, out) = differences(&a, &b, 0, DOCUMENT_DIFFERENCES_FORCE_SHARED_INVALID);
        assert_eq!((status, out.retried), (0, 1));
        assert!((out.volumes[1] - 6.0).abs() < 1e-9, "{out:?}");
        // A checker that rejects everything cannot be waived by the retry.
        let (status, out) = differences(&a, &b, 0, DOCUMENT_DIFFERENCES_CHECKER_REJECTS);
        assert_eq!(
            (status, out.detail, out.retried),
            (ERROR_POLICY_REFUSED, 2, 1)
        );
        // ...but an actually empty result is not invalid geometry.
        let (status, out) = differences(&a, &a, 0, DOCUMENT_DIFFERENCES_CHECKER_REJECTS);
        assert_eq!((status, out.volumes, out.retried), (0, [0.0, 0.0], 0));
    }

    #[test]
    fn open_support_mode_and_transport_refusals() {
        let (a, b) = (box_bytes(2., 3., 4.), box_bytes(2., 3., 5.));
        assert_eq!(
            differences(&a, &a, 1, 0),
            (
                0,
                NarwhalDocumentDifferencesV1 {
                    support: 1,
                    ..Default::default()
                }
            )
        );
        assert_eq!(differences(&a, &b, 1, 0).1.support, 0);
        assert_eq!(differences(&a, &b, 2, 0).0, ERROR_INVALID_ARGUMENT);
        assert_eq!(differences(&a, &b, 0, 4).0, ERROR_INVALID_ARGUMENT);
        assert_eq!(differences(&a, &a[..8], 0, 0).0, ERROR_MALFORMED_BREP);
    }

    #[test]
    fn face_coverage_transport_refusals() {
        let a = box_bytes(1., 1., 1.);
        let mut covers = 7;
        let call = |vec: &[f64; 3], face: &[u8], covers: &mut i32| unsafe {
            narwhal_geometry_core_face_covers_translated_v1(
                face.as_ptr(),
                face.len(),
                a.as_ptr(),
                a.len(),
                vec.as_ptr(),
                covers,
            )
        };
        assert_eq!(
            call(&[f64::NAN, 0., 0.], &a, &mut covers),
            ERROR_INVALID_ARGUMENT
        );
        assert_eq!(
            call(&[0., 0., 0.], &a[..8], &mut covers),
            ERROR_MALFORMED_BREP
        );
        assert_eq!(
            unsafe {
                narwhal_geometry_core_face_covers_translated_v1(
                    a.as_ptr(),
                    a.len(),
                    a.as_ptr(),
                    a.len(),
                    ptr::null(),
                    &mut covers,
                )
            },
            ERROR_INVALID_ARGUMENT
        );
    }
}
