//! Document masters for the native host: the exact OCCT transform a moved or copied
//! master needs (gate 5: the master follows its proxy) and the `.narwhal` schema-1 shape
//! summary of a new master, measured as narwhal3d/kernel/occt_backend.py measures it.
use crate::*;

extern "C" {
    fn narwhal_occt_adapter_shape_summary(input: *const u8, length: usize, output: *mut f64)
        -> i32;
    fn narwhal_occt_adapter_transform_shape(
        input: *const u8,
        length: usize,
        matrix: *const f64,
        similarity: u32,
        format: u32,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
}

/// Values in a schema-1 shape summary (`output` of [`narwhal_geometry_core_shape_summary_v1`]).
pub const SUMMARY_VALUES: usize = 24;

/// occt_backend.is_similarity: the 3x3 part is a rotation/reflection times one uniform
/// scale (columns orthogonal, equal length) within 1e-12 relative.
pub fn is_similarity(m: &[f64; 16]) -> bool {
    let cols = [[m[0], m[4], m[8]], [m[1], m[5], m[9]], [m[2], m[6], m[10]]];
    let mut g = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..3 {
            g[i][j] = (0..3).map(|k| cols[i][k] * cols[j][k]).sum();
        }
    }
    let s2 = (g[0][0] + g[1][1] + g[2][2]) / 3.0;
    if s2 <= 0.0 || !s2.is_finite() {
        return false;
    }
    (0..3).all(|i| (0..3).all(|j| (g[i][j] - if i == j { s2 } else { 0.0 }).abs() <= 1e-12 * s2))
}

/// The schema-1 summary of caller-owned BinTools bytes into `output` (24 doubles):
/// `[0]` TopAbs shape enum, `[1]` valid, `[2]` airtight, `[3..15)` face counts by
/// GeomAbs_SurfaceType value, `[15..21)` tight bounds (lo, hi), `[21]` volume (NaN unless
/// airtight), `[22]` face count. A face type outside GeomAbs 0..11 is refused (-7).
/// # Safety
/// `input` readable for `length` bytes; `output` writable for 24 doubles.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_shape_summary_v1(
    input: *const u8,
    length: usize,
    output: *mut f64,
) -> i32 {
    if length == 0 || length > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED as i32;
    }
    if !span_metadata_is_valid(input, length)
        || !span_metadata_is_valid(output.cast_const(), SUMMARY_VALUES)
        || spans_overlap(input, length, output.cast::<u8>(), SUMMARY_VALUES * 8)
    {
        return ERROR_INVALID_ARGUMENT as i32;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let status = unsafe { narwhal_occt_adapter_shape_summary(input, length, output) };
        if status == ADAPTER_OK {
            0
        } else {
            adapter_error(status) as i32
        }
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE as i32)
}

