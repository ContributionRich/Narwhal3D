//! Bounded Freeform sweep coordination; exact local sections, fitted OCCT transport.
use crate::*;

pub const CAPABILITY: u64 = 1 << 7;
const MAX_INPUT: usize = 16 * 1024 * 1024;

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct FreeformReport {
    pub struct_size: u32,
    pub version: u32,
    pub status: i32,
    pub reason: u32,
    pub samples: u32,
    pub patches: u32,
    pub proof_cells: u32,
    pub continuity: u32,
    pub fit_error: f64,
    pub section_error: f64,
    pub rail_error: f64,
    pub law_error: f64,
    pub min_cell_determinant: f64,
}

type Interpolate = unsafe extern "C" fn(*const f64, *const f64, usize, *mut f64) -> i32;
type Qualify = unsafe extern "C" fn(
    *const f64,
    *const f64,
    usize,
    *const f64,
    *const f64,
    *mut FreeformReport,
) -> i32;
extern "C" {
    fn narwhal_occt_adapter_freeform(
        input: *const u8,
        length: usize,
        stations: *const f64,
        count: usize,
        tolerance: f64,
        interpolate: Interpolate,
        qualify: Qualify,
        output: *mut u8,
        capacity: usize,
        required: *mut usize,
        report: *mut FreeformReport,
    ) -> i32;
}

unsafe extern "C" fn interpolate(
    local: *const f64,
    stations: *const f64,
    n: usize,
    output: *mut f64,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        if !(2..=4).contains(&n) {
            return -1;
        }
        let data = unsafe { std::slice::from_raw_parts(local, n * 9) };
        let t = unsafe { std::slice::from_raw_parts(stations, n) };
        if data.iter().chain(t).any(|v| !v.is_finite()) {
            return -1;
        }
        let out = unsafe { std::slice::from_raw_parts_mut(output, 36) };
        for u in 0..3 {
            let values: Vec<[f64; 3]> = (0..n)
                .map(|i| std::array::from_fn(|k| data[9 * i + 3 * u + k]))
                .collect();
            let controls = crate::surfacing::interpolate(t, &values);
            for v in 0..4 {
                for k in 0..3 {
                    out[(u * 4 + v) * 3 + k] = controls[v][k];
                }
            }
        }
        if out.iter().any(|v| !v.is_finite()) {
            return -1;
        }
        0
    }))
    .unwrap_or(-6)
}

unsafe extern "C" fn qualify(
    poles: *const f64,
    weights: *const f64,
    degree: usize,
    axis: *const f64,
    across: *const f64,
    report: *mut FreeformReport,
) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        if !(2..=12).contains(&degree) {
            return -7;
        }
        let count = 3 * (degree + 1);
        let poles = unsafe { std::slice::from_raw_parts(poles.cast::<[f64; 3]>(), count) };
        let weights = unsafe { std::slice::from_raw_parts(weights, count) };
        let axis = unsafe { *axis.cast::<[f64; 3]>() };
        let across = unsafe { *across.cast::<[f64; 3]>() };
        match crate::freeform_math::qualify_patch(poles, weights, degree, axis, across) {
            Ok(q) => {
                let r = unsafe { &mut *report };
                r.proof_cells += q.cells;
                r.min_cell_determinant = r.min_cell_determinant.min(q.min_determinant);
                0
            }
            Err(_) => -7,
        }
    }))
    .unwrap_or(-6)
}

