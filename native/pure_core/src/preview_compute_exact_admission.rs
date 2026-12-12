//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Exact admission rational NURBS face/edge payload arithmetic.
//!
//! Performs value-only dehomogenization (homogeneous `(w*x, w*y, w*z, w)` to
//! Euclidean `(x, y, z)` plus weight `w`), row-major U/V surface grid validation,
//! SDK-shortened openNURBS knot validation, and B-Rep face loop/trim edge-index
//! validation. Never resamples, never tessellates, and never modifies knots,
//! degrees, periodic flags, or trim orientations.

use std::mem::size_of;
use std::{ptr, slice};

use crate::nearest::MAX_ORDER;
use crate::nurbs_record::MAX_SURFACE_CVS as RECORD_MAX_SURFACE_CVS;

/// Maximum supported NURBS degree (`MAX_ORDER - 1`).
pub const MAX_DEGREE: u32 = (MAX_ORDER - 1) as u32;
/// Maximum control points accepted for a single NURBS edge curve.
pub const MAX_CURVE_CVS: usize = 1 << 20;
/// Maximum control points (`count_u * count_v`) accepted for a single NURBS face surface.
pub const MAX_SURFACE_CVS: usize = RECORD_MAX_SURFACE_CVS;
/// Maximum trim loops accepted for a single B-Rep face.
pub const MAX_LOOPS: usize = 1 << 16;
/// Maximum trim references accepted for a single B-Rep face.
pub const MAX_TRIMS: usize = 1 << 20;

/// C ABI status codes.
pub const STATUS_OK: i32 = 0;
pub const STATUS_INVALID_POINTER: i32 = -1;
pub const STATUS_INVALID_DEGREE: i32 = -2;
pub const STATUS_INCONSISTENT_GRID: i32 = -3;
pub const STATUS_INVALID_KNOTS: i32 = -4;
pub const STATUS_NONFINITE_INPUT: i32 = -5;
pub const STATUS_INVALID_WEIGHT: i32 = -6;
pub const STATUS_NONFINITE_OUTPUT: i32 = -7;
pub const STATUS_INVALID_FLAG: i32 = -8;
pub const STATUS_INVALID_TRIM: i32 = -9;
pub const STATUS_RESOURCE_LIMIT: i32 = -10;
pub const STATUS_CAPACITY: i32 = -11;

/// Named validation/admission error for exact NURBS face/edge payloads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdmissionError {
    InvalidPointerOrLayout,
    InvalidDegree,
    InconsistentGrid,
    InvalidKnots,
    NonFiniteInput,
    InvalidWeight,
    NonFiniteOutput,
    InvalidFlag,
    InvalidTrimReference,
    ResourceLimitExceeded,
    InsufficientCapacity,
}

impl AdmissionError {
    /// Stable C ABI negative status code for this error.
    pub const fn status_code(self) -> i32 {
        match self {
            Self::InvalidPointerOrLayout => STATUS_INVALID_POINTER,
            Self::InvalidDegree => STATUS_INVALID_DEGREE,
            Self::InconsistentGrid => STATUS_INCONSISTENT_GRID,
            Self::InvalidKnots => STATUS_INVALID_KNOTS,
            Self::NonFiniteInput => STATUS_NONFINITE_INPUT,
            Self::InvalidWeight => STATUS_INVALID_WEIGHT,
            Self::NonFiniteOutput => STATUS_NONFINITE_OUTPUT,
            Self::InvalidFlag => STATUS_INVALID_FLAG,
            Self::InvalidTrimReference => STATUS_INVALID_TRIM,
            Self::ResourceLimitExceeded => STATUS_RESOURCE_LIMIT,
            Self::InsufficientCapacity => STATUS_CAPACITY,
        }
    }
}

/// Validated, dehomogenized NURBS curve payload ready for exact admission.
#[derive(Clone, Debug, PartialEq)]
pub struct CurveAdmissionPayload {
    pub degree: u32,
    pub rational: bool,
    pub periodic: bool,
    /// Flat Euclidean poles `[x0, y0, z0, x1, y1, z1, ...]`.
    pub poles: Vec<f64>,
    /// Exact weights (all `1.0` when `!rational`, strictly positive finite when `rational`).
    pub weights: Vec<f64>,
    /// Exact SDK-shortened openNURBS knots (`cv_count + degree - 1`).
    pub knots: Vec<f64>,
}

