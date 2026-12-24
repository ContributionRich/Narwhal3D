//! Read-only exact-geometry probes and fixtures for host tests (`cpp/shape_probes.inc`).
//!
//! They answer what test code used to ask the Python OCCT bindings: a face's surface type and
//! analytic parameters, stock surface/curve evaluation, seam continuity across shared edges,
//! and two exact edge fixtures. Production never calls them. Every export validates its
//! spans; outputs use the usual two-pass protocol (returns the required count, or an error).
use crate::*;

extern "C" {
    fn narwhal_occt_adapter_probe_face_facts(
        data: *const u8,
        length: usize,
        out: *mut f64,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
    fn narwhal_occt_adapter_probe_face_eval(
        data: *const u8,
        length: usize,
        index: u32,
        uv: *const f64,
        count: usize,
        out: *mut f64,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
    fn narwhal_occt_adapter_probe_edge(
        data: *const u8,
        length: usize,
        index: u32,
        params: *const f64,
        count: usize,
        out: *mut f64,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
    fn narwhal_occt_adapter_probe_seam_continuity(
        data: *const u8,
        length: usize,
        out: *mut f64,
    ) -> i32;
    fn narwhal_occt_adapter_probe_edge_fixture(
        kind: u32,
        data: *const u8,
        length: usize,
        a: f64,
        b: f64,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
}

const MAX_VALUES: usize = MAX_BUFFER_BYTES / 8;

fn input_ok(data: *const u8, length: usize) -> bool {
    length > 0 && length <= MAX_BUFFER_BYTES && span_metadata_is_valid(data, length)
}

fn doubles_ok(pointer: *const f64, count: usize) -> bool {
    count <= MAX_VALUES && (count == 0 || span_metadata_is_valid(pointer, count))
}

fn out_ok(data: *const u8, length: usize, out: *mut f64, capacity: usize) -> bool {
    capacity <= MAX_VALUES
        && (if capacity == 0 {
            out.is_null()
        } else {
            span_metadata_is_valid(out.cast_const(), capacity)
                && !spans_overlap(data, length, out.cast(), capacity * 8)
        })
}

fn finish(status: i32, required: usize) -> i64 {
    if status != ADAPTER_OK && status != ADAPTER_BUFFER_TOO_SMALL {
        return adapter_error(status);
    }
    if required > MAX_VALUES {
        return ERROR_LIMIT_EXCEEDED;
    }
    required as i64
}

/// Per unique face, 16 doubles: `[GeomAbs type, u0, u1, v0, v1, u degree, v degree, p0..p8]`.
///
/// # Safety
/// `data` is a trusted exact shape; `out` holds `capacity` doubles (or is null with 0).
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_probe_face_facts_v1(
    data: *const u8,
    length: usize,
    out: *mut f64,
    capacity: usize,
) -> i64 {
    if !input_ok(data, length) || !out_ok(data, length, out, capacity) {
        return ERROR_INVALID_ARGUMENT;
    }
    let mut required = 0;
    let status = unsafe {
        narwhal_occt_adapter_probe_face_facts(data, length, out, capacity, &mut required)
    };
    finish(status, required)
}

/// Stock surface properties of face `index` (1-based) at `count` absolute `(u, v)` pairs:
/// 14 doubles each `[point, normal, D1U, D2U, max curvature, min curvature]`.
///
/// # Safety
/// As [`narwhal_geometry_core_probe_face_facts_v1`]; `uv` holds `2 * count` doubles.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_probe_face_eval_v1(
    data: *const u8,
    length: usize,
    index: u32,
    uv: *const f64,
    count: usize,
    out: *mut f64,
    capacity: usize,
) -> i64 {
    if !input_ok(data, length)
        || count > MAX_VALUES / 2
        || !doubles_ok(uv, 2 * count)
        || !out_ok(data, length, out, capacity)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    let mut required = 0;
    let status = unsafe {
        narwhal_occt_adapter_probe_face_eval(
            data,
            length,
            index,
            uv,
            count,
            out,
            capacity,
            &mut required,
        )
    };
    finish(status, required)
}

/// Edge `index` (1-based): `[type, first, last, degenerated, centre xyz, radius, knot count,
/// knots...]` then point and first derivative at each of `count` absolute parameters.
///
/// # Safety
/// As [`narwhal_geometry_core_probe_face_facts_v1`]; `params` holds `count` doubles.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_probe_edge_v1(
    data: *const u8,
    length: usize,
    index: u32,
    params: *const f64,
    count: usize,
    out: *mut f64,
    capacity: usize,
) -> i64 {
    if !input_ok(data, length) || !doubles_ok(params, count) || !out_ok(data, length, out, capacity)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    let mut required = 0;
    let status = unsafe {
        narwhal_occt_adapter_probe_edge(
            data,
            length,
            index,
            params,
            count,
            out,
            capacity,
            &mut required,
        )
    };
    finish(status, required)
}

/// `[worst normal angle, worst normal-curvature jump, smooth samples]` across shared edges.
///
/// # Safety
/// `data` is a trusted exact shape; `out` holds three writable doubles.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_probe_seam_continuity_v1(
    data: *const u8,
    length: usize,
    out: *mut f64,
) -> i32 {
    if !input_ok(data, length)
        || !span_metadata_is_valid(out.cast_const(), 3)
        || out.is_null()
        || spans_overlap(data, length, out.cast(), 24)
    {
        return ERROR_INVALID_ARGUMENT as i32;
    }
    unsafe { narwhal_occt_adapter_probe_seam_continuity(data, length, out) }
}

/// Exact edge fixture: kind 0 = the first edge's curve over `[a, b]`; kind 1 = the first
/// face's swept basis curve. Returns the serialized edge size (two-pass).
///
/// # Safety
/// Input and output must be live and disjoint; the input is a trusted exact shape.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_probe_edge_fixture_v1(
    kind: u32,
    data: *const u8,
    length: usize,
    a: f64,
    b: f64,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if kind > 1
        || !a.is_finite()
        || !b.is_finite()
        || !input_ok(data, length)
        || capacity > MAX_BUFFER_BYTES
        || !output_metadata_is_valid(output, capacity)
        || spans_overlap(data, length, output, capacity)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    let mut required = 0;
    let status = unsafe {
        narwhal_occt_adapter_probe_edge_fixture(
            kind,
            data,
            length,
            a,
            b,
            output,
            capacity,
            &mut required,
        )
    };
    if status != ADAPTER_OK && status != ADAPTER_BUFFER_TOO_SMALL {
        return adapter_error(status);
    }
    if required > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    required as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(data: &[u8]) -> Vec<[f64; 16]> {
        let n = unsafe {
            narwhal_geometry_core_probe_face_facts_v1(
                data.as_ptr(),
                data.len(),
                std::ptr::null_mut(),
                0,
            )
        };
        assert!(n > 0, "face facts refused ({n})");
        let mut out = vec![0.0f64; n as usize];
        let again = unsafe {
            narwhal_geometry_core_probe_face_facts_v1(
                data.as_ptr(),
                data.len(),
                out.as_mut_ptr(),
                out.len(),
            )
        };
        assert_eq!(again, n);
        out.chunks(16).map(|row| row.try_into().unwrap()).collect()
    }

    fn seam(data: &[u8]) -> [f64; 3] {
        let mut out = [0.0f64; 3];
        let status = unsafe {
            narwhal_geometry_core_probe_seam_continuity_v1(
                data.as_ptr(),
                data.len(),
                out.as_mut_ptr(),
            )
        };
        assert_eq!(status, 0);
        out
    }

    #[test]
    fn face_facts_report_the_cylinder_radius() {
        let data =
            crate::recipe::replay_recipe(br#"{"kind":"cylinder","radius":2.5,"height":4}"#, 0)
                .unwrap();
        let rows = facts(&data);
        let cylinders: Vec<_> = rows.iter().filter(|r| r[0] == 1.0).collect();
        assert_eq!(rows.len(), 3);
        assert_eq!(cylinders.len(), 1, "one CYLINDER face");
        assert_eq!(cylinders[0][7], 2.5, "p0 is the cylinder radius");
        // the axis is +Z through the origin
        assert_eq!(&cylinders[0][8..14], &[0.0, 0.0, 0.0, 0.0, 0.0, 1.0]);
        assert_eq!(
            rows.iter().filter(|r| r[0] == 0.0).count(),
            2,
            "two PLANE caps"
        );
    }

    #[test]
    fn seam_continuity_measures_a_fillet_seam() {
        let filleted = crate::recipe::replay_recipe(
            br#"{"kind":"fillet","size":0.4,"edges":[1],"a":{"kind":"box","dx":4,"dy":3,"dz":2}}"#,
            0,
        )
        .unwrap();
        let [angle, jump, samples] = seam(&filleted);
        // the two tangent seams of a radius-0.4 fillet, 9 samples each
        assert_eq!(
            samples, 18.0,
            "only the fillet's two tangent seams are smooth"
        );
        assert!(angle < 1e-6, "tangent seam normals agree ({angle:e})");
        assert!(
            (jump - 1.0 / 0.4).abs() < 1e-6,
            "plane-to-fillet curvature jump is 1/r ({jump})"
        );
        let plain =
            crate::recipe::replay_recipe(br#"{"kind":"box","dx":4,"dy":3,"dz":2}"#, 0).unwrap();
        assert_eq!(seam(&plain)[2], 0.0, "a plain box has only creases");
    }

    #[test]
    fn probes_refuse_bad_spans() {
        let mut out = [0.0f64; 3];
        unsafe {
            assert_eq!(
                narwhal_geometry_core_probe_face_facts_v1(
                    std::ptr::null(),
                    0,
                    std::ptr::null_mut(),
                    0
                ),
                ERROR_INVALID_ARGUMENT
            );
            assert_eq!(
                narwhal_geometry_core_probe_seam_continuity_v1(
                    b"x".as_ptr(),
                    1,
                    std::ptr::null_mut()
                ),
                ERROR_INVALID_ARGUMENT as i32
            );
            assert_eq!(
                narwhal_geometry_core_probe_edge_fixture_v1(
                    2,
                    b"x".as_ptr(),
                    1,
                    0.0,
                    1.0,
                    std::ptr::null_mut(),
                    0
                ),
                ERROR_INVALID_ARGUMENT
            );
            assert_eq!(
                narwhal_geometry_core_probe_seam_continuity_v1(b"x".as_ptr(), 1, out.as_mut_ptr()),
                ERROR_MALFORMED_BREP as i32
            );
            let mut facts = [0.0f64; 16];
            assert_eq!(
                narwhal_geometry_core_probe_face_facts_v1(b"x".as_ptr(), 1, facts.as_mut_ptr(), 16),
                ERROR_MALFORMED_BREP
            );
        }
    }
}