/// Exact BinTools compound: rail wire first, then ordered section wires.
/// `stations` contains (native rail parameter, reverse 0/1) pairs.
/// # Safety
/// Caller supplies live, correctly sized spans; writable spans must not overlap.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_sweep1_freeform_approx_v1(
    input: *const u8,
    length: usize,
    stations: *const f64,
    count: usize,
    tolerance: f64,
    output: *mut u8,
    capacity: usize,
    report: *mut FreeformReport,
) -> i64 {
    if length > MAX_INPUT || capacity > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    if length == 0
        || !(2..=4).contains(&count)
        || !span_metadata_is_valid(input, length)
        || !span_metadata_is_valid(stations, 2 * count)
        || !span_metadata_is_valid(report, 1)
        || !output_metadata_is_valid(output, capacity)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    let spans = [
        (input, length),
        (stations.cast(), 16 * count),
        (output.cast_const(), capacity),
        (
            report.cast::<u8>().cast_const(),
            size_of::<FreeformReport>(),
        ),
    ];
    if (0..4)
        .any(|i| (i + 1..4).any(|j| spans_overlap(spans[i].0, spans[i].1, spans[j].0, spans[j].1)))
    {
        return ERROR_INVALID_ARGUMENT;
    }
    let mut info = FreeformReport {
        struct_size: size_of::<FreeformReport>() as u32,
        version: 1,
        min_cell_determinant: f64::INFINITY,
        ..Default::default()
    };
    let result = catch_unwind(AssertUnwindSafe(|| {
        let values = unsafe { std::slice::from_raw_parts(stations, 2 * count) };
        if !tolerance.is_finite()
            || !(1e-9..=1e-3).contains(&tolerance)
            || values.iter().any(|v| !v.is_finite())
            || values.chunks_exact(2).any(|p| p[1] != 0. && p[1] != 1.)
        {
            info.reason = 1;
            return ERROR_POLICY_REFUSED;
        }
        let range = values[2 * (count - 1)] - values[0];
        if !range.is_finite()
            || range <= 0.
            || values
                .chunks_exact(2)
                .collect::<Vec<_>>()
                .windows(2)
                .any(|p| (p[1][0] - p[0][0]) / range < 0.05)
        {
            info.reason = 3;
            return ERROR_POLICY_REFUSED;
        }
        let mut required = 0;
        let status = unsafe {
            narwhal_occt_adapter_freeform(
                input,
                length,
                stations,
                count,
                tolerance,
                interpolate,
                qualify,
                output,
                capacity,
                &mut required,
                &mut info,
            )
        };
        if required > MAX_BUFFER_BYTES {
            ERROR_LIMIT_EXCEEDED
        } else if status == ADAPTER_OK || status == ADAPTER_BUFFER_TOO_SMALL {
            required as i64
        } else {
            adapter_error(status)
        }
    }))
    .unwrap_or(ERROR_UNEXPECTED_FAILURE);
    info.status = if result < 0 { result as i32 } else { 0 };
    unsafe {
        ptr::write(report, info);
    }
    result
}

/// Exact open-shell or invalid-solid regression fixture.
///
/// # Safety
/// Output must be writable for `capacity` bytes.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_surfacing_fixture_v1(
    mode: u32,
    output: *mut u8,
    capacity: usize,
) -> i64 {
    extern "C" {
        fn narwhal_occt_adapter_surfacing_fixture(
            mode: u32,
            output: *mut u8,
            capacity: usize,
            required: *mut usize,
        ) -> i32;
    }
    if mode > 1 || capacity > MAX_BUFFER_BYTES || !output_metadata_is_valid(output, capacity) {
        return ERROR_INVALID_ARGUMENT;
    }
    let mut required = 0;
    let status =
        unsafe { narwhal_occt_adapter_surfacing_fixture(mode, output, capacity, &mut required) };
    if status != ADAPTER_OK && status != ADAPTER_BUFFER_TOO_SMALL {
        return adapter_error(status);
    }
    if required > MAX_BUFFER_BYTES {
        return ERROR_LIMIT_EXCEEDED;
    }
    required as i64
}

/// Compare independently transformed points at the original surface's UV coordinates.
///
/// # Safety
/// All spans must be live and disjoint. `matrix` and `error` span twelve and one doubles.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_surface_affine_witness_v1(
    a: *const u8,
    na: usize,
    b: *const u8,
    nb: usize,
    matrix: *const f64,
    error: *mut f64,
) -> i32 {
    extern "C" {
        fn narwhal_occt_adapter_surface_affine_witness(
            a: *const u8,
            na: usize,
            b: *const u8,
            nb: usize,
            matrix: *const f64,
            error: *mut f64,
        ) -> i32;
    }
    if na == 0
        || nb == 0
        || na > MAX_BUFFER_BYTES
        || nb > MAX_BUFFER_BYTES
        || !span_metadata_is_valid(a, na)
        || !span_metadata_is_valid(b, nb)
        || !span_metadata_is_valid(matrix, 12)
        || !span_metadata_is_valid(error.cast_const(), 1)
        || spans_overlap(a, na, error.cast(), 8)
        || spans_overlap(b, nb, error.cast(), 8)
        || spans_overlap(matrix.cast(), 96, error.cast(), 8)
    {
        return -1;
    }
    unsafe { narwhal_occt_adapter_surface_affine_witness(a, na, b, nb, matrix, error) }
}

