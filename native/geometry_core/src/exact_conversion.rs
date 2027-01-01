//! SDK conversion boundary: exact elementary support construction at shifted U seams.
//! Raw BinTools callers must isolate untrusted decoding; live SDK handles are serialized by the caller.
use crate::*;

type CageMap = unsafe extern "C" fn(*mut f64, usize) -> i32;
type CageEmit = unsafe extern "C" fn(*const u8, usize) -> i32;

extern "C" {
    fn narwhal_occt_adapter_master_brep_kind(
        input: *const u8,
        length: usize,
        max_faces: u64,
        max_edges: u64,
        max_vertices: u64,
        kind: *mut u32,
    ) -> i32;

    fn narwhal_occt_adapter_cage_pole_map(
        input: *const u8,
        length: usize,
        degree: i32,
        level: i32,
        map: CageMap,
        emit: CageEmit,
        worst: *mut f64,
        detail: *mut u8,
        detail_size: usize,
    ) -> i32;

    fn narwhal_occt_adapter_nurbs_control_points(
        input: *const u8,
        length: usize,
        output: *mut f64,
        capacity: usize,
        count: *mut usize,
    ) -> i32;
    fn narwhal_occt_adapter_document_cache_flags(
        input: *const u8,
        length: usize,
        version: u32,
        expected_type: u32,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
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
    fn narwhal_occt_adapter_shape_facts(data: *const u8, length: usize, out: *mut u64) -> i32;
    fn narwhal_occt_adapter_face_summaries(
        data: *const u8,
        length: usize,
        max_faces: u64,
        max_edges: u64,
        max_vertices: u64,
        out: *mut f64,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
    fn narwhal_occt_adapter_mass_properties(
        data: *const u8,
        length: usize,
        solid: u32,
        eps: *const f64,
        raw: *mut f64,
    ) -> i32;
    fn narwhal_occt_adapter_tight_bbox(
        data: *const u8,
        length: usize,
        parallel: u32,
        out: *mut f64,
    ) -> i32;
    fn narwhal_occt_adapter_distances(
        data: *const u8,
        length: usize,
        points: *const f64,
        count: usize,
        out: *mut f64,
    ) -> i32;
    fn narwhal_occt_adapter_subshape_distances(
        data: *const u8,
        length: usize,
        kind: u32,
        points: *const f64,
        count: usize,
        out: *mut f64,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
    fn narwhal_occt_adapter_face_edge_descriptors(
        data: *const u8,
        length: usize,
        face_index: u32,
        angle: f64,
        out: *mut i64,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
    fn narwhal_occt_adapter_face_normal_samples(
        data: *const u8,
        length: usize,
        u_fractions: *const f64,
        nu: usize,
        v_fractions: *const f64,
        nv: usize,
        out: *mut f64,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
    fn narwhal_occt_adapter_face_point_normals(
        data: *const u8,
        length: usize,
        counts: *const u64,
        nf: usize,
        points: *const f64,
        n: usize,
        out: *mut f64,
    ) -> i32;
    fn narwhal_occt_adapter_face_point_curvatures(
        data: *const u8,
        length: usize,
        counts: *const u64,
        nf: usize,
        points: *const f64,
        n: usize,
        out: *mut f64,
    ) -> i32;
    fn narwhal_occt_adapter_compound(
        blobs: *const *const u8,
        lengths: *const usize,
        count: usize,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
    fn narwhal_occt_adapter_edge_chain_records(
        data: *const u8,
        length: usize,
        out: *mut f64,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
    fn narwhal_occt_adapter_nearest_face(
        data: *const u8,
        length: usize,
        mode: u32,
        point: *const f64,
        out: *mut f64,
        found: *mut i32,
    ) -> i32;
    fn narwhal_occt_adapter_minimum_distance(
        a: *const u8,
        a_length: usize,
        b: *const u8,
        b_length: usize,
        out: *mut f64,
    ) -> i32;
    fn narwhal_occt_adapter_edge_curves(
        data: *const u8,
        length: usize,
        out: *mut f64,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
    fn narwhal_occt_adapter_extrusion_creases(
        data: *const u8,
        length: usize,
        out: *mut f64,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
    fn narwhal_occt_adapter_wireframe_isocurves(
        data: *const u8,
        length: usize,
        count: u32,
        out: *mut f64,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
    fn narwhal_occt_adapter_brep_description(
        data: *const u8,
        length: usize,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
    fn narwhal_occt_adapter_visible_outlines(
        data: *const u8,
        length: usize,
        frame: *const f64,
        tangent: u32,
        out: *mut f64,
        capacity: usize,
        required: *mut usize,
    ) -> i32;
}

/// The adapter's edge records as the `edge_curves` JSON list: `{"ctype": "nurbs", "degree",
/// "poles" (euclidean), "weights", "knots" (clamped vector minus its ends), "periodic":
/// false, "index" (the edge's unique-map position, the handle a bevel uses)}`.
pub fn edge_curves_json(records: &[f64]) -> Option<String> {
    let mut out = Vec::new();
    let mut at = 0usize;
    let count = |v: f64| (v >= 0.0 && v.fract() == 0.0 && v < 1e9).then_some(v as usize);
    while at < records.len() {
        let head = records.get(at..at + 4)?;
        let (index, degree, n, k) = (
            count(head[0])?,
            count(head[1])?,
            count(head[2])?,
            count(head[3])?,
        );
        let body = records.get(at + 4..at + 4 + 4 * n + k)?;
        let poles: Vec<[f64; 3]> = body[..3 * n]
            .chunks(3)
            .map(|p| [p[0], p[1], p[2]])
            .collect();
        out.push(serde_json::json!({
            "ctype": "nurbs",
            "degree": degree,
            "poles": poles,
            "weights": &body[3 * n..4 * n],
            "knots": &body[4 * n..],
            "periodic": false,
            "index": index,
        }));
        at += 4 + 4 * n + k;
    }
    serde_json::to_string(&out).ok()
}

/// Number of `f64` values `narwhal_geometry_core_mass_properties_v1` writes.
pub const MASS_PROPERTIES_LEN: usize = 17;
/// The working and the tighter check epsilon of `mass_properties`.
pub const MASS_EPS: [f64; 2] = [1e-9, 1e-11];
/// Relative floor of every reported error: integration is never claimed exact.
pub const MASS_ERR_FLOOR: f64 = 1e-12;

/// Values and convergence errors from the two integrations `raw` holds (see the adapter):
/// `[converted, area, area_err, centroid xyz, centroid err xyz, volume, volume_err, centroid
/// xyz, centroid err xyz]`. A value is the tighter integration; its error is the change from
/// the looser one, floored relative to the value (centroids: to the shape's size, sqrt area).
pub fn mass_report(raw: &[f64; 17]) -> [f64; MASS_PROPERTIES_LEN] {
    let err = |loose: f64, tight: f64| (tight - loose).abs().max(tight.abs() * MASS_ERR_FLOOR);
    let size = raw[5].abs().sqrt();
    let mut out = [f64::NAN; MASS_PROPERTIES_LEN];
    out[0] = raw[0];
    for (half, (loose, tight)) in [(0usize, (1usize, 5usize)), (8, (9, 13))] {
        out[1 + half] = raw[tight];
        out[2 + half] = err(raw[loose], raw[tight]);
        for axis in 0..3 {
            let (lo, t) = (raw[loose + 1 + axis], raw[tight + 1 + axis]);
            out[3 + half + axis] = t;
            out[6 + half + axis] = (t - lo).abs().max(size * MASS_ERR_FLOOR);
        }
    }
    out
}

/// Number of `u64` values `narwhal_geometry_core_shape_facts_v1` writes.
pub const SHAPE_FACTS_LEN: usize = 15;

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

/// Admit trusted replay or already-supervised BinTools bytes without rewriting
/// them. Returns TopAbs kind 0..7, or a negative status. `expected` is 8 for any.
/// # Safety
/// Input is readable and immutable; do not pass unsupervised archive data to OCCT.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_master_brep_kind_v1(
    input: *const u8,
    length: usize,
    expected: u32,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    if expected > 8 || !span_metadata_is_valid(input, length) {
        return ERROR_INVALID_ARGUMENT;
    }
    let mut kind = 8;
    let status = unsafe {
        narwhal_occt_adapter_master_brep_kind(
            input,
            length,
            MAX_DECODED_FACES,
            MAX_DECODED_EDGES,
            MAX_DECODED_VERTICES,
            &mut kind,
        )
    };
    if status != ADAPTER_OK {
        return adapter_error(status);
    }
    if kind >= 8 {
        return ERROR_MALFORMED_BREP;
    }
    if expected != 8 && kind != expected {
        return ERROR_POLICY_REFUSED;
    }
    i64::from(kind)
}

/// XYZ triples from the exact seam-safe NURBS conversion output, in face, edge,
/// and vertex map order. Returns the number of doubles; short outputs are untouched.
/// # Safety
/// Input and output spans must be valid and disjoint. Use trusted B-rep bytes or
/// invoke under the kernel decoder supervisor.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_nurbs_control_points_v1(
    input: *const u8,
    length: usize,
    output: *mut f64,
    capacity: usize,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES / 8 {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !span_metadata_is_valid(input, length)
        || (capacity != 0 && !span_metadata_is_valid(output.cast_const(), capacity))
        || spans_overlap(input, length, output.cast::<u8>(), capacity * 8)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut count = 0;
        let status = unsafe {
            narwhal_occt_adapter_nurbs_control_points(input, length, output, capacity, &mut count)
        };
        if status == ADAPTER_OK || status == ADAPTER_BUFFER_TOO_SMALL {
            count as i64
        } else {
            adapter_error(status)
        }
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// Apply the existing cage pole-map pass to privately converted NURBS bytes.
/// # Safety
/// Spans must be live and disjoint. The callbacks must not unwind across the ABI
/// or retain borrowed pointers. Input is trusted, seam-safe converted B-rep data.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_cage_pole_map_v1(
    input: *const u8,
    length: usize,
    degree: i32,
    level: i32,
    map: Option<CageMap>,
    emit: Option<CageEmit>,
    worst: *mut f64,
    detail: *mut u8,
    detail_size: usize,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES || detail_size > 4096 {
        return ERROR_LIMIT_EXCEEDED;
    }
    let (Some(map), Some(emit)) = (map, emit) else {
        return ERROR_INVALID_ARGUMENT;
    };
    if !span_metadata_is_valid(input, length)
        || !span_metadata_is_valid(worst.cast_const(), 1)
        || !output_metadata_is_valid(detail, detail_size)
        || !(-25..=25).contains(&degree)
        || !(0..=8).contains(&level)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    let status = unsafe {
        narwhal_occt_adapter_cage_pole_map(
            input,
            length,
            degree,
            level,
            map,
            emit,
            worst,
            detail,
            detail_size,
        )
    };
    if status == ADAPTER_OK {
        0
    } else {
        adapter_error(status)
    }
}

/// Re-encode an exact B-rep without triangulation or the Checked/Modified flags.
/// Version 0 means current; expected type 8 admits any TopoDS shape.
/// # Safety
/// Input/output spans must be live and disjoint. Decode only trusted bytes or
/// use the document worker's process limits for archive data.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_document_cache_flags_v1(
    input: *const u8,
    length: usize,
    version: u32,
    expected_type: u32,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !span_metadata_is_valid(input, length)
        || (capacity != 0 && !span_metadata_is_valid(output.cast_const(), capacity))
        || spans_overlap(input, length, output, capacity)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut required = 0;
        let status = unsafe {
            narwhal_occt_adapter_document_cache_flags(
                input,
                length,
                version,
                expected_type,
                output,
                capacity,
                &mut required,
            )
        };
        if status == ADAPTER_OK || status == ADAPTER_BUFFER_TOO_SMALL {
            if required > MAX_BUFFER_BYTES {
                ERROR_LIMIT_EXCEEDED
            } else {
                required as i64
            }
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

/// Kernel facts for caller-owned BinTools bytes, as `occt_backend.is_valid`, `solid_count`,
/// `face_count`, `is_airtight` and `face_types` computed them in Python: `out` receives
/// `SHAPE_FACTS_LEN` values -- valid, solid occurrences, airtight, face occurrences, then
/// face occurrences per surface type (plane, cylinder, cone, sphere, torus, bezier, bspline,
/// revolution, extrusion, offset, other). Returns 0 or a negative error; `out` is written
/// only on success.
/// # Safety
/// `data` must be readable for `length` bytes and `out` writable for `SHAPE_FACTS_LEN` u64s.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_shape_facts_v1(
    data: *const u8,
    length: usize,
    out: *mut u64,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !span_metadata_is_valid(data, length)
        || !span_metadata_is_valid(out.cast_const(), SHAPE_FACTS_LEN)
        || spans_overlap(data, length, out.cast::<u8>(), SHAPE_FACTS_LEN * 8)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut facts = [0u64; SHAPE_FACTS_LEN];
        let status = unsafe { narwhal_occt_adapter_shape_facts(data, length, facts.as_mut_ptr()) };
        if status != ADAPTER_OK {
            return adapter_error(status);
        }
        unsafe { ptr::copy_nonoverlapping(facts.as_ptr(), out, SHAPE_FACTS_LEN) };
        0
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// Per face occurrence of caller-owned BinTools bytes, as `occt_backend.face_summary_list`
/// computed it in Python: `out[2i]` the surface type code (the `shape_facts` order: plane,
/// cylinder, cone, sphere, torus, bezier, bspline, revolution, extrusion, offset, other) and
/// `out[2i + 1]` the face's span-safe area at eps 1e-9, 0 where it cannot be measured.
/// Returns the face count `n`, writing `out` only when `capacity >= 2n`, or a negative error.
/// # Safety
/// `data` readable for `length` bytes, `out` writable for `capacity` f64s.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_face_summaries_v1(
    data: *const u8,
    length: usize,
    out: *mut f64,
    capacity: usize,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !span_metadata_is_valid(data, length)
        || (capacity != 0
            && (!span_metadata_is_valid(out.cast_const(), capacity)
                || spans_overlap(data, length, out.cast::<u8>(), capacity * 8)))
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let call = |buffer: *mut f64, room: usize, faces: &mut usize| unsafe {
            narwhal_occt_adapter_face_summaries(
                data,
                length,
                MAX_DECODED_FACES,
                MAX_DECODED_EDGES,
                MAX_DECODED_VERTICES,
                buffer,
                room,
                faces,
            )
        };
        let mut faces = 0usize;
        let status = call(ptr::null_mut(), 0, &mut faces);
        if status != ADAPTER_OK && status != ADAPTER_BUFFER_TOO_SMALL {
            return adapter_error(status);
        }
        let needed = 2 * faces;
        if needed == 0 || capacity < needed {
            return faces as i64;
        }
        let mut rows = vec![0f64; needed];
        let mut again = 0usize;
        let status = call(rows.as_mut_ptr(), needed, &mut again);
        if status != ADAPTER_OK {
            return adapter_error(status);
        }
        if again != faces {
            return ERROR_KERNEL_FAILURE;
        }
        unsafe { ptr::copy_nonoverlapping(rows.as_ptr(), out, needed) };
        faces as i64
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// Exact area and, when `solid` is 1, volume of caller-owned BinTools bytes with honest
/// convergence errors, as `occt_backend.mass_properties` computed in Python: every
/// non-elementary face is integrated on its seam-safe NURBS conversion. `out` receives
/// `MASS_PROPERTIES_LEN` values laid out as `mass_report` documents; the volume half is NaN
/// unless `solid`. Returns 0 or a negative error; `out` is written only on success.
/// # Safety
/// `data` must be readable for `length` bytes and `out` writable for `MASS_PROPERTIES_LEN`.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_mass_properties_v1(
    data: *const u8,
    length: usize,
    solid: u32,
    out: *mut f64,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    if solid > 1
        || !span_metadata_is_valid(data, length)
        || !span_metadata_is_valid(out.cast_const(), MASS_PROPERTIES_LEN)
        || spans_overlap(data, length, out.cast::<u8>(), MASS_PROPERTIES_LEN * 8)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut raw = [0f64; 17];
        let status = unsafe {
            narwhal_occt_adapter_mass_properties(
                data,
                length,
                solid,
                MASS_EPS.as_ptr(),
                raw.as_mut_ptr(),
            )
        };
        if status != ADAPTER_OK {
            return adapter_error(status);
        }
        let report = mass_report(&raw);
        unsafe { ptr::copy_nonoverlapping(report.as_ptr(), out, MASS_PROPERTIES_LEN) };
        0
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// Bounds of caller-owned BinTools bytes, tight on the surfaces, as
/// `occt_backend.tight_bbox` computed in Python: OCCT's optimal box without triangulation or
/// tolerance, and, when any face is not elementary, each side measured as an exact distance
/// from a far plane. `out` = `[xmin, ymin, zmin, xmax, ymax, zmax]`; `parallel` (0/1) lets the
/// distance queries use OCCT's caller-bounded thread pool. Returns 0 or a negative error.
/// # Safety
/// `data` must be readable for `length` bytes and `out` writable for six f64s.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_tight_bbox_v1(
    data: *const u8,
    length: usize,
    parallel: u32,
    out: *mut f64,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    if parallel > 1
        || !span_metadata_is_valid(data, length)
        || !span_metadata_is_valid(out.cast_const(), 6)
        || spans_overlap(data, length, out.cast::<u8>(), 6 * 8)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut bounds = [0f64; 6];
        let status =
            unsafe { narwhal_occt_adapter_tight_bbox(data, length, parallel, bounds.as_mut_ptr()) };
        if status != ADAPTER_OK || bounds.iter().any(|v| !v.is_finite()) {
            return if status == ADAPTER_OK {
                ERROR_KERNEL_FAILURE
            } else {
                adapter_error(status)
            };
        }
        unsafe { ptr::copy_nonoverlapping(bounds.as_ptr(), out, 6) };
        0
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// Every unique, non-degenerate edge of caller-owned BinTools bytes as an exact NURBS curve,
/// UTF-8 JSON as `occt_backend.edge_curves` returned (see `edge_curves_json`). Returns the
/// JSON byte length (writing it when `capacity` suffices) or a negative error.
/// # Safety
/// `data` must be readable for `length` bytes and `output` writable for `capacity` bytes.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_edge_curves_v1(
    data: *const u8,
    length: usize,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    unsafe {
        edge_records_json(data, length, output, capacity, |out, room, required| {
            narwhal_occt_adapter_edge_curves(data, length, out, room, required)
        })
    }
}

/// The exact snap-only crease isocurves of every linear-extrusion face whose B-spline profile
/// has interior G1 breaks (one degree), clipped to the face's trims and skipping a crease
/// that is already a trim edge, as `occt_backend.extrusion_crease_curves` computed in Python.
/// UTF-8 JSON in the `edge_curves_v1` record format; returns its byte length (writing it
/// when `capacity` suffices) or a negative error: `ERROR_POLICY_REFUSED` for a profile with
/// an undefined one-sided tangent, `ERROR_KERNEL_FAILURE` for a crease that cannot be clipped.
/// # Safety
/// `data` must be readable for `length` bytes and `output` writable for `capacity` bytes.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_extrusion_creases_v1(
    data: *const u8,
    length: usize,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    unsafe {
        edge_records_json(data, length, output, capacity, |out, room, required| {
            narwhal_occt_adapter_extrusion_creases(data, length, out, room, required)
        })
    }
}

/// ExtractWireframe's isocurves of caller-owned BinTools bytes: on every non-planar face,
/// `count` (1..=16) isocurves per direction at the fractions k/(count+1) of the face's UV
/// bounds -- the parameters the display draws -- as the surface's own exact isocurves
/// clipped to the face's trims. UTF-8 JSON in the `edge_curves_v1` record format; returns
/// its byte length (writing it when `capacity` suffices) or a negative error.
/// # Safety
/// `data` must be readable for `length` bytes and `output` writable for `capacity` bytes.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_wireframe_isocurves_v1(
    data: *const u8,
    length: usize,
    count: u32,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if !(1..=16).contains(&count) {
        return ERROR_INVALID_ARGUMENT;
    }
    unsafe {
        edge_records_json(data, length, output, capacity, |out, room, required| {
            narwhal_occt_adapter_wireframe_isocurves(data, length, count, out, room, required)
        })
    }
}

/// What a parallel view shows of every child of a caller-owned BinTools COMPOUND, hidden
/// together by OCCT's exact hidden-line removal, as `occt_backend.visible_outlines`
/// computed in Python: `frame` = view normal xyz then screen-right xyz; per child, its
/// visible sharp edges, silhouette outlines and (when `tangent` is 1) tangent edges as
/// exact world-space NURBS in the plane through the origin perpendicular to the normal.
/// UTF-8 JSON in the `edge_curves_v1` record format whose `index` is the child's 1-based
/// position; returns its byte length (writing it when `capacity` suffices) or a negative
/// error.
/// # Safety
/// `data` readable for `length` bytes, `frame` for six f64s, `output` writable for
/// `capacity` bytes.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_visible_outlines_v1(
    data: *const u8,
    length: usize,
    frame: *const f64,
    tangent: u32,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if tangent > 1
        || !span_metadata_is_valid(frame, 6)
        || !unsafe { std::slice::from_raw_parts(frame, 6) }
            .iter()
            .all(|c| c.is_finite())
    {
        return ERROR_INVALID_ARGUMENT;
    }
    unsafe {
        edge_records_json(data, length, output, capacity, |out, room, required| {
            narwhal_occt_adapter_visible_outlines(data, length, frame, tangent, out, room, required)
        })
    }
}

/// `value` as the shortest text that reads back to it, in the brep_writer protocol's
/// historical spelling: fixed point with at least one decimal for decimal exponents -4..16,
/// otherwise `d.ddde+XX` with a signed exponent of at least two digits; `nan`, `inf`, `-0.0`.
pub fn protocol_number(value: f64) -> String {
    if value.is_nan() {
        return "nan".into();
    }
    if value.is_infinite() {
        return if value > 0.0 { "inf" } else { "-inf" }.into();
    }
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0.0"
        } else {
            "0.0"
        }
        .into();
    }
    let sci = format!("{:e}", value.abs());
    let (mantissa, exponent) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let sign = if value < 0.0 { "-" } else { "" };
    let body = if (-4..16).contains(&exponent) {
        if exponent >= 0 {
            let whole = exponent as usize + 1;
            if digits.len() <= whole {
                format!("{digits}{}.0", "0".repeat(whole - digits.len()))
            } else {
                format!("{}.{}", &digits[..whole], &digits[whole..])
            }
        } else {
            format!("0.{}{digits}", "0".repeat((-exponent - 1) as usize))
        }
    } else {
        let fraction = if digits.len() > 1 {
            format!(".{}", &digits[1..])
        } else {
            String::new()
        };
        let mark = if exponent < 0 { '-' } else { '+' };
        format!("{}{fraction}e{mark}{:02}", &digits[..1], exponent.abs())
    };
    format!("{sign}{body}")
}

/// Replace every 0x01 + 16-hex-digit IEEE placeholder in `raw` by `protocol_number`.
fn expand_numbers(raw: &[u8]) -> Option<String> {
    let mut out = String::with_capacity(raw.len());
    let mut at = 0usize;
    while at < raw.len() {
        if raw[at] == 1 {
            let hex = std::str::from_utf8(raw.get(at + 1..at + 17)?).ok()?;
            let bits = u64::from_str_radix(hex, 16).ok()?;
            out.push_str(&protocol_number(f64::from_bits(bits)));
            at += 17;
        } else {
            let byte = raw[at];
            if !byte.is_ascii() {
                return None;
            }
            out.push(byte as char);
            at += 1;
        }
    }
    Some(out)
}

/// Caller-owned BinTools bytes as the `brep_writer` protocol text, as
/// `occt_backend.brep_description` wrote it in Python: the shape seam-safely NURBS-converted,
/// shared vertices and edges once, every face explored FORWARD with its orientation flag,
/// outer loop first, seams twice, a degenerated edge a singular trim. Returns the text length
/// (writing it when `capacity` suffices) or a negative error.
/// # Safety
/// `data` must be readable for `length` bytes and `output` writable for `capacity` bytes.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_brep_description_v1(
    data: *const u8,
    length: usize,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !span_metadata_is_valid(data, length)
        || !output_metadata_is_valid(output, capacity)
        || spans_overlap(data, length, output, capacity)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut required = 0usize;
        let status = unsafe {
            narwhal_occt_adapter_brep_description(data, length, ptr::null_mut(), 0, &mut required)
        };
        if status != ADAPTER_OK && status != ADAPTER_BUFFER_TOO_SMALL {
            return adapter_error(status);
        }
        if required > MAX_BUFFER_BYTES {
            return ERROR_LIMIT_EXCEEDED;
        }
        let mut raw = vec![0u8; required];
        let status = unsafe {
            narwhal_occt_adapter_brep_description(
                data,
                length,
                raw.as_mut_ptr(),
                raw.len(),
                &mut required,
            )
        };
        if status != ADAPTER_OK || required != raw.len() {
            return if status == ADAPTER_OK {
                ERROR_KERNEL_FAILURE
            } else {
                adapter_error(status)
            };
        }
        let Some(text) = expand_numbers(&raw) else {
            return ERROR_KERNEL_FAILURE;
        };
        if text.len() > MAX_BUFFER_BYTES {
            return ERROR_LIMIT_EXCEEDED;
        }
        if text.len() <= capacity {
            unsafe { ptr::copy_nonoverlapping(text.as_ptr(), output, text.len()) };
        }
        text.len() as i64
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// Two-pass edge-curve records from `adapter(out, capacity, required)`, written as
/// `edge_curves_json`.
pub(crate) unsafe fn edge_records_json(
    data: *const u8,
    length: usize,
    output: *mut u8,
    capacity: usize,
    adapter: impl Fn(*mut f64, usize, *mut usize) -> i32,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !span_metadata_is_valid(data, length)
        || !output_metadata_is_valid(output, capacity)
        || spans_overlap(data, length, output, capacity)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut required = 0usize;
        let status = adapter(ptr::null_mut(), 0, &mut required);
        if status != ADAPTER_OK && status != 1 {
            return adapter_error(status);
        }
        if required > MAX_BUFFER_BYTES / 8 {
            return ERROR_LIMIT_EXCEEDED;
        }
        let mut records = vec![0f64; required];
        let status = adapter(records.as_mut_ptr(), records.len(), &mut required);
        if status != ADAPTER_OK || required != records.len() {
            return if status == ADAPTER_OK {
                ERROR_KERNEL_FAILURE
            } else {
                adapter_error(status)
            };
        }
        let Some(json) = edge_curves_json(&records) else {
            return ERROR_KERNEL_FAILURE;
        };
        if json.len() > MAX_BUFFER_BYTES {
            return ERROR_LIMIT_EXCEEDED;
        }
        if json.len() <= capacity {
            unsafe { ptr::copy_nonoverlapping(json.as_ptr(), output, json.len()) };
        }
        json.len() as i64
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// Most points one distance call accepts.
pub const MAX_DISTANCE_POINTS: usize = 1 << 20;

fn points_are_valid(points: *const f64, count: usize) -> bool {
    count == 0
        || (span_metadata_is_valid(points, 3 * count)
            && unsafe { std::slice::from_raw_parts(points, 3 * count) }
                .iter()
                .all(|c| c.is_finite()))
}

/// Exact distance from each of `count` points (`points` = xyz triples) to caller-owned
/// BinTools bytes, deserialized once: `out[i]`, +inf where OCCT's query does not complete.
/// Returns 0 or a negative error; `out` is written only on success.
/// # Safety
/// `data` readable for `length` bytes, `points` for `3 * count` f64s, `out` writable for
/// `count` f64s.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_distances_v1(
    data: *const u8,
    length: usize,
    points: *const f64,
    count: usize,
    out: *mut f64,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES || count > MAX_DISTANCE_POINTS {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !span_metadata_is_valid(data, length)
        || !points_are_valid(points, count)
        || (count != 0 && !span_metadata_is_valid(out.cast_const(), count))
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut values = vec![0f64; count];
        let status = unsafe {
            narwhal_occt_adapter_distances(data, length, points, count, values.as_mut_ptr())
        };
        if status != ADAPTER_OK {
            return adapter_error(status);
        }
        unsafe { ptr::copy_nonoverlapping(values.as_ptr(), out, count) };
        0
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// Exact distance from each point to every unique face (`kind` 0) or edge (`kind` 1) of
/// caller-owned BinTools bytes, in the unique-shape map order (`unique_faces`,
/// `_unique_edges`): `out[i * m + j]` for part `j + 1`. Returns `m`, writing `out` only when
/// `capacity >= count * m`, or a negative error.
/// # Safety
/// `data` readable for `length` bytes, `points` for `3 * count` f64s, `out` writable for
/// `capacity` f64s.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_subshape_distances_v1(
    data: *const u8,
    length: usize,
    kind: u32,
    points: *const f64,
    count: usize,
    out: *mut f64,
    capacity: usize,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES || count > MAX_DISTANCE_POINTS {
        return ERROR_LIMIT_EXCEEDED;
    }
    if kind > 1
        || !span_metadata_is_valid(data, length)
        || !points_are_valid(points, count)
        || (capacity != 0 && !span_metadata_is_valid(out.cast_const(), capacity))
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut parts = 0usize;
        let status = unsafe {
            narwhal_occt_adapter_subshape_distances(
                data,
                length,
                kind,
                points,
                count,
                ptr::null_mut(),
                0,
                &mut parts,
            )
        };
        let needed = count.saturating_mul(parts);
        if status == 1 || (status == ADAPTER_OK && needed == 0) {
            if capacity < needed || needed == 0 {
                return parts as i64;
            }
        } else if status != ADAPTER_OK {
            return adapter_error(status);
        }
        let mut values = vec![0f64; needed];
        let mut again = 0usize;
        let status = unsafe {
            narwhal_occt_adapter_subshape_distances(
                data,
                length,
                kind,
                points,
                count,
                values.as_mut_ptr(),
                values.len(),
                &mut again,
            )
        };
        if status != ADAPTER_OK || again != parts {
            return if status == ADAPTER_OK {
                ERROR_KERNEL_FAILURE
            } else {
                adapter_error(status)
            };
        }
        unsafe { ptr::copy_nonoverlapping(values.as_ptr(), out, needed) };
        parts as i64
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// Exact minimum distance between two caller-owned BinTools shapes (+inf when OCCT's query
/// does not complete). Returns 0 or a negative error.
/// # Safety
/// Both spans readable; `out` one writable f64.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_minimum_distance_v1(
    a: *const u8,
    a_length: usize,
    b: *const u8,
    b_length: usize,
    out: *mut f64,
) -> i64 {
    if a_length == 0 || b_length == 0 || a_length > MAX_BUFFER_BYTES || b_length > MAX_BUFFER_BYTES
    {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !span_metadata_is_valid(a, a_length)
        || !span_metadata_is_valid(b, b_length)
        || !span_metadata_is_valid(out.cast_const(), 1)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut value = 0f64;
        let status =
            unsafe { narwhal_occt_adapter_minimum_distance(a, a_length, b, b_length, &mut value) };
        if status != ADAPTER_OK {
            return adapter_error(status);
        }
        unsafe { out.write(value) };
        0
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// `occt_backend.face_edge_descriptors`: the edges of the `face_index`-th (1-based) unique
/// face of caller-owned BinTools bytes, after `BRepLib::EncodeRegularity` on a copy.
/// `out` = `[face count, edge count, (edge id, flags)...]`, flags bit 0 seam/degenerate,
/// bit 1 tangent (G1 or better between two distinct faces). Returns the edge row count
/// (0 for an out-of-range face), writing `out` only when `capacity >= 2 + 2 * rows`.
/// # Safety
/// `data` readable for `length` bytes, `out` writable for `capacity` i64s.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_face_edge_descriptors_v1(
    data: *const u8,
    length: usize,
    face_index: u32,
    out: *mut i64,
    capacity: usize,
) -> i64 {
    // `BRepLib::EncodeRegularity`'s own default angle.
    unsafe { face_edge_descriptors(data, length, face_index, 1.0e-10, out, capacity) }
}

/// [`narwhal_geometry_core_face_edge_descriptors_v1`] with the angle (radians) up to which
/// the two faces of an edge count as tangent.
/// # Safety
/// `data` readable for `length` bytes, `out` writable for `capacity` i64s.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_face_edge_descriptors_v2(
    data: *const u8,
    length: usize,
    face_index: u32,
    angle_radians: f64,
    out: *mut i64,
    capacity: usize,
) -> i64 {
    if !(0.0..=std::f64::consts::PI).contains(&angle_radians) {
        return ERROR_INVALID_ARGUMENT;
    }
    unsafe { face_edge_descriptors(data, length, face_index, angle_radians, out, capacity) }
}

unsafe fn face_edge_descriptors(
    data: *const u8,
    length: usize,
    face_index: u32,
    angle: f64,
    out: *mut i64,
    capacity: usize,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !span_metadata_is_valid(data, length)
        || (capacity != 0 && !span_metadata_is_valid(out.cast_const(), capacity))
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut rows = 0usize;
        let status = unsafe {
            narwhal_occt_adapter_face_edge_descriptors(
                data,
                length,
                face_index,
                angle,
                ptr::null_mut(),
                0,
                &mut rows,
            )
        };
        if status != ADAPTER_OK && status != 1 {
            return adapter_error(status);
        }
        let needed = 2 + 2 * rows;
        if capacity < needed {
            return rows as i64;
        }
        let mut values = vec![0i64; needed];
        let mut again = 0usize;
        let status = unsafe {
            narwhal_occt_adapter_face_edge_descriptors(
                data,
                length,
                face_index,
                angle,
                values.as_mut_ptr(),
                values.len(),
                &mut again,
            )
        };
        if status != ADAPTER_OK || again != rows {
            return if status == ADAPTER_OK {
                ERROR_KERNEL_FAILURE
            } else {
                adapter_error(status)
            };
        }
        unsafe { ptr::copy_nonoverlapping(values.as_ptr(), out, needed) };
        rows as i64
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// Values written by [`narwhal_geometry_core_nearest_face_v1`].
pub const NEAREST_FACE_VALUES: usize = 13;

/// The face of caller-owned BinTools bytes nearest `point` (exact per-face BRepExtrema), as
/// `occt_backend` reads it: `mode` 0 `nearest_face_radius`, 1 `nearest_face_frame`,
/// 2 `closest_point_and_normal_on_shape` (layouts in `exact_conversion.inc`). Returns 1 with
/// `out` written, 0 when no face query completes, or a negative error.
/// # Safety
/// `data` readable for `length` bytes, `point` for 3 f64s, `out` writable for
/// [`NEAREST_FACE_VALUES`] f64s.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_nearest_face_v1(
    data: *const u8,
    length: usize,
    mode: u32,
    point: *const f64,
    out: *mut f64,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    if mode > 2
        || !span_metadata_is_valid(data, length)
        || !points_are_valid(point, 1)
        || !span_metadata_is_valid(out.cast_const(), NEAREST_FACE_VALUES)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut values = [0f64; NEAREST_FACE_VALUES];
        let mut found = 0i32;
        let status = unsafe {
            narwhal_occt_adapter_nearest_face(
                data,
                length,
                mode,
                point,
                values.as_mut_ptr(),
                &mut found,
            )
        };
        if status != ADAPTER_OK {
            return adapter_error(status);
        }
        if found == 1 {
            unsafe { ptr::copy_nonoverlapping(values.as_ptr(), out, NEAREST_FACE_VALUES) };
        }
        i64::from(found == 1)
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// Most fractions along one parameter direction for [`narwhal_geometry_core_face_normal_samples_v1`].
pub const MAX_SAMPLE_FRACTIONS: usize = 1024;

/// `occt_backend.face_normal_samples` (Dir): exact points and outward unit normals on every
/// unique face of caller-owned BinTools bytes, at the `u_fractions` x `v_fractions` grid of
/// each face's UV bounds, untrimmed samples dropped. `out` = `[F, F row counts, (point[3],
/// normal[3])...]`. Returns the f64 count needed, writing `out` only when `capacity` holds it.
/// # Safety
/// `data` readable for `length` bytes, the fraction arrays for `nu` / `nv` f64s, `out`
/// writable for `capacity` f64s.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_face_normal_samples_v1(
    data: *const u8,
    length: usize,
    u_fractions: *const f64,
    nu: usize,
    v_fractions: *const f64,
    nv: usize,
    out: *mut f64,
    capacity: usize,
) -> i64 {
    if length == 0
        || length > MAX_BUFFER_BYTES
        || nu > MAX_SAMPLE_FRACTIONS
        || nv > MAX_SAMPLE_FRACTIONS
    {
        return ERROR_LIMIT_EXCEEDED;
    }
    let finite = |p: *const f64, n: usize| {
        n == 0
            || (span_metadata_is_valid(p, n)
                && unsafe { std::slice::from_raw_parts(p, n) }
                    .iter()
                    .all(|c| c.is_finite()))
    };
    if !span_metadata_is_valid(data, length)
        || !finite(u_fractions, nu)
        || !finite(v_fractions, nv)
        || (capacity != 0 && !span_metadata_is_valid(out.cast_const(), capacity))
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut needed = 0usize;
        let status = unsafe {
            narwhal_occt_adapter_face_normal_samples(
                data,
                length,
                u_fractions,
                nu,
                v_fractions,
                nv,
                ptr::null_mut(),
                0,
                &mut needed,
            )
        };
        if status != ADAPTER_OK && status != 1 {
            return adapter_error(status);
        }
        if capacity < needed {
            return needed as i64;
        }
        let mut values = vec![0f64; needed];
        let mut again = 0usize;
        let status = unsafe {
            narwhal_occt_adapter_face_normal_samples(
                data,
                length,
                u_fractions,
                nu,
                v_fractions,
                nv,
                values.as_mut_ptr(),
                values.len(),
                &mut again,
            )
        };
        if status != ADAPTER_OK || again != needed {
            return if status == ADAPTER_OK {
                ERROR_KERNEL_FAILURE
            } else {
                adapter_error(status)
            };
        }
        unsafe { ptr::copy_nonoverlapping(values.as_ptr(), out, needed) };
        needed as i64
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// Most points one [`narwhal_geometry_core_face_point_normals_v1`] call takes.
pub const MAX_NORMAL_POINTS: usize = 1 << 22;

/// Exact outward unit normals at points on the faces of caller-owned BinTools bytes
/// (DraftAngleAnalysis): face `i` (`TopExp::MapShapes` order) takes the next `counts[i]`
/// of the `n` points; `out` gets 3 * n values, (0, 0, 0) where the normal is undefined.
/// Returns 0, or a negative error.
/// # Safety
/// `data` readable for `length` bytes, `counts` for `nf` u64s, `points` for 3 * `n` f64s,
/// `out` writable for 3 * `n` f64s.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_face_point_normals_v1(
    data: *const u8,
    length: usize,
    counts: *const u64,
    nf: usize,
    points: *const f64,
    n: usize,
    out: *mut f64,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES || n > MAX_NORMAL_POINTS || nf > MAX_NORMAL_POINTS {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !span_metadata_is_valid(data, length)
        || !span_metadata_is_valid(counts, nf)
        || !span_metadata_is_valid(points, 3 * n)
        || !span_metadata_is_valid(out.cast_const(), 3 * n)
        || !unsafe { std::slice::from_raw_parts(points, 3 * n) }
            .iter()
            .all(|c| c.is_finite())
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let status = unsafe {
            narwhal_occt_adapter_face_point_normals(data, length, counts, nf, points, n, out)
        };
        if status == ADAPTER_OK {
            0
        } else {
            adapter_error(status)
        }
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// Exact principal curvatures at points on the faces of caller-owned BinTools bytes
/// (CurvatureAnalysis), with the points given as for
/// [`narwhal_geometry_core_face_point_normals_v1`]: `out` gets 2 * n values, the larger
/// curvature first, positive where a solid is convex; both NaN where they are undefined.
/// Returns 0, or a negative error.
/// # Safety
/// `data` readable for `length` bytes, `counts` for `nf` u64s, `points` for 3 * `n` f64s,
/// `out` writable for 2 * `n` f64s.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_face_point_curvatures_v1(
    data: *const u8,
    length: usize,
    counts: *const u64,
    nf: usize,
    points: *const f64,
    n: usize,
    out: *mut f64,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES || n > MAX_NORMAL_POINTS || nf > MAX_NORMAL_POINTS {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !span_metadata_is_valid(data, length)
        || !span_metadata_is_valid(counts, nf)
        || !span_metadata_is_valid(points, 3 * n)
        || !span_metadata_is_valid(out.cast_const(), 2 * n)
        || !unsafe { std::slice::from_raw_parts(points, 3 * n) }
            .iter()
            .all(|c| c.is_finite())
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let status = unsafe {
            narwhal_occt_adapter_face_point_curvatures(data, length, counts, nf, points, n, out)
        };
        if status == ADAPTER_OK {
            0
        } else {
            adapter_error(status)
        }
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// Most shapes one [`narwhal_geometry_core_compound_v1`] call packs.
pub const MAX_COMPOUND_PARTS: usize = 1 << 20;

/// BinTools bytes of one compound holding the BinTools shapes in `input`, in order:
/// `input` is a sequence of `[u64 little-endian length][that many BinTools bytes]`. The parts
/// are decoded independently (they share no sub-shapes). Returns the byte count, copying only
/// when `capacity` holds it, or a negative error.
/// # Safety
/// `input` readable for `input_length` bytes, `output` writable for `capacity` bytes.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_compound_v1(
    input: *const u8,
    input_length: usize,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    if input_length == 0 || input_length > MAX_BUFFER_BYTES || capacity > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !span_metadata_is_valid(input, input_length)
        || (capacity != 0 && !span_metadata_is_valid(output.cast_const(), capacity))
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let bytes = unsafe { std::slice::from_raw_parts(input, input_length) };
        let (mut blobs, mut lengths) = (Vec::new(), Vec::new());
        let mut at = 0usize;
        while at < bytes.len() {
            let Some(head) = bytes.get(at..at + 8) else {
                return ERROR_INVALID_ARGUMENT;
            };
            let n = u64::from_le_bytes(head.try_into().unwrap_or([0; 8])) as usize;
            at += 8;
            if n > bytes.len() - at || blobs.len() == MAX_COMPOUND_PARTS {
                return ERROR_INVALID_ARGUMENT;
            }
            blobs.push(bytes[at..].as_ptr());
            lengths.push(n);
            at += n;
        }
        let mut required = 0usize;
        let status = unsafe {
            narwhal_occt_adapter_compound(
                blobs.as_ptr(),
                lengths.as_ptr(),
                blobs.len(),
                if capacity == 0 {
                    ptr::null_mut()
                } else {
                    output
                },
                capacity,
                &mut required,
            )
        };
        match status {
            ADAPTER_OK => required as i64,
            ADAPTER_BUFFER_TOO_SMALL => required as i64,
            other => adapter_error(other),
        }
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

/// Values per edge written by [`narwhal_geometry_core_edge_chain_records_v1`].
pub const EDGE_CHAIN_RECORD: usize = 15;

/// `occt_backend.edge_chain`'s exact per-edge facts for the pure-core chain planner, one row
/// of [`EDGE_CHAIN_RECORD`] f64s per unique edge in map order: flags (1 = seam or degenerate,
/// rest zero), first/last unique-vertex index (0 when absent), first/last curve point, unit D1
/// tangents there ((0,0,0) when numerically zero). Returns the edge count, writing `out` only
/// when `capacity >= 15 * count`, or a negative error.
/// # Safety
/// `data` readable for `length` bytes, `out` writable for `capacity` f64s.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_edge_chain_records_v1(
    data: *const u8,
    length: usize,
    out: *mut f64,
    capacity: usize,
) -> i64 {
    if length == 0 || length > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    if !span_metadata_is_valid(data, length)
        || (capacity != 0 && !span_metadata_is_valid(out.cast_const(), capacity))
    {
        return ERROR_INVALID_ARGUMENT;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let mut count = 0usize;
        let status = unsafe {
            narwhal_occt_adapter_edge_chain_records(data, length, ptr::null_mut(), 0, &mut count)
        };
        if status != ADAPTER_OK && status != 1 {
            return adapter_error(status);
        }
        let needed = EDGE_CHAIN_RECORD * count;
        if capacity < needed || needed == 0 {
            return count as i64;
        }
        let mut values = vec![0f64; needed];
        let mut again = 0usize;
        let status = unsafe {
            narwhal_occt_adapter_edge_chain_records(
                data,
                length,
                values.as_mut_ptr(),
                values.len(),
                &mut again,
            )
        };
        if status != ADAPTER_OK || again != count {
            return if status == ADAPTER_OK {
                ERROR_KERNEL_FAILURE
            } else {
                adapter_error(status)
            };
        }
        unsafe { ptr::copy_nonoverlapping(values.as_ptr(), out, needed) };
        count as i64
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use narwhal_detmath::DetMath;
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

    #[test]
    fn master_brep_admission_checks_the_exact_wrapper_and_stream() {
        let solid = box_bytes(2., 3., 4.);
        let admit = |bytes: &[u8], kind| unsafe {
            narwhal_geometry_core_master_brep_kind_v1(bytes.as_ptr(), bytes.len(), kind)
        };
        assert_eq!(admit(&solid, 8), 2);
        assert_eq!(admit(&solid, 2), 2);
        assert_eq!(admit(&solid, 4), ERROR_POLICY_REFUSED);
        let mut extra = solid;
        extra.push(0);
        assert_eq!(admit(&extra, 8), ERROR_MALFORMED_BREP);
    }

    #[test]
    fn cage_maps_every_exact_box_face_edge_and_vertex_batch() {
        use std::cell::{Cell, RefCell};
        thread_local! {
            static CALLS: Cell<usize> = const { Cell::new(0) };
            static RESULT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
        }
        unsafe extern "C" fn map(data: *mut f64, count: usize) -> i32 {
            CALLS.with(|calls| calls.set(calls.get() + 1));
            for row in
                unsafe { std::slice::from_raw_parts_mut(data, 3 * count) }.chunks_exact_mut(3)
            {
                row[0] += 7.;
            }
            0
        }
        unsafe extern "C" fn emit(data: *const u8, count: usize) -> i32 {
            RESULT.with(|result| {
                result
                    .borrow_mut()
                    .extend_from_slice(unsafe { std::slice::from_raw_parts(data, count) })
            });
            0
        }
        let box_bytes = box_bytes(2., 3., 4.);
        let convert = |output, capacity| unsafe {
            narwhal_geometry_core_nurbs_convert_seam_safe_v1(
                box_bytes.as_ptr(),
                box_bytes.len(),
                output,
                capacity,
            )
        };
        let required = convert(ptr::null_mut(), 0);
        assert!(required > 0);
        let mut input = vec![0; required as usize];
        assert_eq!(convert(input.as_mut_ptr(), input.len()), required);
        let mut tolerance = -1.;
        let mut detail = [0; 128];
        let status = unsafe {
            narwhal_geometry_core_cage_pole_map_v1(
                input.as_ptr(),
                input.len(),
                3,
                1,
                Some(map),
                Some(emit),
                &mut tolerance,
                detail.as_mut_ptr(),
                detail.len(),
            )
        };
        assert_eq!(status, 0, "{detail:?}");
        assert_eq!(
            CALLS.with(Cell::get),
            19,
            "6 faces, 12 edges, one vertex batch"
        );
        let output = RESULT.with(|out| out.take());
        assert_eq!(&facts(&output).1[..4], &[1, 1, 1, 6]);
        let (status, bounds) = bbox(&output, 0);
        assert_eq!(status, 0);
        for (actual, expected) in bounds.into_iter().zip([7., 0., 0., 9., 3., 4.]) {
            assert!((actual - expected).abs() < 1e-10, "{bounds:?}");
        }
        assert!((0. ..=1e-6).contains(&tolerance));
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

    fn facts(bytes: &[u8]) -> (i64, [u64; SHAPE_FACTS_LEN]) {
        let mut out = [0u64; SHAPE_FACTS_LEN];
        let status = unsafe {
            narwhal_geometry_core_shape_facts_v1(bytes.as_ptr(), bytes.len(), out.as_mut_ptr())
        };
        (status, out)
    }

    #[test]
    fn nurbs_control_points_include_face_edge_and_vertex_rows() {
        let source = box_bytes(2., 3., 4.);
        let convert = |out: &mut [u8]| unsafe {
            narwhal_geometry_core_nurbs_convert_seam_safe_v1(
                source.as_ptr(),
                source.len(),
                out.as_mut_ptr(),
                out.len(),
            )
        };
        let n = convert(&mut []);
        assert!(n > 0);
        let mut converted = vec![0; n as usize];
        assert_eq!(convert(&mut converted), n);
        let points = |out: &mut [f64]| unsafe {
            narwhal_geometry_core_nurbs_control_points_v1(
                converted.as_ptr(),
                converted.len(),
                out.as_mut_ptr(),
                out.len(),
            )
        };
        // Six four-pole planes, twelve two-pole edges and eight vertices.
        let required = 3 * (6 * 4 + 12 * 2 + 8);
        assert_eq!(points(&mut []), required as i64);
        let mut short = [-123.; 3];
        assert_eq!(points(&mut short), required as i64);
        assert_eq!(short, [-123.; 3]);
        let mut output = vec![0.; required];
        assert_eq!(points(&mut output), required as i64);
        let mut vertices: Vec<_> = output[3 * 48..]
            .chunks_exact(3)
            .map(|p| (p[0] as i32, p[1] as i32, p[2] as i32))
            .collect();
        vertices.sort_unstable();
        assert_eq!(
            vertices,
            [
                (0, 0, 0),
                (0, 0, 4),
                (0, 3, 0),
                (0, 3, 4),
                (2, 0, 0),
                (2, 0, 4),
                (2, 3, 0),
                (2, 3, 4)
            ]
        );
    }

    fn replayed(json: &str) -> Vec<u8> {
        crate::recipe::replay_recipe(json.as_bytes(), 0).expect("the recipe replays")
    }

    #[test]
    fn shape_facts_name_exact_faces_and_airtightness() {
        // [valid, solids, airtight, faces, plane, cylinder, cone, sphere, torus, bezier,
        //  bspline, revolution, extrusion, offset, other]
        let cylinder = replayed(r#"{"kind":"cylinder","radius":3,"height":5}"#);
        assert_eq!(
            facts(&cylinder),
            (0, [1, 1, 1, 3, 2, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0])
        );
        assert_eq!(
            facts(&box_bytes(1., 2., 3.)),
            (0, [1, 1, 1, 6, 6, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0])
        );
        let drilled = replayed(
            r#"{"kind":"boolean","op":"DIFFERENCE","a":{"kind":"box","dx":10,"dy":10,"dz":4},"b":{"kind":"cylinder","radius":2,"height":10,"xform":[1,0,0,5, 0,1,0,5, 0,0,1,-3, 0,0,0,1]}}"#,
        );
        assert_eq!(
            facts(&drilled),
            (0, [1, 1, 1, 7, 6, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0])
        );
        let sphere = replayed(r#"{"kind":"sphere","radius":2}"#);
        let (status, out) = facts(&sphere);
        assert_eq!((status, out[2], out[7]), (0, 1, 1));
    }

    fn face_summaries(bytes: &[u8]) -> Vec<(u32, f64)> {
        let n = unsafe {
            narwhal_geometry_core_face_summaries_v1(bytes.as_ptr(), bytes.len(), ptr::null_mut(), 0)
        };
        assert!(n >= 0, "{n}");
        let mut out = vec![0f64; 2 * n as usize];
        let again = unsafe {
            narwhal_geometry_core_face_summaries_v1(
                bytes.as_ptr(),
                bytes.len(),
                out.as_mut_ptr(),
                out.len(),
            )
        };
        assert_eq!(again, n);
        out.chunks(2).map(|r| (r[0] as u32, r[1])).collect()
    }

    #[test]
    fn face_summaries_name_each_face_with_its_exact_area() {
        // r=3 h=5 cylinder: two 9pi discs and one 30pi wall, still a CYLINDER.
        let cylinder = replayed(r#"{"kind":"cylinder","radius":3,"height":5}"#);
        let mut rows = face_summaries(&cylinder);
        rows.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
        assert_eq!(rows.iter().map(|r| r.0).collect::<Vec<_>>(), [0, 0, 1]);
        let pi = std::f64::consts::PI;
        for (row, want) in rows.iter().zip([9.0 * pi, 9.0 * pi, 30.0 * pi]) {
            assert!((row.1 - want).abs() < 1e-9, "{rows:?}");
        }
        let block = face_summaries(&box_bytes(1., 2., 3.));
        let mut areas: Vec<f64> = block.iter().map(|r| r.1).collect();
        areas.sort_by(f64::total_cmp);
        for (got, want) in areas.iter().zip([2.0, 2.0, 3.0, 3.0, 6.0, 6.0]) {
            assert!((got - want).abs() < 1e-12, "{areas:?}");
        }
        assert!(block.iter().all(|r| r.0 == 0));
        let short = unsafe {
            narwhal_geometry_core_face_summaries_v1(cylinder.as_ptr(), 0, ptr::null_mut(), 0)
        };
        assert_eq!(short, ERROR_LIMIT_EXCEEDED);
    }

    #[test]
    fn shape_facts_open_face_is_not_airtight_and_refuses_bad_transport() {
        // The cylinder's side wall alone: valid, curved, but no solid and no closed shell.
        let walls: Vec<_> = (1..=3)
            .map(|index| {
                facts(&replayed(&format!(
                    r#"{{"kind":"face","a":{{"kind":"cylinder","radius":3,"height":5}},"index":{index}}}"#
                )))
            })
            .filter(|(_, out)| out[5] == 1)
            .collect();
        assert_eq!(walls.len(), 1);
        let (status, out) = walls[0];
        assert_eq!((status, out[0], out[1], out[2], out[3]), (0, 1, 0, 0, 1));
        let a = box_bytes(1., 1., 1.);
        assert_eq!(facts(&a[..8]).0, ERROR_MALFORMED_BREP);
        let mut out = [0u64; SHAPE_FACTS_LEN];
        assert_eq!(
            unsafe { narwhal_geometry_core_shape_facts_v1(a.as_ptr(), 0, out.as_mut_ptr()) },
            ERROR_LIMIT_EXCEEDED
        );
        assert_eq!(
            unsafe { narwhal_geometry_core_shape_facts_v1(a.as_ptr(), a.len(), ptr::null_mut()) },
            ERROR_INVALID_ARGUMENT
        );
    }

    fn mass(bytes: &[u8], solid: u32) -> (i64, [f64; MASS_PROPERTIES_LEN]) {
        let mut out = [0f64; MASS_PROPERTIES_LEN];
        let status = unsafe {
            narwhal_geometry_core_mass_properties_v1(
                bytes.as_ptr(),
                bytes.len(),
                solid,
                out.as_mut_ptr(),
            )
        };
        (status, out)
    }

    #[test]
    fn mass_properties_are_exact_on_curved_solids() {
        use std::f64::consts::PI;
        let (status, m) = mass(&replayed(r#"{"kind":"cylinder","radius":3,"height":5}"#), 1);
        assert_eq!((status, m[0]), (0, 0.0));
        assert!(
            (m[1] - (2.0 * PI * 9.0 + 2.0 * PI * 15.0)).abs() < 1e-9,
            "{m:?}"
        );
        assert!((m[9] - PI * 45.0).abs() < 1e-9, "{m:?}");
        assert!((m[13] - 2.5).abs() < 1e-9 && m[11].abs() < 1e-9, "{m:?}");
        assert!(
            m[2] > 0.0 && m[2] < 1e-6 && m[10] > 0.0 && m[10] < 1e-6,
            "{m:?}"
        );
        let (status, s) = mass(&replayed(r#"{"kind":"sphere","radius":2}"#), 0);
        assert_eq!(status, 0);
        assert!((s[1] - 16.0 * PI).abs() < 1e-9 && s[9].is_nan(), "{s:?}");
        // A prism over a knotted cubic is not elementary: it is measured on its conversion.
        let prism = replayed(
            r#"{"kind":"extrusion","profile":{"ctype":"nurbs","degree":3,"poles":[[0,0,0],[1,2,0],[3,1,0],[4,3,0],[6,0,0]],"knots":[0,0,0,1,2,2,2]},"dir":[0,0,4],"solid":false}"#,
        );
        let (status, p) = mass(&prism, 0);
        assert_eq!((status, p[0]), (0, 1.0), "{p:?}");
        assert!(p[1] > 24.0 && (p[5] - 2.0).abs() < 1e-9, "{p:?}");
        let bad = box_bytes(1., 1., 1.);
        assert_eq!(mass(&bad[..8], 1).0, ERROR_MALFORMED_BREP);
        assert_eq!(mass(&bad, 2).0, ERROR_INVALID_ARGUMENT);
    }

    #[test]
    fn mass_report_floors_errors_and_takes_the_tight_value() {
        let mut raw = [0f64; 17];
        raw[0] = 2.0;
        raw[1..9].copy_from_slice(&[4.0, 1.0, 0.0, 0.0, 4.5, 1.0, 0.0, 0.0]);
        raw[9..17].copy_from_slice(&[8.0, 0.0, 0.0, 1.0, 8.0, 0.0, 0.0, 1.0]);
        let r = mass_report(&raw);
        assert_eq!((r[0], r[1], r[2]), (2.0, 4.5, 0.5));
        assert_eq!(r[6], 4.5f64.sqrt() * MASS_ERR_FLOOR);
        assert_eq!((r[9], r[10]), (8.0, 8.0 * MASS_ERR_FLOOR));
    }

    fn bbox(bytes: &[u8], parallel: u32) -> (i64, [f64; 6]) {
        let mut out = [0f64; 6];
        let status = unsafe {
            narwhal_geometry_core_tight_bbox_v1(
                bytes.as_ptr(),
                bytes.len(),
                parallel,
                out.as_mut_ptr(),
            )
        };
        (status, out)
    }

    fn close(a: &[f64; 6], b: &[f64; 6], tol: f64) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() <= tol)
    }

    #[test]
    fn tight_bbox_is_exact_on_curved_and_bspline_solids() {
        let (status, b) = bbox(&replayed(r#"{"kind":"cylinder","radius":3,"height":5}"#), 0);
        assert_eq!(status, 0);
        assert!(close(&b, &[-3., -3., 0., 3., 3., 5.], 1e-12), "{b:?}");
        // A NURBS-converted sphere: the optimal box alone falls inside at the seam, so every
        // side is measured; both the serial and the parallel query reach the true extremes.
        let sphere = replayed(r#"{"kind":"sphere","radius":2}"#);
        let mut out = vec![0; 1];
        let mut required = 0usize;
        let n = unsafe {
            narwhal_geometry_core_nurbs_convert_seam_safe_v1(
                sphere.as_ptr(),
                sphere.len(),
                ptr::null_mut(),
                0,
            )
        };
        assert!(n > 0);
        out.resize(n as usize, 0);
        let written = unsafe {
            narwhal_geometry_core_nurbs_convert_seam_safe_v1(
                sphere.as_ptr(),
                sphere.len(),
                out.as_mut_ptr(),
                out.len(),
            )
        };
        required += written as usize;
        assert_eq!(required, out.len());
        for parallel in [0, 1] {
            let (status, b) = bbox(&out, parallel);
            assert_eq!(status, 0);
            assert!(
                close(&b, &[-2., -2., -2., 2., 2., 2.], 1e-6),
                "{parallel}: {b:?}"
            );
        }
        // An ellipsoid is one B-spline face: the optimal box pads it by the 1e-7 edge
        // tolerance (MEASURED), and only the measured sides reach the true extremes.
        let ellipsoid = replayed(
            r#"{"kind":"sphere","radius":1,"xform":[2,0,0,0, 0,3,0,0, 0,0,4,0, 0,0,0,1]}"#,
        );
        for parallel in [0, 1] {
            let (status, b) = bbox(&ellipsoid, parallel);
            assert_eq!(status, 0);
            assert!(
                close(&b, &[-2., -3., -4., 2., 3., 4.], 1e-9),
                "{parallel}: {b:?}"
            );
        }
        let a = box_bytes(1., 1., 1.);
        assert_eq!(bbox(&a[..8], 0).0, ERROR_MALFORMED_BREP);
        assert_eq!(bbox(&a, 2).0, ERROR_INVALID_ARGUMENT);
    }

    fn edges(bytes: &[u8]) -> Vec<serde_json::Value> {
        let n = unsafe {
            narwhal_geometry_core_edge_curves_v1(bytes.as_ptr(), bytes.len(), ptr::null_mut(), 0)
        };
        assert!(n > 0, "{n}");
        let mut out = vec![0u8; n as usize];
        let written = unsafe {
            narwhal_geometry_core_edge_curves_v1(
                bytes.as_ptr(),
                bytes.len(),
                out.as_mut_ptr(),
                out.len(),
            )
        };
        assert_eq!(written, n);
        serde_json::from_slice(&out).expect("edge curves are JSON")
    }

    fn creases(bytes: &[u8]) -> Vec<serde_json::Value> {
        let call = |out: &mut [u8]| unsafe {
            let ptr = if out.is_empty() {
                ptr::null_mut()
            } else {
                out.as_mut_ptr()
            };
            narwhal_geometry_core_extrusion_creases_v1(bytes.as_ptr(), bytes.len(), ptr, out.len())
        };
        let n = call(&mut []);
        assert!(n > 0, "{n}");
        let mut out = vec![0u8; n as usize];
        assert_eq!(call(&mut out), n);
        serde_json::from_slice(&out).expect("creases are JSON")
    }

    fn isocurves(bytes: &[u8], count: u32) -> Vec<serde_json::Value> {
        let call = |out: &mut [u8]| unsafe {
            let ptr = if out.is_empty() {
                ptr::null_mut()
            } else {
                out.as_mut_ptr()
            };
            narwhal_geometry_core_wireframe_isocurves_v1(
                bytes.as_ptr(),
                bytes.len(),
                count,
                ptr,
                out.len(),
            )
        };
        let n = call(&mut []);
        assert!(n > 0, "{n}");
        let mut out = vec![0u8; n as usize];
        assert_eq!(call(&mut out), n);
        serde_json::from_slice(&out).expect("isocurves are JSON")
    }

    /// The euclidean points of an isocurve record's poles.
    fn record_poles(c: &serde_json::Value) -> Vec<[f64; 3]> {
        c["poles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| [0, 1, 2].map(|k| p[k].as_f64().unwrap()))
            .collect()
    }

    /// ExtractWireframe's isocurves are the surfaces' own exact isocurves at the display's
    /// parameters, clipped to the face, and planar faces have none.
    #[test]
    fn wireframe_isocurves_are_exact_and_clipped_to_the_face() {
        assert!(
            isocurves(&box_bytes(1., 1., 1.), 1).is_empty(),
            "planes: none"
        );
        // Cylinder r=1 h=2: one vertical line over the full height, one circle at z=1.
        let cyl = replayed(r#"{"kind":"cylinder","radius":1,"height":2}"#);
        let found = isocurves(&cyl, 1);
        assert_eq!(found.len(), 2, "{found:?}");
        let (mut lines, mut circles) = (0, 0);
        for c in &found {
            let poles = record_poles(c);
            let weights: Vec<f64> = c["weights"]
                .as_array()
                .unwrap()
                .iter()
                .map(|w| w.as_f64().unwrap())
                .collect();
            if c["degree"] == 1 {
                lines += 1;
                let mut z: Vec<f64> = poles.iter().map(|p| p[2]).collect();
                z.sort_by(f64::total_cmp);
                assert!((z[0]).abs() < 1e-9 && (z[z.len() - 1] - 2.0).abs() < 1e-9);
                let r = narwhal_detmath::DetMath::dhypot(poles[0][0], poles[0][1]);
                assert!((r - 1.0).abs() < 1e-9, "on the wall: {poles:?}");
            } else {
                circles += 1;
                assert_eq!(c["degree"], 2, "a rational circle, not a polygon");
                assert!(weights.iter().any(|w| (w - 1.0).abs() > 1e-6));
                assert!(poles.iter().all(|p| (p[2] - 1.0).abs() < 1e-9), "{poles:?}");
            }
        }
        assert_eq!((lines, circles), (1, 1));
        // Sphere r=2: the equator (z=0) and a half meridian, both rational degree 2.
        let sphere = replayed(r#"{"kind":"sphere","radius":2}"#);
        let found = isocurves(&sphere, 1);
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found.iter().all(|c| c["degree"] == 2));
        assert!(found
            .iter()
            .any(|c| record_poles(c).iter().all(|p| p[2].abs() < 1e-9)));
        // Two per direction: four.
        assert_eq!(isocurves(&cyl, 2).len(), 4);
        let n = unsafe {
            narwhal_geometry_core_wireframe_isocurves_v1(
                cyl.as_ptr(),
                cyl.len(),
                0,
                ptr::null_mut(),
                0,
            )
        };
        assert_eq!(n, ERROR_INVALID_ARGUMENT);
    }

    #[test]
    fn extrusion_creases_follow_profile_kinks_inside_the_trims() {
        // A historical one-edge extrusion of a degree-1 profile (0,0)-(2,0)-(2,2)-(4,3): two
        // G1 breaks, so two creases at x = 2, each the full height, as lines.
        let profile = r#"{"ctype":"nurbs","degree":1,"poles":[[0,0,0],[2,0,0],[2,2,0],[4,3,0]],"knots":[0,1,2,3]}"#;
        let legacy = replayed(&format!(
            r#"{{"kind":"extrusion","profile":{profile},"dir":[0,0,5],"solid":false}}"#
        ));
        let found = creases(&legacy);
        assert_eq!(found.len(), 2, "{found:?}");
        let mut feet: Vec<(f64, f64)> = Vec::new();
        for crease in &found {
            assert_eq!(crease["degree"], 1);
            let poles = crease["poles"].as_array().unwrap();
            let z: Vec<f64> = poles.iter().map(|p| p[2].as_f64().unwrap()).collect();
            assert_eq!((z[0].min(z[1]), z[0].max(z[1])), (0.0, 5.0));
            feet.push((poles[0][0].as_f64().unwrap(), poles[0][1].as_f64().unwrap()));
        }
        feet.sort_by(|a, b| a.1.total_cmp(&b.1));
        assert_eq!(feet, [(2.0, 0.0), (2.0, 2.0)]);
        // The versioned recipe splits the profile at its kinks: no hidden crease remains.
        let split = profile.replace(r#""knots""#, r#""extrusion_kinks":1,"knots""#);
        let upgraded = replayed(&format!(
            r#"{{"kind":"extrusion","profile":{split},"dir":[0,0,5],"solid":false}}"#
        ));
        assert!(creases(&upgraded).is_empty());
        // A collinear interior knot at (1, 0) is smooth: only the corner at (2, 0) creases.
        let straight = replayed(
            r#"{"kind":"extrusion","profile":{"ctype":"nurbs","degree":1,"poles":[[0,0,0],[1,0,0],[2,0,0],[2,2,0]],"knots":[0,1,2,3]},"dir":[0,0,5],"solid":false}"#,
        );
        let found = creases(&straight);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0]["poles"][0][0], 2.0);
        let cylinder = replayed(r#"{"kind":"cylinder","radius":3,"height":5}"#);
        assert!(creases(&cylinder).is_empty());
    }

    fn outlines(bytes: &[u8], frame: [f64; 6], tangent: u32) -> Vec<serde_json::Value> {
        let call = |out: &mut [u8]| unsafe {
            let ptr = if out.is_empty() {
                ptr::null_mut()
            } else {
                out.as_mut_ptr()
            };
            narwhal_geometry_core_visible_outlines_v1(
                bytes.as_ptr(),
                bytes.len(),
                frame.as_ptr(),
                tangent,
                ptr,
                out.len(),
            )
        };
        let n = call(&mut []);
        assert!(n > 0, "{n}");
        let mut out = vec![0u8; n as usize];
        assert_eq!(call(&mut out), n);
        serde_json::from_slice(&out).expect("outlines are JSON")
    }

    #[test]
    fn visible_outlines_hide_children_together_in_world_space() {
        // Three unit boxes: A at the origin, B beside it (x + 3), C straight behind A (y + 5).
        // Seen from the front (eye at -y), A and B each show their 4 edges and C none.
        let shift = |x: f64, y: f64| format!("[1,0,0,{x},0,1,0,{y},0,0,1,0,0,0,0,1]");
        let unit = r#""kind":"box","dx":1,"dy":1,"dz":1"#;
        let boxes = replayed(&format!(
            r#"{{"kind":"boolean","op":"UNION","a":{{"kind":"boolean","op":"UNION","a":{{{unit}}},"b":{{{unit},"xform":{}}}}},"b":{{{unit},"xform":{}}}}}"#,
            shift(3., 0.),
            shift(0., 5.)
        ));
        let front = [0., -1., 0., 1., 0., 0.];
        let curves = outlines(&boxes, front, 1);
        let per = |i: u64| curves.iter().filter(|c| c["index"] == i).count();
        let mut counts = [per(1), per(2), per(3)];
        counts.sort_unstable();
        assert_eq!(counts, [0, 4, 4], "{curves:?}");
        let mut lows: Vec<f64> = (1..=3)
            .filter(|i| per(*i) > 0)
            .map(|i| {
                curves
                    .iter()
                    .filter(|c| c["index"] == i)
                    .flat_map(|c| c["poles"].as_array().unwrap().iter())
                    .map(|p| p[0].as_f64().unwrap())
                    .fold(f64::INFINITY, f64::min)
            })
            .collect();
        lows.sort_by(f64::total_cmp);
        assert_eq!(
            lows,
            [0.0, 3.0],
            "A and B keep their own world x: {curves:?}"
        );
        for curve in &curves {
            // Every curve stays with its own child: all of one child's curves lie on A or B.
            let child = curves.iter().filter(|c| c["index"] == curve["index"]);
            let low = child
                .flat_map(|c| c["poles"].as_array().unwrap().iter())
                .map(|p| p[0].as_f64().unwrap())
                .fold(f64::INFINITY, f64::min);
            assert!(low == 0.0 || low == 3.0, "{curves:?}");
            for pole in curve["poles"].as_array().unwrap() {
                let [x, y, z] = [0, 1, 2].map(|k| pole[k].as_f64().unwrap());
                assert!(y.abs() < 1e-12, "{curve}");
                assert!((low - 1e-9..=low + 1.0 + 1e-9).contains(&x), "{curve}");
                assert!((-1e-9..=1.0 + 1e-9).contains(&z), "{curve}");
            }
        }
        // The input is a list of children: a bare solid is refused, as is a degenerate view.
        let cylinder = replayed(r#"{"kind":"cylinder","radius":3,"height":5}"#);
        let refused = |bytes: &[u8], frame: [f64; 6]| unsafe {
            narwhal_geometry_core_visible_outlines_v1(
                bytes.as_ptr(),
                bytes.len(),
                frame.as_ptr(),
                1,
                ptr::null_mut(),
                0,
            )
        };
        assert_eq!(refused(&cylinder, front), ERROR_INVALID_ARGUMENT);
        assert_eq!(
            refused(&boxes, [0., 1., 0., 0., 1., 0.]),
            ERROR_INVALID_ARGUMENT
        );
    }

    #[test]
    fn protocol_numbers_keep_their_historical_spelling() {
        let cases: [(f64, &str); 14] = [
            (1e-7, "1e-07"),
            (1e16, "1e+16"),
            (1e15, "1000000000000000.0"),
            (123456789012345678.0, "1.2345678901234568e+17"),
            (0.0001, "0.0001"),
            (0.00012, "0.00012"),
            (1.5e-5, "1.5e-05"),
            (-0.0, "-0.0"),
            (3.0, "3.0"),
            (2.5e-300, "2.5e-300"),
            (1.0 / 3.0, "0.3333333333333333"),
            (-1e-4, "-0.0001"),
            (1e22, "1e+22"),
            (5e-324, "5e-324"),
        ];
        for (value, text) in cases {
            assert_eq!(protocol_number(value), text, "{value:e}");
        }
        assert_eq!(
            protocol_number(-7.347880794884119e-16),
            "-7.347880794884119e-16"
        );
    }

    #[test]
    fn brep_description_shares_topology_and_spells_exact_numbers() {
        let cylinder = replayed(r#"{"kind":"cylinder","radius":3,"height":5}"#);
        let call = |out: &mut [u8]| unsafe {
            let ptr = if out.is_empty() {
                ptr::null_mut()
            } else {
                out.as_mut_ptr()
            };
            narwhal_geometry_core_brep_description_v1(
                cylinder.as_ptr(),
                cylinder.len(),
                ptr,
                out.len(),
            )
        };
        let n = call(&mut []);
        assert!(n > 0, "{n}");
        let mut out = vec![0u8; n as usize];
        assert_eq!(call(&mut out), n);
        let text = String::from_utf8(out).unwrap();
        let heads: Vec<&str> = text
            .lines()
            .filter(|l| {
                ["ONBREP", "tol", "vertices", "edges", "faces"]
                    .contains(&l.split(' ').next().unwrap_or(""))
            })
            .collect();
        // Two circles and one seam shared by three faces, two vertices.
        assert_eq!(
            heads,
            ["ONBREP 1", "tol 1e-07", "vertices 2", "edges 3", "faces 3"]
        );
        assert_eq!(text.lines().nth(3), Some("3.0 -7.347880794884119e-16 5.0"));
        assert!(!text.bytes().any(|b| b == 1), "every placeholder expanded");
    }

    #[test]
    fn edge_curves_are_exact_unique_and_indexed() {
        // A cylinder: two circles and one seam line; the seam's two uses are ONE edge.
        let curves = edges(&replayed(r#"{"kind":"cylinder","radius":3,"height":5}"#));
        assert_eq!(curves.len(), 3);
        let mut indices: Vec<u64> = curves
            .iter()
            .map(|c| c["index"].as_u64().unwrap())
            .collect();
        indices.sort_unstable();
        assert_eq!(indices, [1, 2, 3]);
        let circles: Vec<_> = curves.iter().filter(|c| c["degree"] == 2).collect();
        assert_eq!(circles.len(), 2);
        for circle in circles {
            let poles = circle["poles"].as_array().unwrap();
            assert_eq!(poles.len(), 7);
            let weights: Vec<f64> = circle["weights"]
                .as_array()
                .unwrap()
                .iter()
                .map(|w| w.as_f64().unwrap())
                .collect();
            assert!(
                weights.iter().any(|w| (w - 0.5).abs() < 1e-12),
                "{weights:?}"
            );
            assert_eq!(circle["knots"].as_array().unwrap().len(), 7 + 2 - 1);
            for (pole, w) in poles.iter().zip(&weights) {
                let p: Vec<f64> = pole
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_f64().unwrap())
                    .collect();
                // Euclidean poles: unit-weight ones lie ON the circle or at its corners.
                let r = (p[0] * p[0] + p[1] * p[1]).sqrt();
                // ...and the half-weight corners of its 120-degree arcs sit at 2r, EUCLIDEAN
                // (premultiplied by w they would read r).
                let expected = if (w - 1.0).abs() < 1e-12 { 3.0 } else { 6.0 };
                assert!((r - expected).abs() < 1e-9, "{p:?} w={w}");
            }
        }
        let line = curves.iter().find(|c| c["degree"] == 1).unwrap();
        assert_eq!(line["poles"].as_array().unwrap().len(), 2);
        assert_eq!(line["knots"].as_array().unwrap().len(), 2);
        // A sphere's pole edges are degenerate: only its seam is drawable.
        let sphere = edges(&replayed(r#"{"kind":"sphere","radius":2}"#));
        assert_eq!(sphere.len(), 1);
        // A box: 12 straight edges, every one once.
        assert_eq!(edges(&box_bytes(1., 2., 3.)).len(), 12);
        let a = box_bytes(1., 1., 1.);
        assert_eq!(
            unsafe { narwhal_geometry_core_edge_curves_v1(a.as_ptr(), 8, ptr::null_mut(), 0) },
            ERROR_MALFORMED_BREP
        );
    }

    #[test]
    fn edge_records_refuse_truncation() {
        assert_eq!(edge_curves_json(&[]).as_deref(), Some("[]"));
        assert!(edge_curves_json(&[1.0, 1.0, 2.0, 2.0, 0.0]).is_none());
        assert!(edge_curves_json(&[1.5, 1.0, 0.0, 0.0]).is_none());
    }

    fn distances(bytes: &[u8], points: &[[f64; 3]]) -> Vec<f64> {
        let mut out = vec![0f64; points.len()];
        let status = unsafe {
            narwhal_geometry_core_distances_v1(
                bytes.as_ptr(),
                bytes.len(),
                points.as_ptr().cast(),
                points.len(),
                out.as_mut_ptr(),
            )
        };
        assert_eq!(status, 0);
        out
    }

    fn part_distances(bytes: &[u8], kind: u32, points: &[[f64; 3]]) -> (usize, Vec<f64>) {
        let call = |out: &mut [f64]| unsafe {
            narwhal_geometry_core_subshape_distances_v1(
                bytes.as_ptr(),
                bytes.len(),
                kind,
                points.as_ptr().cast(),
                points.len(),
                out.as_mut_ptr(),
                out.len(),
            )
        };
        let parts = call(&mut []);
        assert!(parts > 0, "{parts}");
        let mut out = vec![0f64; points.len() * parts as usize];
        assert_eq!(call(&mut out), parts);
        (parts as usize, out)
    }

    #[test]
    fn decoded_distance_cache_never_serves_a_changed_shape() {
        // Same byte length, different geometry: a cache keyed by anything weaker than the
        // exact bytes would answer the second box with the first box's distance.
        let point = [[4.0, 0.5, 0.5]];
        let small = box_bytes(1., 1., 1.);
        let large = box_bytes(2., 1., 1.);
        assert_eq!(small.len(), large.len());
        assert_ne!(small, large);
        for _ in 0..2 {
            assert_eq!(distances(&small, &point), [3.0]);
            assert_eq!(distances(&large, &point), [2.0]);
            // The reused per-shape query must measure each new point, inside or out.
            let several = [[0.5, 0.5, 0.5], [0.5, 0.5, 3.0], [4.0, 0.5, 0.5]];
            assert_eq!(distances(&small, &several), [0.0, 2.0, 3.0]);
            assert_eq!(distances(&small, &several[1..2]), [2.0]);
            let (faces, per) = part_distances(&large, 0, &point);
            assert_eq!(faces, 6);
            assert!(per.contains(&2.0), "{per:?}");
            assert!(per.iter().all(|d| *d >= 2.0), "{per:?}");
        }
    }

    /// A circle of radius 2 swept along a straight rail to a point is the true cone, and it
    /// ends in the apex itself, whichever end of the rail the section stands at.
    #[test]
    fn a_sweep_to_a_point_along_a_line_is_the_exact_cone() {
        let line = r#"{"ctype":"line","a":[0,0,0],"b":[0,0,10]}"#;
        for (z, key, apex) in [(0.0, "end_point", 10.0), (10.0, "start_point", 0.0)] {
            let circle =
                format!(r#"{{"ctype":"circle","center":[0,0,{z}],"normal":[0,0,1],"radius":2}}"#);
            let bytes = replayed(&format!(
                r#"{{"kind":"sweep1","rail":{line},"section":{circle},"{key}":[0,0,{apex}]}}"#
            ));
            let mut points = vec![[0.0, 0.0, apex]];
            for k in 0..40 {
                let (s, c) = (f64::from(k) * 0.7).dsin_cos();
                let t = f64::from(k) / 40.0;
                let r = 2.0 * (1.0 - t);
                points.push([r * c, r * s, z + (apex - z) * t]);
            }
            let d = distances(&bytes, &points);
            assert!(d.iter().all(|d| *d < 1e-12), "{key}: {d:?}");
            assert_eq!(part_distances(&bytes, 0, &points[..1]).0, 1);
        }
    }

    /// Along a quarter of a circle the section keeps its shape, stays square to the rail and
    /// shrinks evenly along it to the point.
    #[test]
    fn a_sweep_to_a_point_along_an_arc_shrinks_evenly() {
        let rail = format!(
            r#"{{"ctype":"arc","center":[0,0,0],"normal":[0,0,1],"xaxis":[1,0,0],"radius":10,"start":0,"end":{}}}"#,
            std::f64::consts::FRAC_PI_2
        );
        let circle = r#"{"ctype":"circle","center":[10,0,0],"normal":[0,1,0],"radius":1}"#;
        let bytes = replayed(&format!(
            r#"{{"kind":"sweep1","rail":{rail},"section":{circle},"end_point":[0,10,0]}}"#
        ));
        let mut points = vec![[0.0, 10.0, 0.0]];
        for i in 0..=8 {
            let t = f64::from(i) / 8.0;
            let (sa, ca) = (t * std::f64::consts::FRAC_PI_2).dsin_cos();
            for k in 0..8 {
                let (s, c) = (f64::from(k) * std::f64::consts::FRAC_PI_4).dsin_cos();
                let r = 1.0 - t;
                points.push([(10.0 + r * c) * ca, (10.0 + r * c) * sa, r * s]);
            }
        }
        let d = distances(&bytes, &points);
        assert!(d.iter().all(|d| *d < 1e-6), "{d:?}");
        // The point is the rail's own end, and there is one.
        for (point, why) in [
            (r#""end_point":[0,10.1,0]"#, ""),
            (r#""start_point":[0,10,0]"#, ""),
            (
                r#""start_point":[10,0,0],"end_point":[0,10,0]"#,
                "at one end only",
            ),
        ] {
            let recipe = format!(r#"{{"kind":"sweep1","rail":{rail},"section":{circle},{point}}}"#);
            let refused = crate::recipe::replay_recipe(recipe.as_bytes(), 0).unwrap_err();
            assert!(refused.detail.contains(why), "{}", refused.detail);
        }
    }

    /// Two circles of radius 1 on both sides of a ring of radius 10 and the sweep on from the
    /// second to the first: the torus, one face without a gap.
    #[test]
    fn a_closed_sweep_of_equal_circles_is_the_torus() {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let ring = |c: [f64; 3], x: [f64; 3], y: [f64; 3], r: f64| {
            let q = [
                [1, 0],
                [1, 1],
                [0, 1],
                [-1, 1],
                [-1, 0],
                [-1, -1],
                [0, -1],
                [1, -1],
                [1, 0],
            ];
            let poles: Vec<[f64; 3]> = q
                .iter()
                .map(|q| {
                    [0, 1, 2].map(|k| c[k] + r * (f64::from(q[0]) * x[k] + f64::from(q[1]) * y[k]))
                })
                .collect();
            serde_json::json!({"ctype": "nurbs", "degree": 2, "poles": poles,
                "weights": [1.0, w, 1.0, w, 1.0, w, 1.0, w, 1.0],
                "knots": [0., 0., 1., 1., 2., 2., 3., 3., 4., 4.]})
        };
        let z = [0., 0., 1.];
        let recipe = |at: [f64; 2]| {
            serde_json::json!({"kind": "sweep1_closed_approx", "version": 1,
                "rail": ring([0.; 3], [1., 0., 0.], [0., 1., 0.], 10.),
                "sections": [ring([10., 0., 0.], [1., 0., 0.], z, 1.),
                    ring([-10., 0., 0.], [-1., 0., 0.], z, 1.)],
                "parameters": at, "tolerance": 1e-6})
            .to_string()
        };
        let bytes = replayed(&recipe([0.0, 2.0]));
        let points: Vec<[f64; 3]> = (0..60)
            .map(|k| {
                let (sa, ca) = (f64::from(k) * 0.21).dsin_cos();
                let (sb, cb) = (f64::from(k) * 1.3).dsin_cos();
                [(10.0 + cb) * ca, (10.0 + cb) * sa, sb]
            })
            .collect();
        let d = distances(&bytes, &points);
        assert!(d.iter().all(|d| *d < 1e-6), "{d:?}");
        assert_eq!(part_distances(&bytes, 0, &points[..1]).0, 1);
        let refused = crate::recipe::replay_recipe(recipe([1.0, 1.0]).as_bytes(), 0).unwrap_err();
        assert!(refused.detail.contains("same place"), "{}", refused.detail);
        let mut mixed: serde_json::Value = serde_json::from_str(&recipe([0.0, 2.0])).unwrap();
        mixed["sections"][1] =
            serde_json::json!({"ctype": "line", "a": [-11, 0, 0], "b": [-9, 0, 0]});
        let refused = crate::recipe::replay_recipe(mixed.to_string().as_bytes(), 0).unwrap_err();
        assert!(
            refused.detail.contains("all open or all closed"),
            "{}",
            refused.detail
        );
    }

    #[test]
    fn distances_are_exact_to_curved_surfaces_and_parts() {
        let cylinder = replayed(r#"{"kind":"cylinder","radius":3,"height":5}"#);
        // Outside the wall, inside the solid (distance 0), above the lid, on the rim.
        let points = [
            [5.0, 0.0, 2.0],
            [1.0, 0.0, 2.0],
            [0.0, 0.0, 7.0],
            [0.0, 3.0, 5.0],
        ];
        let d = distances(&cylinder, &points);
        let expected = [2.0, 0.0, 2.0, 0.0];
        for (got, want) in d.iter().zip(expected) {
            assert!((got - want).abs() < 1e-12, "{d:?}");
        }
        // Per face: the point at (1, 0, 2) is 2 from the wall and 2 / 3 from the lids.
        let (faces, per) = part_distances(&cylinder, 0, &points[1..2]);
        assert_eq!(faces, 3);
        let mut sorted = per.clone();
        sorted.sort_by(f64::total_cmp);
        for (got, want) in sorted.iter().zip([2.0, 2.0, 3.0]) {
            assert!((got - want).abs() < 1e-12, "{per:?}");
        }
        // Per edge for two points: two circles and a seam, row-major by point.
        let (edges, per) = part_distances(&cylinder, 1, &points[2..4]);
        assert_eq!((edges, per.len()), (3, 6));
        assert!(per[3..].iter().any(|d| d.abs() < 1e-12), "{per:?}");
        assert!(per[..3].iter().all(|d| *d >= 2.0 - 1e-12), "{per:?}");
        let mut m = f64::NAN;
        let other = box_bytes(1., 1., 1.);
        let far = replayed(
            r#"{"kind":"sphere","radius":1,"xform":[1,0,0,10, 0,1,0,0, 0,0,1,0, 0,0,0,1]}"#,
        );
        assert_eq!(
            unsafe {
                narwhal_geometry_core_minimum_distance_v1(
                    cylinder.as_ptr(),
                    cylinder.len(),
                    far.as_ptr(),
                    far.len(),
                    &mut m,
                )
            },
            0
        );
        assert!((m - 6.0).abs() < 1e-12, "{m}");
        let nan = [[f64::NAN, 0.0, 0.0]];
        let mut out = [0f64];
        assert_eq!(
            unsafe {
                narwhal_geometry_core_distances_v1(
                    other.as_ptr(),
                    other.len(),
                    nan.as_ptr().cast(),
                    1,
                    out.as_mut_ptr(),
                )
            },
            ERROR_INVALID_ARGUMENT
        );
    }

    fn face_edges(bytes: &[u8], face: u32) -> (i64, Vec<i64>) {
        let n = unsafe {
            narwhal_geometry_core_face_edge_descriptors_v1(
                bytes.as_ptr(),
                bytes.len(),
                face,
                ptr::null_mut(),
                0,
            )
        };
        assert!(n >= 0, "{n}");
        let mut out = vec![-9i64; 2 + 2 * n as usize];
        let again = unsafe {
            narwhal_geometry_core_face_edge_descriptors_v1(
                bytes.as_ptr(),
                bytes.len(),
                face,
                out.as_mut_ptr(),
                out.len(),
            )
        };
        assert_eq!(again, n);
        (n, out)
    }

    #[test]
    fn face_edge_descriptors_v2_takes_the_tangency_angle() {
        let boxed = replayed(r#"{"kind":"box","dx":10,"dy":8,"dz":6}"#);
        let flags = |angle: f64| {
            let mut out = [-9i64; 10];
            let rows = unsafe {
                narwhal_geometry_core_face_edge_descriptors_v2(
                    boxed.as_ptr(),
                    boxed.len(),
                    1,
                    angle,
                    out.as_mut_ptr(),
                    out.len(),
                )
            };
            (rows, [out[3], out[5], out[7], out[9]])
        };
        // A box's faces meet at 90 degrees.
        assert_eq!(flags(1f64.to_radians()), (4, [0; 4]));
        assert_eq!(flags(95f64.to_radians()), (4, [2; 4]));
        for bad in [-1.0, 4.0, f64::NAN] {
            assert_eq!(flags(bad).0, ERROR_INVALID_ARGUMENT);
        }
    }

    #[test]
    fn face_edge_descriptors_flag_seams_and_tangent_fillet_edges() {
        // A cylinder's wall carries its seam (flag 1); its rim edges meet the caps at 90 deg.
        let cylinder = replayed(r#"{"kind":"cylinder","radius":3,"height":5}"#);
        let mut wall = None;
        for face in 1..=3 {
            let (n, out) = face_edges(&cylinder, face);
            assert_eq!(&out[..2], &[3, 3]);
            let flags: Vec<i64> = out[3..].iter().step_by(2).copied().collect();
            if n == 4 {
                wall = Some(flags);
            } else {
                assert_eq!((n, flags), (1, vec![0]));
            }
        }
        let mut wall = wall.expect("the wall lists rim, seam, rim, seam");
        wall.sort();
        assert_eq!(wall, [0, 0, 1, 1]);
        // Out of range: no rows, but the header still says how many faces there are.
        for face in [0, 4] {
            let (n, out) = face_edges(&cylinder, face);
            assert_eq!((n, out), (0, vec![3, 3]));
        }
        // Every edge between a fillet and its neighbours is tangent (flag 2).
        let filleted = replayed(
            r#"{"kind":"fillet","size":1.0,"edges":[1],"a":{"kind":"box","dx":10,"dy":8,"dz":6}}"#,
        );
        let (faces, tangent) =
            (1..=7u32)
                .map(|f| face_edges(&filleted, f).1)
                .fold((0, 0), |(_, tangent), out| {
                    let t = out[3..].iter().step_by(2).filter(|f| **f & 2 != 0).count();
                    (out[0], tangent + t)
                });
        assert_eq!(faces, 7);
        assert_eq!(
            tangent, 4,
            "the fillet face's two long edges, seen from both sides"
        );
        let short = unsafe {
            narwhal_geometry_core_face_edge_descriptors_v1(
                cylinder.as_ptr(),
                0,
                1,
                ptr::null_mut(),
                0,
            )
        };
        assert_eq!(short, ERROR_LIMIT_EXCEEDED);
    }

    fn nearest(bytes: &[u8], mode: u32, p: [f64; 3]) -> (i64, [f64; NEAREST_FACE_VALUES]) {
        let mut out = [0f64; NEAREST_FACE_VALUES];
        let status = unsafe {
            narwhal_geometry_core_nearest_face_v1(
                bytes.as_ptr(),
                bytes.len(),
                mode,
                p.as_ptr(),
                out.as_mut_ptr(),
            )
        };
        (status, out)
    }

    fn near_eq(got: &[f64], want: &[f64]) -> bool {
        got.len() == want.len() && got.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-9)
    }

    #[test]
    fn nearest_face_reads_exact_radius_frame_and_normal() {
        let cylinder = replayed(r#"{"kind":"cylinder","radius":3,"height":5}"#);
        // Radius: the wall's own analytic radius and the axis through the foot.
        let (found, r) = nearest(&cylinder, 0, [5., 0., 2.5]);
        assert_eq!((found, r[0], r[12]), (1, 1., 1.));
        assert!(
            near_eq(&r[1..9], &[2., 3., 0., 2.5, 3., 0., 0., 2.5]),
            "{r:?}"
        );
        assert!(near_eq(&[r[11].abs()], &[1.]), "{r:?}");
        // On the rim the wall and the cap tie: the CURVED face wins.
        let (_, rim) = nearest(&cylinder, 0, [4., 0., 6.]);
        assert_eq!((rim[0], rim[5]), (1., 3.));
        // A drilled box lists its planar faces first; a pick exactly on the hole's rim
        // still reads the hole's radius.
        let drilled = replayed(
            r#"{"kind":"boolean","op":"DIFFERENCE","a":{"kind":"box","dx":10,"dy":10,"dz":4},"b":{"kind":"cylinder","radius":2,"height":10,"xform":[1,0,0,5, 0,1,0,5, 0,0,1,-3, 0,0,0,1]}}"#,
        );
        let (_, hole) = nearest(&drilled, 0, [7., 5., 4.]);
        assert_eq!((hole[0], hole[5]), (1., 2.), "{hole:?}");
        // A plane reads an infinite radius.
        let (_, cap) = nearest(&cylinder, 0, [0.5, 0., 9.]);
        assert_eq!((cap[0], cap[5], cap[12]), (0., f64::INFINITY, 0.));
        let sphere = replayed(r#"{"kind":"sphere","radius":2}"#);
        let (_, s) = nearest(&sphere, 0, [0., 0., 7.]);
        assert_eq!((s[0], s[12]), (3., 2.));
        assert!(near_eq(&s[5..9], &[2., 0., 0., 0.]), "{s:?}");
        // Frame: outward normal on the wall at the foot.
        let (found, f) = nearest(&cylinder, 1, [5., 0., 2.5]);
        assert_eq!(found, 1);
        assert!(near_eq(&f[..3], &[3., 0., 2.5]), "{f:?}");
        assert!(
            f[9] > 0. && f[10].abs() < 1e-9 && f[11].abs() < 1e-9,
            "{f:?}"
        );
        let (_, base) = nearest(&cylinder, 1, [0.5, 0.5, -4.]);
        assert!(
            near_eq(&base[..3], &[0.5, 0.5, 0.]) && base[11] < 0.,
            "{base:?}"
        );
        // Closest point and unit normal; the cap below points down.
        let (found, c) = nearest(&cylinder, 2, [5., 0., 2.5]);
        assert_eq!(found, 1);
        assert!(near_eq(&c[..7], &[2., 3., 0., 2.5, 1., 0., 0.]), "{c:?}");
        let (_, below) = nearest(&cylinder, 2, [0.5, 0.5, -4.]);
        assert!(
            near_eq(&below[..7], &[4., 0.5, 0.5, 0., 0., 0., -1.]),
            "{below:?}"
        );
        let (bad, _) = nearest(&cylinder, 3, [0., 0., 0.]);
        assert_eq!(bad, ERROR_INVALID_ARGUMENT);
        let (nan, _) = nearest(&cylinder, 0, [f64::NAN, 0., 0.]);
        assert_eq!(nan, ERROR_INVALID_ARGUMENT);
    }

    fn normal_samples(bytes: &[u8], u: &[f64], v: &[f64]) -> Vec<Vec<[f64; 6]>> {
        let call = |out: *mut f64, capacity: usize| unsafe {
            narwhal_geometry_core_face_normal_samples_v1(
                bytes.as_ptr(),
                bytes.len(),
                u.as_ptr(),
                u.len(),
                v.as_ptr(),
                v.len(),
                out,
                capacity,
            )
        };
        let n = call(ptr::null_mut(), 0);
        assert!(n > 0, "{n}");
        let mut out = vec![0f64; n as usize];
        assert_eq!(call(out.as_mut_ptr(), out.len()), n);
        let faces = out[0] as usize;
        let mut rows = out[1 + faces..].chunks(6);
        out[1..=faces]
            .iter()
            .map(|c| {
                (0..*c as usize)
                    .map(|_| rows.next().unwrap().try_into().unwrap())
                    .collect()
            })
            .collect()
    }

    #[test]
    fn face_normal_samples_are_exact_outward_and_trimmed() {
        // Every wall sample of an r=3 cylinder lies at radius 3 with its radial normal;
        // every cap sample points away from the solid.
        let cylinder = replayed(r#"{"kind":"cylinder","radius":3,"height":5}"#);
        let fr = [0.0, 0.3, 0.7, 1.0];
        let faces = normal_samples(&cylinder, &fr, &fr);
        assert_eq!(faces.len(), 3);
        let mut seen = [0usize; 3];
        for rows in &faces {
            assert!(!rows.is_empty());
            for r in rows {
                let radial = r[0].dhypot(r[1]);
                if r[5].abs() < 1e-12 {
                    assert!((radial - 3.).abs() < 1e-12, "{r:?}");
                    assert!(near_eq(&[r[3] * 3., r[4] * 3.], &r[..2]), "{r:?}");
                    seen[0] += 1;
                } else if r[5] > 0. {
                    assert!((r[2] - 5.).abs() < 1e-12 && radial <= 3. + 1e-9, "{r:?}");
                    seen[1] += 1;
                } else {
                    assert!(r[2].abs() < 1e-12 && r[5] == -1., "{r:?}");
                    seen[2] += 1;
                }
            }
        }
        assert!(seen.iter().all(|n| *n > 0), "{seen:?}");
        // The drilled box's top face: no sample inside the hole survives the trim.
        let drilled = replayed(
            r#"{"kind":"boolean","op":"DIFFERENCE","a":{"kind":"box","dx":10,"dy":10,"dz":4},"b":{"kind":"cylinder","radius":2,"height":10,"xform":[1,0,0,5, 0,1,0,5, 0,0,1,-3, 0,0,0,1]}}"#,
        );
        let grid: Vec<f64> = (0..=10).map(|i| f64::from(i) / 10.).collect();
        let top: Vec<_> = normal_samples(&drilled, &grid, &grid)
            .into_iter()
            .flatten()
            .filter(|r| (r[2] - 4.).abs() < 1e-12 && r[5] == 1.)
            .collect();
        assert_eq!(
            top.len(),
            121 - 9,
            "the 3x3 grid points inside r=2 are dropped"
        );
        let big = [0.5; MAX_SAMPLE_FRACTIONS + 1];
        let refused = unsafe {
            narwhal_geometry_core_face_normal_samples_v1(
                cylinder.as_ptr(),
                cylinder.len(),
                big.as_ptr(),
                big.len(),
                fr.as_ptr(),
                1,
                ptr::null_mut(),
                0,
            )
        };
        assert_eq!(refused, ERROR_LIMIT_EXCEEDED);
    }

    fn packed(parts: &[&[u8]]) -> Vec<u8> {
        let mut input = Vec::new();
        for p in parts {
            input.extend_from_slice(&(p.len() as u64).to_le_bytes());
            input.extend_from_slice(p);
        }
        let n = unsafe {
            narwhal_geometry_core_compound_v1(input.as_ptr(), input.len(), ptr::null_mut(), 0)
        };
        assert!(n > 0, "{n}");
        let mut out = vec![0u8; n as usize];
        let again = unsafe {
            narwhal_geometry_core_compound_v1(
                input.as_ptr(),
                input.len(),
                out.as_mut_ptr(),
                out.len(),
            )
        };
        assert_eq!(again, n);
        out
    }

    #[test]
    fn compound_holds_every_part_exactly() {
        let cylinder = replayed(r#"{"kind":"cylinder","radius":3,"height":5}"#);
        let cube = replayed(r#"{"kind":"box","dx":1,"dy":1,"dz":1}"#);
        let both = packed(&[&cylinder, &cube]);
        // [valid, solids, airtight, faces, plane, cylinder, ...]
        let (_, f) = facts(&both);
        assert_eq!((f[0], f[1], f[3], f[4], f[5]), (1, 2, 9, 8, 1), "{f:?}");
        let one = packed(&[&cube]);
        assert_eq!(&facts(&one).1[..5], &[1, 1, 1, 6, 6]);
        // Truncated or zero-length parts are refused.
        let mut bad = (cube.len() as u64 + 1).to_le_bytes().to_vec();
        bad.extend_from_slice(&cube);
        let r = unsafe {
            narwhal_geometry_core_compound_v1(bad.as_ptr(), bad.len(), ptr::null_mut(), 0)
        };
        assert_eq!(r, ERROR_INVALID_ARGUMENT);
        let zero = 0u64.to_le_bytes();
        let r = unsafe { narwhal_geometry_core_compound_v1(zero.as_ptr(), 8, ptr::null_mut(), 0) };
        assert_eq!(r, ERROR_INVALID_ARGUMENT);
    }

    fn chain_records(bytes: &[u8]) -> Vec<[f64; EDGE_CHAIN_RECORD]> {
        let n = unsafe {
            narwhal_geometry_core_edge_chain_records_v1(
                bytes.as_ptr(),
                bytes.len(),
                ptr::null_mut(),
                0,
            )
        };
        assert!(n > 0, "{n}");
        let mut out = vec![0f64; EDGE_CHAIN_RECORD * n as usize];
        let again = unsafe {
            narwhal_geometry_core_edge_chain_records_v1(
                bytes.as_ptr(),
                bytes.len(),
                out.as_mut_ptr(),
                out.len(),
            )
        };
        assert_eq!(again, n);
        out.chunks(EDGE_CHAIN_RECORD)
            .map(|r| r.try_into().unwrap())
            .collect()
    }

    #[test]
    fn edge_chain_records_carry_exact_ends_vertices_tangents_and_seams() {
        // A box: 12 straight edges between 8 vertices; each unit tangent is the chord.
        let rows = chain_records(&box_bytes(1., 2., 3.));
        assert_eq!(rows.len(), 12);
        for r in &rows {
            assert_eq!(r[0], 0.);
            assert!(
                r[1] >= 1. && r[1] <= 8. && r[2] >= 1. && r[2] <= 8. && r[1] != r[2],
                "{r:?}"
            );
            let chord = [r[6] - r[3], r[7] - r[4], r[8] - r[5]];
            let len = (chord[0] * chord[0] + chord[1] * chord[1] + chord[2] * chord[2]).sqrt();
            for k in 0..3 {
                assert!((r[9 + k] - chord[k] / len).abs() < 1e-12, "{r:?}");
                assert!((r[12 + k] - chord[k] / len).abs() < 1e-12, "{r:?}");
            }
        }
        // A cylinder: one seam (flag 1, nothing else) and two closed circles, each starting
        // and ending on its single vertex with a unit tangent.
        let cylinder = replayed(r#"{"kind":"cylinder","radius":3,"height":5}"#);
        let rows = chain_records(&cylinder);
        assert_eq!(rows.len(), 3);
        let seams: Vec<_> = rows.iter().filter(|r| r[0] == 1.).collect();
        assert_eq!(seams.len(), 1);
        assert!(seams[0][1..].iter().all(|v| *v == 0.), "{:?}", seams[0]);
        for r in rows.iter().filter(|r| r[0] == 0.) {
            assert!(r[1] >= 1. && r[1] == r[2], "{r:?}");
            assert!(near_eq(&r[3..6], &r[6..9]), "{r:?}");
            assert!(
                ((r[3] * r[3] + r[4] * r[4]).sqrt() - 3.).abs() < 1e-12,
                "{r:?}"
            );
            let t = (r[9] * r[9] + r[10] * r[10] + r[11] * r[11]).sqrt();
            assert!((t - 1.).abs() < 1e-12, "{r:?}");
        }
    }

    /// The principal curvatures of face `face` of `brep` at `point`.
    fn curvatures(brep: &[u8], face: usize, point: [f64; 3]) -> [f64; 2] {
        let mut counts = vec![0u64; face + 1];
        counts[face] = 1;
        let mut out = [7.0; 2];
        let status = unsafe {
            narwhal_geometry_core_face_point_curvatures_v1(
                brep.as_ptr(),
                brep.len(),
                counts.as_ptr(),
                counts.len(),
                point.as_ptr(),
                1,
                out.as_mut_ptr(),
            )
        };
        assert_eq!(status, 0);
        out
    }

    fn as_nurbs(brep: &[u8]) -> Vec<u8> {
        let convert = |out: *mut u8, capacity| unsafe {
            narwhal_geometry_core_nurbs_convert_seam_safe_v1(
                brep.as_ptr(),
                brep.len(),
                out,
                capacity,
            )
        };
        let n = convert(ptr::null_mut(), 0);
        assert!(n > 0, "{n}");
        let mut out = vec![0; n as usize];
        assert_eq!(convert(out.as_mut_ptr(), out.len()), n);
        out
    }

    /// Radius 2: 1/2 both ways on a sphere, at the equator, the seam and both poles, and as
    /// a rational NURBS surface too; the wall of a round hole bends the other way.
    #[test]
    fn face_point_curvatures_of_known_radii() {
        let near = |got: [f64; 2], want: [f64; 2]| {
            (got[0] - want[0]).abs() < 1e-6 && (got[1] - want[1]).abs() < 1e-6
        };
        let sphere = replayed(r#"{"kind":"sphere","radius":2}"#);
        for brep in [as_nurbs(&sphere), sphere] {
            for p in [[2., 0., 0.], [0., -2., 0.], [0., 0., 2.], [0., 0., -2.]] {
                let k = curvatures(&brep, 0, p);
                assert!(near(k, [0.5, 0.5]), "{p:?}: {k:?}");
            }
        }
        let hole = replayed(
            r#"{"kind":"boolean","op":"DIFFERENCE","a":{"kind":"box","dx":8,"dy":8,"dz":1},"b":{"kind":"cylinder","radius":2,"height":3,"xform":[1,0,0,4, 0,1,0,4, 0,0,1,-1, 0,0,0,1]}}"#,
        );
        let faces: Vec<_> = (0..7)
            .map(|f| curvatures(&hole, f, [4., 6., 0.5]))
            .collect();
        let walls = faces.iter().filter(|k| near(**k, [0., -0.5])).count();
        let flat = faces.iter().filter(|k| **k == [0., 0.]).count();
        assert_eq!((walls, flat), (1, 6), "{faces:?}");
    }

    /// The side of a cone bends with cos / r; its tip has no curvature. Bad spans are
    /// refused before the kernel reads them.
    #[test]
    fn face_point_curvatures_stop_at_a_tip_and_refuse_bad_spans() {
        let cone = replayed(r#"{"kind":"cone","radius":2,"height":4}"#);
        let want = 4.0 / 20.0_f64.sqrt();
        let side = (0..2)
            .find(|&f| curvatures(&cone, f, [1., 0., 2.]) != [0., 0.])
            .expect("a side");
        let k = curvatures(&cone, side, [1., 0., 2.]);
        assert!((k[0] - want).abs() < 1e-9 && k[1] == 0.0, "{k:?}");
        assert!(curvatures(&cone, side, [0., 0., 4.])
            .iter()
            .all(|k| k.is_nan()));

        let mut out = [7.0; 2];
        let mut call = |counts: &[u64], point: [f64; 3]| unsafe {
            narwhal_geometry_core_face_point_curvatures_v1(
                cone.as_ptr(),
                cone.len(),
                counts.as_ptr(),
                counts.len(),
                point.as_ptr(),
                1,
                out.as_mut_ptr(),
            )
        };
        assert_eq!(call(&[1], [f64::NAN, 0., 0.]), ERROR_INVALID_ARGUMENT);
        assert!(call(&[2], [1., 0., 2.]) < 0, "more points than given");
        assert!(call(&[0, 0, 0, 1], [1., 0., 2.]) < 0, "no such face");
        assert_eq!(out, [7.0; 2]);
    }
}