/// Validated, dehomogenized NURBS face payload ready for exact admission.
#[derive(Clone, Debug, PartialEq)]
pub struct FaceAdmissionPayload {
    pub degree_u: u32,
    pub degree_v: u32,
    pub count_u: usize,
    pub count_v: usize,
    pub rational: bool,
    pub face_reversed: bool,
    /// Flat row-major U/V Euclidean poles: pole `(i, j)` at `(i * count_v + j) * 3`.
    pub poles: Vec<f64>,
    /// Flat row-major U/V weights: weight `(i, j)` at `i * count_v + j`.
    pub weights: Vec<f64>,
    /// Exact SDK-shortened U knots (`count_u + degree_u - 1`).
    pub knots_u: Vec<f64>,
    /// Exact SDK-shortened V knots (`count_v + degree_v - 1`).
    pub knots_v: Vec<f64>,
    /// Prefix sums of loop trim counts, length `loop_count + 1`.
    pub loop_offsets: Vec<usize>,
    /// Per-loop outer flag (`0` or `1`), length `loop_count`.
    pub loop_outer: Vec<u8>,
    /// Validated trim edge indices (`-1` for singular pole trim or `0..edge_count`).
    pub trim_edge_indices: Vec<i64>,
    /// Per-trim reversed flag (`0` or `1`), length `trim_count`.
    pub trim_reversed: Vec<u8>,
}

/// C ABI metadata for [`narwhal_pure_core_exact_admission_curve_v1`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CurveAdmissionMetadata {
    pub pole_doubles: usize,
    pub weight_count: usize,
    pub knot_count: usize,
    pub degree: u32,
    pub periodic: u8,
    pub rational: u8,
    pub _reserved: [u8; 2],
}

/// C ABI input descriptor for [`narwhal_pure_core_exact_admission_curve_v1`].
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct CurveAdmissionInput {
    pub degree: u32,
    pub rational: u8,
    pub periodic: u8,
    pub _reserved: [u8; 2],
    pub controls: *const f64,
    pub controls_len: usize,
    pub knots: *const f64,
    pub knots_len: usize,
}

/// C ABI output buffers for [`narwhal_pure_core_exact_admission_curve_v1`].
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct CurveAdmissionOutput {
    pub poles: *mut f64,
    pub poles_cap: usize,
    pub weights: *mut f64,
    pub weights_cap: usize,
    pub knots: *mut f64,
    pub knots_cap: usize,
}

/// C ABI metadata for [`narwhal_pure_core_exact_admission_face_v1`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FaceAdmissionMetadata {
    pub pole_doubles: usize,
    pub weight_count: usize,
    pub knots_u_count: usize,
    pub knots_v_count: usize,
    pub count_u: usize,
    pub count_v: usize,
    pub loop_count: usize,
    pub trim_count: usize,
    pub degree_u: u32,
    pub degree_v: u32,
    pub face_reversed: u8,
    pub rational: u8,
    pub _reserved: [u8; 2],
}

/// C ABI input descriptor for [`narwhal_pure_core_exact_admission_face_v1`].
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct FaceAdmissionInput {
    pub degree_u: u32,
    pub degree_v: u32,
    pub rational: u8,
    pub face_reversed: u8,
    pub _reserved: [u8; 2],
    pub count_u: usize,
    pub count_v: usize,
    pub edge_count: usize,
    pub controls: *const f64,
    pub controls_len: usize,
    pub knots_u: *const f64,
    pub knots_u_len: usize,
    pub knots_v: *const f64,
    pub knots_v_len: usize,
    pub loop_outer: *const u8,
    pub loop_trim_counts: *const usize,
    pub loop_count: usize,
    pub trim_edge_indices: *const i64,
    pub trim_reversed: *const u8,
    pub trim_count: usize,
}