/// Independent Freeform fixture projection, regularity and prism oracle.
///
/// # Safety
/// Trusted BinTools input. In mode 0 `inputs` holds `20 * count` doubles (rail
/// followed by the sections); in other modes it is null. `matrix` is null
/// or twelve doubles, and `report` is three doubles. Spans must be disjoint.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_freeform_witness_v1(
    data: *const u8,
    length: usize,
    mode: u32,
    inputs: *const f64,
    count: usize,
    matrix: *const f64,
    report: *mut f64,
) -> i32 {
    extern "C" {
        fn narwhal_occt_adapter_freeform_witness(
            data: *const u8,
            length: usize,
            mode: u32,
            inputs: *const f64,
            count: usize,
            matrix: *const f64,
            report: *mut f64,
        ) -> i32;
    }
    if length == 0
        || length > MAX_BUFFER_BYTES
        || mode > 3
        || !span_metadata_is_valid(data, length)
        || !span_metadata_is_valid(report.cast_const(), 3)
        || spans_overlap(data, length, report.cast(), 24)
        || (!matrix.is_null()
            && (!span_metadata_is_valid(matrix, 12)
                || spans_overlap(matrix.cast(), 96, report.cast(), 24)))
        || (mode == 0
            && (!(3..=5).contains(&count)
                || !span_metadata_is_valid(inputs, 20 * count)
                || spans_overlap(inputs.cast(), 160 * count, report.cast(), 24)))
    {
        return -1;
    }
    unsafe {
        narwhal_occt_adapter_freeform_witness(data, length, mode, inputs, count, matrix, report)
    }
}

/// Independent parallel Sweep1 oracle for the fixed test fixture.
///
/// # Safety
/// `data` is trusted exact BinTools data. `matrix` is null or twelve doubles;
/// `evidence` holds five doubles. Spans must be live and disjoint.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_parallel_witness_v1(
    data: *const u8,
    length: usize,
    mode: u32,
    matrix: *const f64,
    evidence: *mut f64,
) -> i32 {
    extern "C" {
        fn narwhal_occt_adapter_parallel_witness(
            data: *const u8,
            length: usize,
            mode: u32,
            matrix: *const f64,
            evidence: *mut f64,
        ) -> i32;
    }
    if length == 0
        || length > MAX_BUFFER_BYTES
        || mode > 4
        || !span_metadata_is_valid(data, length)
        || !span_metadata_is_valid(evidence.cast_const(), 5)
        || (!matrix.is_null() && !span_metadata_is_valid(matrix, 12))
        || spans_overlap(data, length, evidence.cast(), 40)
        || (!matrix.is_null() && spans_overlap(matrix.cast(), 96, evidence.cast(), 40))
    {
        return -1;
    }
    unsafe { narwhal_occt_adapter_parallel_witness(data, length, mode, matrix, evidence) }
}

