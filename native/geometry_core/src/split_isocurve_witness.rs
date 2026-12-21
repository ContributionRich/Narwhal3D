//! Test witness for the Split Isocurve Shrink suite (`spike/test_split_isocurve_shrink.py`):
//! a face's underlying surface bounds, trimmed UV bounds and pcurve completeness, read
//! natively so the suite needs no Python kernel bindings. Read-only; never edits a shape.
use crate::*;

/// Doubles written by [`narwhal_geometry_core_face_domain_witness_v1`].
pub const FACE_DOMAIN_WITNESS_VALUES: usize = 10;

extern "C" {
    fn narwhal_occt_adapter_face_domain_witness(
        data: *const u8,
        length: usize,
        index: u32,
        out: *mut f64,
    ) -> i32;
}

/// Read face `index` (1-based unique-map order) of trusted B-rep bytes into `out`:
/// surface u0, u1, v0, v1; trimmed u0, u1, v0, v1; edge uses; edge uses without a pcurve.
/// Returns 0, or a negative core error.
///
/// # Safety
/// `data` must be a live span of trusted bytes, disjoint from `out`, which holds
/// [`FACE_DOMAIN_WITNESS_VALUES`] doubles.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_face_domain_witness_v1(
    data: *const u8,
    length: usize,
    index: u32,
    out: *mut f64,
) -> i64 {
    let bytes = FACE_DOMAIN_WITNESS_VALUES * std::mem::size_of::<f64>();
    if index == 0
        || length == 0
        || length > MAX_BUFFER_BYTES
        || !span_metadata_is_valid(data, length)
        || !span_metadata_is_valid(out.cast_const(), FACE_DOMAIN_WITNESS_VALUES)
        || spans_overlap(data, length, out.cast(), bytes)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    let status = unsafe { narwhal_occt_adapter_face_domain_witness(data, length, index, out) };
    if status != ADAPTER_OK {
        return adapter_error(status);
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_invalid_spans_and_reads_a_box_face() {
        let mut out = [0f64; FACE_DOMAIN_WITNESS_VALUES];
        let none = unsafe {
            narwhal_geometry_core_face_domain_witness_v1(std::ptr::null(), 0, 1, out.as_mut_ptr())
        };
        assert_eq!(none, ERROR_INVALID_ARGUMENT);
        let required =
            unsafe { narwhal_geometry_core_make_box_brep(1., 2., 3., std::ptr::null_mut(), 0) };
        assert!(required > 0);
        let mut bytes = vec![0u8; required as usize];
        let written = unsafe {
            narwhal_geometry_core_make_box_brep(1., 2., 3., bytes.as_mut_ptr(), bytes.len())
        };
        assert_eq!(written, required);
        let zero = unsafe {
            narwhal_geometry_core_face_domain_witness_v1(
                bytes.as_ptr(),
                bytes.len(),
                0,
                out.as_mut_ptr(),
            )
        };
        assert_eq!(zero, ERROR_INVALID_ARGUMENT);
        let status = unsafe {
            narwhal_geometry_core_face_domain_witness_v1(
                bytes.as_ptr(),
                bytes.len(),
                1,
                out.as_mut_ptr(),
            )
        };
        assert_eq!(status, 0);
        // A planar box face: four edges, each with a pcurve; a plane's own bounds are OCCT's infinite sentinel.
        assert_eq!((out[8], out[9]), (4., 0.));
        assert!(out[0] <= -1e100 && out[1] >= 1e100 && out[5] > out[4] && out[7] > out[6]);
    }
}