/// C ABI output buffers for [`narwhal_pure_core_exact_admission_face_v1`].
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct FaceAdmissionOutput {
    pub poles: *mut f64,
    pub poles_cap: usize,
    pub weights: *mut f64,
    pub weights_cap: usize,
    pub knots_u: *mut f64,
    pub knots_u_cap: usize,
    pub knots_v: *mut f64,
    pub knots_v_cap: usize,
    pub loop_offsets: *mut usize,
    pub loop_offsets_cap: usize,
    pub loop_outer: *mut u8,
    pub loop_outer_cap: usize,
    pub trim_edge_indices: *mut i64,
    pub trim_edge_indices_cap: usize,
    pub trim_reversed: *mut u8,
    pub trim_reversed_cap: usize,
}

fn validate_knots(knots: &[f64], cv_count: usize, degree: u32) -> Result<Vec<f64>, AdmissionError> {
    let expected = cv_count
        .checked_add(degree as usize)
        .and_then(|v| v.checked_sub(1))
        .ok_or(AdmissionError::ResourceLimitExceeded)?;
    if knots.len() != expected {
        return Err(AdmissionError::InvalidKnots);
    }
    let mut prev: Option<f64> = None;
    for &k in knots {
        if !k.is_finite() {
            return Err(AdmissionError::NonFiniteInput);
        }
        if let Some(p) = prev {
            if k < p {
                return Err(AdmissionError::InvalidKnots);
            }
        }
        prev = Some(k);
    }
    Ok(knots.to_vec())
}

fn dehomogenize_controls(
    controls: &[f64],
    cv_count: usize,
    rational: bool,
) -> Result<(Vec<f64>, Vec<f64>), AdmissionError> {
    let expected_doubles = cv_count
        .checked_mul(4)
        .ok_or(AdmissionError::ResourceLimitExceeded)?;
    if controls.len() != expected_doubles {
        return Err(AdmissionError::InconsistentGrid);
    }
    let pole_doubles = cv_count
        .checked_mul(3)
        .ok_or(AdmissionError::ResourceLimitExceeded)?;
    let mut poles = Vec::with_capacity(pole_doubles);
    let mut weights = Vec::with_capacity(cv_count);
    for chunk in controls.chunks_exact(4) {
        let [hx, hy, hz, hw] = [chunk[0], chunk[1], chunk[2], chunk[3]];
        if !hx.is_finite() || !hy.is_finite() || !hz.is_finite() {
            return Err(AdmissionError::NonFiniteInput);
        }
        if rational {
            if !hw.is_finite() || hw <= 0.0 {
                return Err(AdmissionError::InvalidWeight);
            }
            let x = hx / hw;
            let y = hy / hw;
            let z = hz / hw;
            if !x.is_finite() || !y.is_finite() || !z.is_finite() {
                return Err(AdmissionError::NonFiniteOutput);
            }
            poles.push(x);
            poles.push(y);
            poles.push(z);
            weights.push(hw);
        } else {
            if !hw.is_finite() {
                return Err(AdmissionError::NonFiniteInput);
            }
            poles.push(hx);
            poles.push(hy);
            poles.push(hz);
            weights.push(1.0);
        }
    }
    Ok((poles, weights))
}

/// Validate and dehomogenize a single NURBS curve payload for exact admission.
pub fn prepare_curve_payload(
    degree: u32,
    rational: bool,
    periodic: bool,
    controls: &[f64],
    knots: &[f64],
) -> Result<CurveAdmissionPayload, AdmissionError> {
    if !(1..=MAX_DEGREE).contains(&degree) {
        return Err(AdmissionError::InvalidDegree);
    }
    if !controls.len().is_multiple_of(4) {
        return Err(AdmissionError::InconsistentGrid);
    }
    let cv_count = controls.len() / 4;
    if cv_count > MAX_CURVE_CVS {
        return Err(AdmissionError::ResourceLimitExceeded);
    }
    let min_cvs = (degree as usize)
        .checked_add(1)
        .ok_or(AdmissionError::InvalidDegree)?;
    if cv_count < min_cvs {
        return Err(AdmissionError::InconsistentGrid);
    }
    let validated_knots = validate_knots(knots, cv_count, degree)?;
    let (poles, weights) = dehomogenize_controls(controls, cv_count, rational)?;
    Ok(CurveAdmissionPayload {
        degree,
        rational,
        periodic,
        poles,
        weights,
        knots: validated_knots,
    })
}