/// Construct the independently measured interior-only negative fixture.
///
/// # Safety
/// Trusted exact BinTools input; all spans must be live and disjoint.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_interior_corruption_v1(
    data: *const u8,
    length: usize,
    output: *mut u8,
    capacity: usize,
    witness: *mut f64,
) -> i64 {
    extern "C" {
        fn narwhal_occt_adapter_interior_corruption(
            data: *const u8,
            length: usize,
            output: *mut u8,
            capacity: usize,
            required: *mut usize,
            witness: *mut f64,
        ) -> i32;
    }
    if length == 0
        || length > MAX_BUFFER_BYTES
        || capacity > MAX_BUFFER_BYTES
        || !span_metadata_is_valid(data, length)
        || !span_metadata_is_valid(witness.cast_const(), 1)
        || !output_metadata_is_valid(output, capacity)
        || spans_overlap(data, length, output, capacity)
        || spans_overlap(data, length, witness.cast(), 8)
        || spans_overlap(output, capacity, witness.cast(), 8)
    {
        return ERROR_INVALID_ARGUMENT;
    }
    let mut required = 0;
    let status = unsafe {
        narwhal_occt_adapter_interior_corruption(
            data,
            length,
            output,
            capacity,
            &mut required,
            witness,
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

/// Compare the original tensor-product coefficients, independently of recipe replay.
///
/// # Safety
/// Inputs are trusted exact BinTools byte spans. `matrix` is null or twelve doubles;
/// `errors` holds three doubles. All input and output spans must be disjoint.
#[no_mangle]
pub unsafe extern "C" fn narwhal_geometry_core_compare_surface_coefficients_v1(
    a: *const u8,
    na: usize,
    b: *const u8,
    nb: usize,
    matrix: *const f64,
    errors: *mut f64,
) -> i32 {
    extern "C" {
        fn narwhal_occt_adapter_compare_surface_coefficients(
            a: *const u8,
            na: usize,
            b: *const u8,
            nb: usize,
            matrix: *const f64,
            errors: *mut f64,
        ) -> i32;
    }
    if na == 0
        || nb == 0
        || na > MAX_BUFFER_BYTES
        || nb > MAX_BUFFER_BYTES
        || !span_metadata_is_valid(a, na)
        || !span_metadata_is_valid(b, nb)
        || !span_metadata_is_valid(errors.cast_const(), 3)
        || (!matrix.is_null() && !span_metadata_is_valid(matrix, 12))
        || spans_overlap(a, na, errors.cast(), 24)
        || spans_overlap(b, nb, errors.cast(), 24)
        || (!matrix.is_null() && spans_overlap(matrix.cast(), 96, errors.cast(), 24))
    {
        return -1;
    }
    unsafe { narwhal_occt_adapter_compare_surface_coefficients(a, na, b, nb, matrix, errors) }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern "C" {
        fn narwhal_occt_adapter_pipeshell_section_witness(
            rail: *const f64,
            sections: *const f64,
            stations: *const f64,
            output: *mut f64,
        ) -> i32;
    }

    #[test]
    fn parallel_fixture_has_independent_section_projection_and_regularity() {
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../../spike/surfacing_fixture.json")).unwrap();
        let input = &fixture["true"];
        let recipe = serde_json::json!({
            "kind": "sweep1_parallel", "version": 1, "rail": input[0], "sections": input[1],
            "parameters": input[2], "axis": [0., 0., 1.],
            "across": [0.5_f64.sqrt(), 0.5_f64.sqrt(), 0.],
            "reverse": [false, false, false], "tolerance": 1e-7,
        });
        let data = crate::recipe::replay_recipe(recipe.to_string().as_bytes(), 0).unwrap();
        let mut report = [f64::NAN; 5];
        for mode in [0, 3] {
            let status = unsafe {
                narwhal_geometry_core_parallel_witness_v1(
                    data.as_ptr(),
                    data.len(),
                    mode,
                    ptr::null(),
                    report.as_mut_ptr(),
                )
            };
            assert_eq!(status, 0);
            if mode == 0 {
                assert!(report[..3].iter().all(|v| *v < 1e-7), "{report:?}");
            } else {
                assert!(report[3] > 1. && report[4] < 1e-6, "{report:?}");
            }
        }
    }

    #[test]
    fn pipeshell_fit_does_not_bound_independent_section_residual() {
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../../spike/surfacing_fixture.json")).unwrap();
        let input = &fixture["false"];
        let poles = |curve: &serde_json::Value| {
            curve["poles"]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|p| p.as_array().unwrap().iter().map(|v| v.as_f64().unwrap()))
                .collect::<Vec<_>>()
        };
        let rail = poles(&input[0]);
        let sections: Vec<_> = input[1]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(poles)
            .collect();
        let stations: Vec<f64> = serde_json::from_value(input[2].clone()).unwrap();
        assert_eq!((rail.len(), sections.len(), stations.len()), (12, 27, 3));
        let mut result = [f64::NAN; 5];
        assert_eq!(
            unsafe {
                narwhal_occt_adapter_pipeshell_section_witness(
                    rail.as_ptr(),
                    sections.as_ptr(),
                    stations.as_ptr(),
                    result.as_mut_ptr(),
                )
            },
            0
        );
        assert!(result.iter().all(|x| x.is_finite()), "{result:?}");
        assert!(result[0] < 1e-7, "reported fit: {result:?}");
        assert!(result[2] > 1e-3, "independent middle section: {result:?}");
    }

    #[test]
    fn overflowing_finite_inputs_fail_before_occt() {
        let source = [0_u8; 8];
        let t = [-1e308, 0., 1e308, 0.];
        let mut report = FreeformReport::default();
        let stations = [0., 0.5, 1.];
        let mut local = [0.; 27];
        local[9] = 1e308;
        let mut output = [0.; 36];
        unsafe {
            assert_eq!(
                narwhal_geometry_core_sweep1_freeform_approx_v1(
                    source.as_ptr(),
                    8,
                    t.as_ptr(),
                    2,
                    1e-7,
                    ptr::null_mut(),
                    0,
                    &mut report
                ),
                -7
            );
            assert_eq!(report.reason, 3);
            assert_eq!(
                interpolate(local.as_ptr(), stations.as_ptr(), 3, output.as_mut_ptr()),
                -1
            );
        }
    }

    #[test]
    fn preserves_layout_and_rejects_bad_public_spans() {
        assert_eq!(size_of::<FreeformReport>(), 72);
        let source = [0_u8; 8];
        let t = [0., 0., 0.5, 0., 1., 0.];
        let mut r = FreeformReport::default();
        unsafe {
            assert_eq!(
                narwhal_geometry_core_sweep1_freeform_approx_v1(
                    ptr::null(),
                    1,
                    t.as_ptr(),
                    3,
                    1e-7,
                    ptr::null_mut(),
                    0,
                    &mut r
                ),
                -1
            );
            assert_eq!(
                narwhal_geometry_core_sweep1_freeform_approx_v1(
                    source.as_ptr(),
                    8,
                    t.as_ptr(),
                    3,
                    f64::NAN,
                    ptr::null_mut(),
                    0,
                    &mut r
                ),
                -7
            );
            assert_eq!(r.reason, 1);
        }
    }
}
