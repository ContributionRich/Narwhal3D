//! Document masters for the native host: the exact OCCT transform a moved or copied
//! master needs (gate 5: the master follows its proxy) and the `.narwhal` schema-1 shape
//! summary of a new master, measured as narwhal3d/kernel/occt_backend.py measures it.
use crate::*;

extern "C" {
    fn narwhal_occt_adapter_edge_face_counts(
        input: *const u8,
        length: usize,
        output: *mut u32,
        capacity: usize,
        count: *mut usize,
    ) -> i32;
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
    fn narwhal_occt_adapter_document_proxy_mesh(
        input: *const u8,
        length: usize,
        codec: u32,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
    fn narwhal_occt_adapter_wire_from_nhc(
        input: *const u8,
        length: usize,
        format: u32,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
    fn narwhal_occt_adapter_brep_from_nhf2(
        input: *const u8,
        length: usize,
        tolerance: f64,
        format: u32,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
    fn narwhal_occt_adapter_faces_from_nurbs(
        input: *const u8,
        length: usize,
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

/// A curve or points ("NHC1", written by native/host_document) as exact OCCT topology at
/// BinTools `format`: a curve -> a wire of one edge on its exact NURBS form; points -> a
/// vertex or a compound of vertices. Malformed input is -5. Two-pass buffer contract as
/// `cap_exact_v1`.
/// # Safety
/// `input` readable for `length`; `output` writable for `capacity`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_wire_from_nhc_v1(
    input: *const u8,
    length: usize,
    format: u32,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !span_metadata_is_valid(input, length)
        || (capacity != 0 && !span_metadata_is_valid(output, capacity))
        || spans_overlap(input, length, output, capacity)
        || !(1..=4).contains(&format)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut required = 0;
        let status = unsafe {
            narwhal_occt_adapter_wire_from_nhc(
                input,
                length,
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

/// An openNURBS brep with its topology ("NHF2", written by native/host_document) built
/// EXACTLY as one OCCT shape for export: shared exact 3-D edge curves, the faces' own
/// surfaces, pcurves made same-parameter within `tolerance` (OURS: only pcurves may be
/// refitted); a closed shell becomes a solid.
/// BRepCheck failure is refused (-7), never repaired. Malformed input is -5. Two-pass
/// buffer contract as `cap_exact_v1`.
/// # Safety
/// `input` readable for `length`; `output` writable for `capacity`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_brep_from_nhf2_v1(
    input: *const u8,
    length: usize,
    tolerance: f64,
    format: u32,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !span_metadata_is_valid(input, length)
        || (capacity != 0 && !span_metadata_is_valid(output, capacity))
        || spans_overlap(input, length, output, capacity)
        || !(1..=4).contains(&format)
        || !(tolerance > 0.0 && tolerance.is_finite())
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut required = 0;
        let status = unsafe {
            narwhal_occt_adapter_brep_from_nhf2(
                input,
                length,
                tolerance,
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

/// openNURBS brep faces ("NHF1", written by native/host_document) built EXACTLY as an OCCT
/// compound of trimmed faces (NURBS or revolution surfaces bounded by their trim pcurves),
/// written as BinTools at `format`, for `volume_properties_v1` (signed volume, orientation)
/// of trimmed breps. Malformed input is -5. Two-pass buffer contract as `cap_exact_v1`.
/// # Safety
/// `input` readable for `length`; `output` writable for `capacity`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_faces_from_nurbs_v1(
    input: *const u8,
    length: usize,
    format: u32,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !span_metadata_is_valid(input, length)
        || (capacity != 0 && !span_metadata_is_valid(output, capacity))
        || spans_overlap(input, length, output, capacity)
        || !(1..=4).contains(&format)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut required = 0;
        let status = unsafe {
            narwhal_occt_adapter_faces_from_nurbs(
                input,
                length,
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

/// How many DISTINCT faces use each unique edge of a shape (`TopExp::MapShapes` edge
/// order), one decode (`occt_backend.has_non_manifold_edge` counts the same). Returns the
/// edge count; with `capacity` (in `u32`s) at least that, `output` holds the counts.
/// Two-pass: `capacity` 0 asks for the count. An edge with more than two faces is
/// non-manifold.
/// # Safety
/// `input` readable for `length` bytes; `output` writable for `capacity` `u32`s.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_edge_face_counts_v1(
    input: *const u8,
    length: usize,
    output: *mut u32,
    capacity: usize,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES / 4 {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !span_metadata_is_valid(input, length)
        || (capacity != 0 && !span_metadata_is_valid(output.cast_const(), capacity))
        || spans_overlap(input, length, output.cast::<u8>(), capacity * 4)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut count = 0usize;
        let status = unsafe {
            narwhal_occt_adapter_edge_face_counts(input, length, output, capacity, &mut count)
        };
        if status == ADAPTER_OK || (status == ADAPTER_BUFFER_TOO_SMALL && capacity == 0) {
            count as i64
        } else if status == ADAPTER_BUFFER_TOO_SMALL {
            ERROR_BUFFER_TOO_SMALL
        } else {
            adapter_error(status)
        }
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// The display proxy mesh the app writes next to a master, by schema-1 document proxy
/// `codec` 1..=4 (occt_backend.document_proxy_tessellation): `u32` vertex count, `u32`
/// triangle count, the vertices (3 doubles each), the triangles (3 `u32`, 0-based,
/// reversed faces' winding flipped). Display only, never geometry. No triangles is -4.
/// Two-pass buffer contract as `cap_exact_v1`.
/// # Safety
/// `input` readable for `length`; `output` writable for `capacity`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_document_proxy_mesh_v1(
    input: *const u8,
    length: usize,
    codec: u32,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !span_metadata_is_valid(input, length)
        || (capacity != 0 && !span_metadata_is_valid(output, capacity))
        || spans_overlap(input, length, output, capacity)
        || !(1..=4).contains(&codec)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut required = 0;
        let status = unsafe {
            narwhal_occt_adapter_document_proxy_mesh(
                input,
                length,
                codec,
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

// `narwhal_geometry_core_brep_description_v1` lives in `exact_conversion` (same ABI).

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

    /// NHF1 of an axis-aligned cube [0,1]^3: six bilinear faces, each trimmed by the four
    /// edges of its parameter square, outward unless `flip`.
    fn nhf_cube(flip: bool) -> Vec<u8> {
        let mut b = b"NHF1".to_vec();
        let f = |b: &mut Vec<u8>, v: f64| b.extend_from_slice(&v.to_le_bytes());
        let u = |b: &mut Vec<u8>, v: u32| b.extend_from_slice(&v.to_le_bytes());
        b.extend_from_slice(&6u32.to_le_bytes());
        // (origin, du, dv) with du x dv outward
        let faces: [([f64; 3], [f64; 3], [f64; 3]); 6] = [
            ([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]),
            ([0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
            ([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
            ([0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]),
            ([0.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]),
            ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
        ];
        for (o, du, dv) in faces {
            b.push(u8::from(flip));
            b.push(1);
            b.push(0);
            for v in [2, 2, 2, 2] {
                u(&mut b, v);
            }
            for i in 0..2 {
                for j in 0..2 {
                    for k in 0..3 {
                        f(&mut b, o[k] + i as f64 * du[k] + j as f64 * dv[k]);
                    }
                    f(&mut b, 1.0);
                }
            }
            for v in [0.0, 1.0, 0.0, 1.0] {
                f(&mut b, v);
            }
            u(&mut b, 1);
            u(&mut b, 4);
            let corners = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0), (0.0, 0.0)];
            for w in corners.windows(2) {
                b.push(0);
                b.push(0);
                u(&mut b, 2);
                u(&mut b, 2);
                for p in [w[0], w[1]] {
                    f(&mut b, p.0);
                    f(&mut b, p.1);
                    f(&mut b, 1.0);
                }
                f(&mut b, 0.0);
                f(&mut b, 1.0);
            }
        }
        b
    }

    fn faces_volume(nhf: &[u8]) -> f64 {
        unsafe {
            let n = narwhal_geometry_core_faces_from_nurbs_v1(
                nhf.as_ptr(),
                nhf.len(),
                4,
                std::ptr::null_mut(),
                0,
            );
            assert!(n > 0, "faces_from_nurbs {n}");
            let mut out = vec![0u8; n as usize];
            assert_eq!(
                narwhal_geometry_core_faces_from_nurbs_v1(
                    nhf.as_ptr(),
                    nhf.len(),
                    4,
                    out.as_mut_ptr(),
                    out.len()
                ),
                n
            );
            let mut v = [0.0; 5];
            assert_eq!(
                crate::narwhal_geometry_core_volume_properties_v1(
                    out.as_ptr(),
                    out.len(),
                    1e-12,
                    0,
                    v.as_mut_ptr()
                ),
                0
            );
            v[0]
        }
    }

    #[test]
    fn nurbs_faces_give_the_signed_volume() {
        assert!((faces_volume(&nhf_cube(false)) - 1.0).abs() < 1e-12);
        assert!(
            (faces_volume(&nhf_cube(true)) + 1.0).abs() < 1e-12,
            "reversed faces: negative"
        );
        let cube = nhf_cube(false);
        let cut = &cube[..cube.len() - 3];
        let n = unsafe {
            narwhal_geometry_core_faces_from_nurbs_v1(
                cut.as_ptr(),
                cut.len(),
                4,
                std::ptr::null_mut(),
                0,
            )
        };
        assert_eq!(n, ERROR_MALFORMED_BREP);
    }

    #[test]
    /// The side of a cylinder (r 3, h 7, axis +Z through the origin) as a revolution face:
    /// its divergence share of the volume is r * (2 pi r h) / 3.
    fn revolution_face_is_exact() {
        let mut b = b"NHF1".to_vec();
        let f = |b: &mut Vec<u8>, v: f64| b.extend_from_slice(&v.to_le_bytes());
        let u = |b: &mut Vec<u8>, v: u32| b.extend_from_slice(&v.to_le_bytes());
        u(&mut b, 1);
        b.push(0);
        b.push(2);
        for v in [0.0, 0.0, 0.0, 0.0, 0.0, 1.0] {
            f(&mut b, v);
        }
        b.push(0);
        u(&mut b, 2);
        u(&mut b, 2);
        for v in [3.0, 0.0, 0.0, 1.0, 3.0, 0.0, 7.0, 1.0] {
            f(&mut b, v);
        }
        f(&mut b, 0.0);
        f(&mut b, 7.0);
        u(&mut b, 1);
        u(&mut b, 4);
        let tau = 2.0 * std::f64::consts::PI;
        let c = [(0.0, 0.0), (tau, 0.0), (tau, 7.0), (0.0, 7.0), (0.0, 0.0)];
        for w in c.windows(2) {
            b.push(0);
            b.push(0);
            u(&mut b, 2);
            u(&mut b, 2);
            for p in [w[0], w[1]] {
                f(&mut b, p.0);
                f(&mut b, p.1);
                f(&mut b, 1.0);
            }
            f(&mut b, 0.0);
            f(&mut b, 1.0);
        }
        let want = 2.0 * std::f64::consts::PI * 9.0 * 7.0 / 3.0;
        assert!(
            (faces_volume(&b) - want).abs() < 1e-10 * want,
            "{}",
            faces_volume(&b)
        );
    }

    #[test]
    fn document_proxy_mesh_draws_the_box() {
        let b = make_box();
        let n = unsafe {
            narwhal_geometry_core_document_proxy_mesh_v1(
                b.as_ptr(),
                b.len(),
                1,
                std::ptr::null_mut(),
                0,
            )
        };
        assert!(n > 8, "{n}");
        let mut out = vec![0u8; n as usize];
        let m = unsafe {
            narwhal_geometry_core_document_proxy_mesh_v1(
                b.as_ptr(),
                b.len(),
                1,
                out.as_mut_ptr(),
                out.len(),
            )
        };
        assert_eq!(m, n);
        let nv = u32::from_le_bytes(out[0..4].try_into().unwrap()) as usize;
        let nt = u32::from_le_bytes(out[4..8].try_into().unwrap()) as usize;
        assert_eq!(
            (nv, nt),
            (24, 12),
            "a box: 4 nodes and 2 triangles per face"
        );
        assert_eq!(out.len(), 8 + nv * 24 + nt * 12);
        // the triangles' signed volume is the box's (outward winding, reversed faces flipped)
        let v = |i: usize| -> [f64; 3] {
            let k = 8 + i * 24;
            std::array::from_fn(|c| {
                f64::from_le_bytes(out[k + c * 8..k + c * 8 + 8].try_into().unwrap())
            })
        };
        let mut vol = 0.0;
        for t in 0..nt {
            let k = 8 + nv * 24 + t * 12;
            let i: Vec<usize> = (0..3)
                .map(|c| {
                    u32::from_le_bytes(out[k + c * 4..k + c * 4 + 4].try_into().unwrap()) as usize
                })
                .collect();
            let (a, b, c) = (v(i[0]), v(i[1]), v(i[2]));
            vol += a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0])
                + a[2] * (b[0] * c[1] - b[1] * c[0]);
        }
        assert!((vol / 6.0 - 24.0).abs() < 1e-12, "{}", vol / 6.0);
        assert_eq!(
            unsafe {
                narwhal_geometry_core_document_proxy_mesh_v1(
                    b.as_ptr(),
                    b.len(),
                    5,
                    std::ptr::null_mut(),
                    0,
                )
            },
            ERROR_INVALID_ARGUMENT
        );
    }

    #[test]
    fn brep_description_of_a_box() {
        use crate::exact_conversion::narwhal_geometry_core_brep_description_v1;
        let b = make_box();
        let n = unsafe {
            narwhal_geometry_core_brep_description_v1(b.as_ptr(), b.len(), std::ptr::null_mut(), 0)
        };
        assert!(n > 0, "{n}");
        let mut out = vec![0u8; n as usize];
        assert_eq!(
            unsafe {
                narwhal_geometry_core_brep_description_v1(
                    b.as_ptr(),
                    b.len(),
                    out.as_mut_ptr(),
                    out.len(),
                )
            },
            n
        );
        let text = String::from_utf8(out).unwrap();
        assert!(text.starts_with("ONBREP 1\ntol "), "{text}");
        assert!(
            text.contains("\nvertices 8\n")
                && text.contains("\nedges 12\n")
                && text.contains("\nfaces 6\n"),
            "{text}"
        );
    }
}