/// Validate and dehomogenize a single NURBS B-Rep face (surface grid + trim loops).
#[allow(clippy::too_many_arguments)]
pub fn prepare_face_payload(
    degree_u: u32,
    degree_v: u32,
    count_u: usize,
    count_v: usize,
    rational: bool,
    face_reversed: bool,
    edge_count: usize,
    controls: &[f64],
    knots_u: &[f64],
    knots_v: &[f64],
    loop_outer: &[u8],
    loop_trim_counts: &[usize],
    trim_edge_indices: &[i64],
    trim_reversed: &[u8],
) -> Result<FaceAdmissionPayload, AdmissionError> {
    if !(1..=MAX_DEGREE).contains(&degree_u) || !(1..=MAX_DEGREE).contains(&degree_v) {
        return Err(AdmissionError::InvalidDegree);
    }
    let min_u = (degree_u as usize)
        .checked_add(1)
        .ok_or(AdmissionError::InvalidDegree)?;
    let min_v = (degree_v as usize)
        .checked_add(1)
        .ok_or(AdmissionError::InvalidDegree)?;
    if count_u < min_u || count_v < min_v {
        return Err(AdmissionError::InconsistentGrid);
    }
    let cv_count = count_u
        .checked_mul(count_v)
        .ok_or(AdmissionError::ResourceLimitExceeded)?;
    if cv_count > MAX_SURFACE_CVS {
        return Err(AdmissionError::ResourceLimitExceeded);
    }
    if loop_outer.len() != loop_trim_counts.len() {
        return Err(AdmissionError::InvalidTrimReference);
    }
    if trim_edge_indices.len() != trim_reversed.len() {
        return Err(AdmissionError::InvalidTrimReference);
    }
    if loop_outer.len() > MAX_LOOPS || trim_edge_indices.len() > MAX_TRIMS {
        return Err(AdmissionError::ResourceLimitExceeded);
    }

    let validated_knots_u = validate_knots(knots_u, count_u, degree_u)?;
    let validated_knots_v = validate_knots(knots_v, count_v, degree_v)?;
    let (poles, weights) = dehomogenize_controls(controls, cv_count, rational)?;

    for &flag in loop_outer {
        if flag > 1 {
            return Err(AdmissionError::InvalidFlag);
        }
    }
    for &flag in trim_reversed {
        if flag > 1 {
            return Err(AdmissionError::InvalidFlag);
        }
    }

    let mut loop_offsets = Vec::with_capacity(loop_trim_counts.len().saturating_add(1));
    loop_offsets.push(0);
    let mut running: usize = 0;
    for &count in loop_trim_counts {
        running = running
            .checked_add(count)
            .ok_or(AdmissionError::ResourceLimitExceeded)?;
        loop_offsets.push(running);
    }
    if running != trim_edge_indices.len() {
        return Err(AdmissionError::InvalidTrimReference);
    }

    for &edge_index in trim_edge_indices {
        if edge_index == -1 {
            continue;
        }
        let Ok(idx) = usize::try_from(edge_index) else {
            return Err(AdmissionError::InvalidTrimReference);
        };
        if idx >= edge_count {
            return Err(AdmissionError::InvalidTrimReference);
        }
    }

    Ok(FaceAdmissionPayload {
        degree_u,
        degree_v,
        count_u,
        count_v,
        rational,
        face_reversed,
        poles,
        weights,
        knots_u: validated_knots_u,
        knots_v: validated_knots_v,
        loop_offsets,
        loop_outer: loop_outer.to_vec(),
        trim_edge_indices: trim_edge_indices.to_vec(),
        trim_reversed: trim_reversed.to_vec(),
    })
}

fn non_empty_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if !crate::raw_span_is_valid(ptr, len) {
        return None;
    }
    if len == 0 {
        return Some((0, 0));
    }
    let bytes = len.checked_mul(size_of::<T>())?;
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

fn required_range<T>(ptr: *const T) -> Option<(usize, usize)> {
    non_empty_range(ptr, 1)
}