/// The master moved by a row-major 4x4 affine map (last row (0,0,0,1)), written as BinTools
/// without triangles at `format` (the document's bintools_format). A similarity goes through
/// gp_Trsf; a non-uniform scale or shear through gp_GTrsf (exact B-spline faces, then the
/// app's analytic recognition). A singular matrix is refused (-1), an OCCT failure is -4.
/// Two-pass buffer contract as `cap_exact_v1`.
/// # Safety
/// `input` readable for `length`, `matrix` for 16 doubles; `output` writable for `capacity`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_transform_brep_v1(
    input: *const u8,
    length: usize,
    matrix: *const f64,
    format: u32,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !span_metadata_is_valid(input, length)
        || !span_metadata_is_valid(matrix, 16)
        || (capacity != 0 && !span_metadata_is_valid(output, capacity))
        || spans_overlap(input, length, output, capacity)
        || !(1..=4).contains(&format)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    let m: [f64; 16] = unsafe { std::ptr::read(matrix.cast::<[f64; 16]>()) };
    if m.iter().any(|v| !v.is_finite()) {
        return ERROR_INVALID_ARGUMENT;
    }
    if m[12].abs() > 1e-12
        || m[13].abs() > 1e-12
        || m[14].abs() > 1e-12
        || (m[15] - 1.0).abs() > 1e-12
    {
        return ERROR_INVALID_ARGUMENT;
    }
    let det = m[0] * (m[5] * m[10] - m[6] * m[9]) - m[1] * (m[4] * m[10] - m[6] * m[8])
        + m[2] * (m[4] * m[9] - m[5] * m[8]);
    if det.abs() < 1e-15 {
        return ERROR_INVALID_ARGUMENT;
    }
    let similarity = u32::from(is_similarity(&m));
    catch_unwind(AssertUnwindSafe(|| {
        let mut required = 0;
        let status = unsafe {
            narwhal_occt_adapter_transform_shape(
                input,
                length,
                m.as_ptr(),
                similarity,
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

    fn make_box() -> Vec<u8> {
        let n =
            unsafe { narwhal_geometry_core_make_box_brep(2.0, 3.0, 4.0, std::ptr::null_mut(), 0) };
        let mut b = vec![0u8; n as usize];
        let m =
            unsafe { narwhal_geometry_core_make_box_brep(2.0, 3.0, 4.0, b.as_mut_ptr(), b.len()) };
        assert_eq!(m, n);
        b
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

    fn transform(b: &[u8], m: &[f64; 16]) -> Result<Vec<u8>, i64> {
        let n = unsafe {
            narwhal_geometry_core_transform_brep_v1(
                b.as_ptr(),
                b.len(),
                m.as_ptr(),
                3,
                std::ptr::null_mut(),
                0,
            )
        };
        if n < 0 {
            return Err(n);
        }
        let mut out = vec![0u8; n as usize];
        let k = unsafe {
            narwhal_geometry_core_transform_brep_v1(
                b.as_ptr(),
                b.len(),
                m.as_ptr(),
                3,
                out.as_mut_ptr(),
                out.len(),
            )
        };
        assert_eq!(k, n);
        Ok(out)
    }

    #[test]
    fn box_summary_is_exact() {
        let s = summary(&make_box());
        assert_eq!(s[0], 2.0, "TopAbs_SOLID");
        assert_eq!((s[1], s[2]), (1.0, 1.0));
        assert_eq!(s[3], 6.0, "six planes");
        assert_eq!(&s[15..21], &[0.0, 0.0, 0.0, 2.0, 3.0, 4.0]);
        assert!((s[21] - 24.0).abs() < 1e-9);
    }

    #[test]
    fn rigid_move_scale_and_stretch_are_exact_and_singular_is_refused() {
        let b = make_box();
        let moved = transform(
            &b,
            &[
                1.0, 0.0, 0.0, 100.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, -5.0, 0.0, 0.0, 0.0, 1.0,
            ],
        )
        .unwrap();
        let s = summary(&moved);
        assert_eq!(&s[15..21], &[100.0, 0.0, -5.0, 102.0, 3.0, -1.0]);
        let scaled = transform(
            &b,
            &[
                2.0, 0.0, 0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 0.0, 0.0, 1.0,
            ],
        )
        .unwrap();
        assert!((summary(&scaled)[21] - 192.0).abs() < 1e-9);
        let stretched = transform(
            &b,
            &[
                2.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
            ],
        )
        .unwrap();
        let s = summary(&stretched);
        assert_eq!(
            s[3], 6.0,
            "a stretched box is recognised back to six planes"
        );
        // the rebuilt faces carry OCCT's 1e-7 vertex tolerance, which tight_bbox includes
        for (got, want) in s[15..21].iter().zip([0.0, 0.0, 0.0, 4.0, 3.0, 4.0]) {
            assert!((got - want).abs() <= 2e-7, "{got} vs {want}");
        }
        assert_eq!(
            transform(
                &b,
                &[1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0]
            ),
            Err(ERROR_INVALID_ARGUMENT),
            "a singular map is refused"
        );
    }
}