fn spans_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < a.1 && b.0 < b.1 && a.0 < b.1 && b.0 < a.1
}

fn check_no_aliasing(readonly: &[(usize, usize)], writable: &[(usize, usize)]) -> bool {
    for (i, &w) in writable.iter().enumerate() {
        for &other in writable.iter().skip(i + 1) {
            if spans_overlap(w, other) {
                return false;
            }
        }
        for &r in readonly {
            if spans_overlap(w, r) {
                return false;
            }
        }
    }
    true
}

unsafe fn slice_from_checked<'a, T>(ptr: *const T, len: usize) -> &'a [T] {
    if len == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(ptr, len) }
    }
}

unsafe fn copy_into_checked<T: Copy>(dst: *mut T, src: &[T]) {
    if !src.is_empty() {
        // Use raw copy_nonoverlapping instead of forming `&mut [T]` so
        // callers may pass uninitialized (`MaybeUninit`) output storage.
        unsafe { ptr::copy_nonoverlapping(src.as_ptr(), dst, src.len()) };
    }
}

/// C ABI entrypoint for exact NURBS curve payload preparation.
///
/// Two-pass transactional contract:
/// - On `-1..-10`: zero writes to output buffers and zero writes to `metadata`.
/// - On `-11` (`STATUS_CAPACITY`): zero writes to output buffers; writes exact
///   required sizes into `metadata`.
/// - On `0`: writes `poles`, `weights`, `knots`, and `metadata`.
///
/// # Safety
/// All non-empty spans referenced by `input`, `output`, and `metadata` must be
/// valid, aligned, readable/writable allocations for the duration of the call,
/// and writable spans must not alias each other or any readable span.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_exact_admission_curve_v1(
    input: *const CurveAdmissionInput,
    output: *const CurveAdmissionOutput,
    metadata: *mut CurveAdmissionMetadata,
) -> i32 {
    let Some(meta_span) = required_range(metadata) else {
        return STATUS_INVALID_POINTER;
    };
    let Some(in_struct_span) = required_range(input) else {
        return STATUS_INVALID_POINTER;
    };
    let Some(out_struct_span) = required_range(output) else {
        return STATUS_INVALID_POINTER;
    };
    if !check_no_aliasing(&[in_struct_span, out_struct_span], &[meta_span]) {
        return STATUS_INVALID_POINTER;
    }

    let inp = unsafe { *input };
    let out = unsafe { *output };

    let Some(controls_span) = non_empty_range(inp.controls, inp.controls_len) else {
        return STATUS_INVALID_POINTER;
    };
    let Some(knots_span) = non_empty_range(inp.knots, inp.knots_len) else {
        return STATUS_INVALID_POINTER;
    };
    let Some(out_poles_span) = non_empty_range(out.poles.cast_const(), out.poles_cap) else {
        return STATUS_INVALID_POINTER;
    };
    let Some(out_weights_span) = non_empty_range(out.weights.cast_const(), out.weights_cap) else {
        return STATUS_INVALID_POINTER;
    };
    let Some(out_knots_span) = non_empty_range(out.knots.cast_const(), out.knots_cap) else {
        return STATUS_INVALID_POINTER;
    };

    let readonly = [in_struct_span, out_struct_span, controls_span, knots_span];
    let writable = [meta_span, out_poles_span, out_weights_span, out_knots_span];
    if !check_no_aliasing(&readonly, &writable) {
        return STATUS_INVALID_POINTER;
    }

    if inp.rational > 1 || inp.periodic > 1 {
        return STATUS_INVALID_FLAG;
    }

    let controls = unsafe { slice_from_checked(inp.controls, inp.controls_len) };
    let knots = unsafe { slice_from_checked(inp.knots, inp.knots_len) };

    let payload = match prepare_curve_payload(
        inp.degree,
        inp.rational != 0,
        inp.periodic != 0,
        controls,
        knots,
    ) {
        Ok(p) => p,
        Err(e) => return e.status_code(),
    };

    let meta = CurveAdmissionMetadata {
        pole_doubles: payload.poles.len(),
        weight_count: payload.weights.len(),
        knot_count: payload.knots.len(),
        degree: payload.degree,
        periodic: u8::from(payload.periodic),
        rational: u8::from(payload.rational),
        _reserved: [0; 2],
    };

    if out.poles_cap < meta.pole_doubles
        || out.weights_cap < meta.weight_count
        || out.knots_cap < meta.knot_count
    {
        unsafe { ptr::write(metadata, meta) };
        return STATUS_CAPACITY;
    }

    unsafe {
        copy_into_checked(out.poles, &payload.poles);
        copy_into_checked(out.weights, &payload.weights);
        copy_into_checked(out.knots, &payload.knots);
        ptr::write(metadata, meta);
    }
    STATUS_OK
}

/// C ABI entrypoint for exact NURBS B-Rep face payload preparation.
///
/// Two-pass transactional contract:
/// - On `-1..-10`: zero writes to output buffers and zero writes to `metadata`.
/// - On `-11` (`STATUS_CAPACITY`): zero writes to output buffers; writes exact
///   required sizes into `metadata`.
/// - On `0`: writes all surface and validated loop/trim output buffers and `metadata`.
///
/// # Safety
/// All non-empty spans referenced by `input`, `output`, and `metadata` must be
/// valid, aligned, readable/writable allocations for the duration of the call,
/// and writable spans must not alias each other or any readable span.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_exact_admission_face_v1(
    input: *const FaceAdmissionInput,
    output: *const FaceAdmissionOutput,
    metadata: *mut FaceAdmissionMetadata,
) -> i32 {
    let Some(meta_span) = required_range(metadata) else {
        return STATUS_INVALID_POINTER;
    };
    let Some(in_struct_span) = required_range(input) else {
        return STATUS_INVALID_POINTER;
    };
    let Some(out_struct_span) = required_range(output) else {
        return STATUS_INVALID_POINTER;
    };
    if !check_no_aliasing(&[in_struct_span, out_struct_span], &[meta_span]) {
        return STATUS_INVALID_POINTER;
    }

    let inp = unsafe { *input };
    let out = unsafe { *output };

    let Some(controls_span) = non_empty_range(inp.controls, inp.controls_len) else {
        return STATUS_INVALID_POINTER;
    };
    let Some(ku_span) = non_empty_range(inp.knots_u, inp.knots_u_len) else {
        return STATUS_INVALID_POINTER;
    };
    let Some(kv_span) = non_empty_range(inp.knots_v, inp.knots_v_len) else {
        return STATUS_INVALID_POINTER;
    };
    let Some(loop_outer_span) = non_empty_range(inp.loop_outer, inp.loop_count) else {
        return STATUS_INVALID_POINTER;
    };
    let Some(loop_counts_span) = non_empty_range(inp.loop_trim_counts, inp.loop_count) else {
        return STATUS_INVALID_POINTER;
    };
    let Some(trim_idx_span) = non_empty_range(inp.trim_edge_indices, inp.trim_count) else {
        return STATUS_INVALID_POINTER;
    };
    let Some(trim_rev_span) = non_empty_range(inp.trim_reversed, inp.trim_count) else {
        return STATUS_INVALID_POINTER;
    };

    let Some(out_poles_span) = non_empty_range(out.poles.cast_const(), out.poles_cap) else {
        return STATUS_INVALID_POINTER;
    };
    let Some(out_weights_span) = non_empty_range(out.weights.cast_const(), out.weights_cap) else {
        return STATUS_INVALID_POINTER;
    };
    let Some(out_ku_span) = non_empty_range(out.knots_u.cast_const(), out.knots_u_cap) else {
        return STATUS_INVALID_POINTER;
    };
    let Some(out_kv_span) = non_empty_range(out.knots_v.cast_const(), out.knots_v_cap) else {
        return STATUS_INVALID_POINTER;
    };
    let Some(out_lo_off_span) =
        non_empty_range(out.loop_offsets.cast_const(), out.loop_offsets_cap)
    else {
        return STATUS_INVALID_POINTER;
    };
    let Some(out_lo_out_span) = non_empty_range(out.loop_outer.cast_const(), out.loop_outer_cap)
    else {
        return STATUS_INVALID_POINTER;
    };
    let Some(out_tr_idx_span) = non_empty_range(
        out.trim_edge_indices.cast_const(),
        out.trim_edge_indices_cap,
    ) else {
        return STATUS_INVALID_POINTER;
    };
    let Some(out_tr_rev_span) =
        non_empty_range(out.trim_reversed.cast_const(), out.trim_reversed_cap)
    else {
        return STATUS_INVALID_POINTER;
    };

    let readonly = [
        in_struct_span,
        out_struct_span,
        controls_span,
        ku_span,
        kv_span,
        loop_outer_span,
        loop_counts_span,
        trim_idx_span,
        trim_rev_span,
    ];
    let writable = [
        meta_span,
        out_poles_span,
        out_weights_span,
        out_ku_span,
        out_kv_span,
        out_lo_off_span,
        out_lo_out_span,
        out_tr_idx_span,
        out_tr_rev_span,
    ];
    if !check_no_aliasing(&readonly, &writable) {
        return STATUS_INVALID_POINTER;
    }

    if inp.rational > 1 || inp.face_reversed > 1 {
        return STATUS_INVALID_FLAG;
    }

    let controls = unsafe { slice_from_checked(inp.controls, inp.controls_len) };
    let knots_u = unsafe { slice_from_checked(inp.knots_u, inp.knots_u_len) };
    let knots_v = unsafe { slice_from_checked(inp.knots_v, inp.knots_v_len) };
    let loop_outer = unsafe { slice_from_checked(inp.loop_outer, inp.loop_count) };
    let loop_trim_counts = unsafe { slice_from_checked(inp.loop_trim_counts, inp.loop_count) };
    let trim_edge_indices = unsafe { slice_from_checked(inp.trim_edge_indices, inp.trim_count) };
    let trim_reversed = unsafe { slice_from_checked(inp.trim_reversed, inp.trim_count) };

    let payload = match prepare_face_payload(
        inp.degree_u,
        inp.degree_v,
        inp.count_u,
        inp.count_v,
        inp.rational != 0,
        inp.face_reversed != 0,
        inp.edge_count,
        controls,
        knots_u,
        knots_v,
        loop_outer,
        loop_trim_counts,
        trim_edge_indices,
        trim_reversed,
    ) {
        Ok(p) => p,
        Err(e) => return e.status_code(),
    };

    let meta = FaceAdmissionMetadata {
        pole_doubles: payload.poles.len(),
        weight_count: payload.weights.len(),
        knots_u_count: payload.knots_u.len(),
        knots_v_count: payload.knots_v.len(),
        count_u: payload.count_u,
        count_v: payload.count_v,
        loop_count: payload.loop_outer.len(),
        trim_count: payload.trim_edge_indices.len(),
        degree_u: payload.degree_u,
        degree_v: payload.degree_v,
        face_reversed: u8::from(payload.face_reversed),
        rational: u8::from(payload.rational),
        _reserved: [0; 2],
    };

    let offsets_needed = payload.loop_offsets.len();
    if out.poles_cap < meta.pole_doubles
        || out.weights_cap < meta.weight_count
        || out.knots_u_cap < meta.knots_u_count
        || out.knots_v_cap < meta.knots_v_count
        || out.loop_offsets_cap < offsets_needed
        || out.loop_outer_cap < meta.loop_count
        || out.trim_edge_indices_cap < meta.trim_count
        || out.trim_reversed_cap < meta.trim_count
    {
        unsafe { ptr::write(metadata, meta) };
        return STATUS_CAPACITY;
    }

    unsafe {
        copy_into_checked(out.poles, &payload.poles);
        copy_into_checked(out.weights, &payload.weights);
        copy_into_checked(out.knots_u, &payload.knots_u);
        copy_into_checked(out.knots_v, &payload.knots_v);
        copy_into_checked(out.loop_offsets, &payload.loop_offsets);
        copy_into_checked(out.loop_outer, &payload.loop_outer);
        copy_into_checked(out.trim_edge_indices, &payload.trim_edge_indices);
        copy_into_checked(out.trim_reversed, &payload.trim_reversed);
        ptr::write(metadata, meta);
    }
    STATUS_OK
}
