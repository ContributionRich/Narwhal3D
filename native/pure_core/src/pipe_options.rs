//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `Pipe` command option validation, size-mode conversion, and thick-wall
//! ordering.
//!
//! This module is pure Rust with a caller-owned C ABI. Python owns command
//! prompting, document state, and OCCT shape construction; all option
//! normalization and validation rules live here so there is a single source of
//! truth without Python fallback logic.
//!
//! `OURS:` Self-selected design decisions for `Pipe` options:
//!   * `Diameter/Radius`: when `Diameter` is active, entered sizes are halved
//!     (`radius = diameter * 0.5`). Default remains `Radius`.
//!   * `Thick`: users may enter the two wall radii/diameters in either order;
//!     they are normalized to `(inner, outer) = (min, max)`. Equal values within
//!     `WALL_EQUAL_TOL` (`1e-12`) or any non-positive/non-finite value are
//!     explicitly refused.
//!   * `Cap`: accepts `None`, `Flat` (default), and `Round` (exact hemispherical
//!     end caps).

use std::mem::size_of;
use std::ptr;

use crate::{checked_slice, raw_span_is_valid};

const MAX_TEXT_INPUT: usize = 4096;
const MAX_PIPE_STATIONS: usize = 1024;
const WALL_EQUAL_TOL: f64 = 1e-12;
const TAPER_TOL: f64 = 1e-9;
const STATION_DUP_TOL: f64 = 1e-6;

/// C ABI status codes for `pipe_options` entry points.
pub const PIPE_OK: i32 = 0;
pub const PIPE_ERR_INVALID_ABI: i32 = -1;
pub const PIPE_ERR_NON_POSITIVE: i32 = -2;
pub const PIPE_ERR_EQUAL_WALLS: i32 = -3;
pub const PIPE_ERR_INVALID_CAP: i32 = -4;
pub const PIPE_ERR_INVALID_SIZE_MODE: i32 = -5;
pub const PIPE_ERR_INVALID_BLEND: i32 = -6;
pub const PIPE_ERR_INVALID_STATION_PARAM: i32 = -7;
pub const PIPE_ERR_DUPLICATE_STATION: i32 = -8;
pub const PIPE_ERR_THICK_WITH_STATIONS: i32 = -9;

/// Size input interpretation for `Pipe` (`Diameter/Radius`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum PipeSizeMode {
    Radius = 0,
    Diameter = 1,
}

/// End-cap mode for `Pipe` (`Cap`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum PipeCapMode {
    None = 0,
    Flat = 1,
    Round = 2,
}

/// Taper blending law for `Pipe` (`ShapeBlending`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum PipeBlendMode {
    Local = 0,
    Global = 1,
}

/// Typed validation errors for `Pipe` options.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipeOptionError {
    NonPositive,
    EqualWalls,
    InvalidCap,
    InvalidSizeMode,
    InvalidBlend,
    InvalidStationParam,
    DuplicateStation,
    ThickWithStations,
}

impl PipeOptionError {
    pub const fn status_code(self) -> i32 {
        match self {
            Self::NonPositive => PIPE_ERR_NON_POSITIVE,
            Self::EqualWalls => PIPE_ERR_EQUAL_WALLS,
            Self::InvalidCap => PIPE_ERR_INVALID_CAP,
            Self::InvalidSizeMode => PIPE_ERR_INVALID_SIZE_MODE,
            Self::InvalidBlend => PIPE_ERR_INVALID_BLEND,
            Self::InvalidStationParam => PIPE_ERR_INVALID_STATION_PARAM,
            Self::DuplicateStation => PIPE_ERR_DUPLICATE_STATION,
            Self::ThickWithStations => PIPE_ERR_THICK_WITH_STATIONS,
        }
    }
}

/// One validated interior radius station along a rail, parameterized by
/// normalized rail arc length `param` in `(0, 1)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PipeStation {
    pub param: f64,
    pub radius: f64,
}

/// C ABI layout for `PipeStation`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PipeStationC {
    pub param: f64,
    pub radius: f64,
}

impl From<PipeStation> for PipeStationC {
    fn from(s: PipeStation) -> Self {
        Self {
            param: s.param,
            radius: s.radius,
        }
    }
}

/// Validated, normalized pipe parameters in radius units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PipePlan {
    pub cap: PipeCapMode,
    pub blend: PipeBlendMode,
    pub thick: bool,
    pub tapered: bool,
    pub outer_start: f64,
    pub outer_end: f64,
    pub inner_start: f64,
    pub inner_end: f64,
}

/// C ABI layout for `PipePlan`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PipePlanC {
    pub cap: i32,
    pub blend: i32,
    pub thick: u8,
    pub tapered: u8,
    pub _pad: [u8; 6],
    pub outer_start: f64,
    pub outer_end: f64,
    pub inner_start: f64,
    pub inner_end: f64,
}

impl From<PipePlan> for PipePlanC {
    fn from(plan: PipePlan) -> Self {
        Self {
            cap: plan.cap as i32,
            blend: plan.blend as i32,
            thick: u8::from(plan.thick),
            tapered: u8::from(plan.tapered),
            _pad: [0; 6],
            outer_start: plan.outer_start,
            outer_end: plan.outer_end,
            inner_start: plan.inner_start,
            inner_end: plan.inner_end,
        }
    }
}

/// Parse a `Cap` option string (`None`, `Flat`, `Round`).
pub fn parse_cap_mode(text: &str) -> Result<PipeCapMode, PipeOptionError> {
    match text.trim().to_ascii_lowercase().as_str() {
        "none" => Ok(PipeCapMode::None),
        "flat" => Ok(PipeCapMode::Flat),
        "round" => Ok(PipeCapMode::Round),
        _ => Err(PipeOptionError::InvalidCap),
    }
}

/// Parse a `Diameter/Radius` mode string (`Radius` or `Diameter`).
pub fn parse_size_mode(text: &str) -> Result<PipeSizeMode, PipeOptionError> {
    match text.trim().to_ascii_lowercase().as_str() {
        "radius" | "r" => Ok(PipeSizeMode::Radius),
        "diameter" | "d" => Ok(PipeSizeMode::Diameter),
        _ => Err(PipeOptionError::InvalidSizeMode),
    }
}

/// Parse a `ShapeBlending` option string (`Local` or `Global`).
pub fn parse_blend_mode(text: &str) -> Result<PipeBlendMode, PipeOptionError> {
    match text.trim().to_ascii_lowercase().as_str() {
        "local" => Ok(PipeBlendMode::Local),
        "global" => Ok(PipeBlendMode::Global),
        _ => Err(PipeOptionError::InvalidBlend),
    }
}

/// Convert a positive finite radius or diameter value into a radius.
pub fn normalize_size_to_radius(value: f64, mode: PipeSizeMode) -> Result<f64, PipeOptionError> {
    if !value.is_finite() || value <= 0.0 {
        return Err(PipeOptionError::NonPositive);
    }
    let radius = match mode {
        PipeSizeMode::Radius => value,
        PipeSizeMode::Diameter => value * 0.5,
    };
    if !radius.is_finite() || radius <= 0.0 {
        return Err(PipeOptionError::NonPositive);
    }
    Ok(radius)
}

/// Validate and order two wall sizes into `(inner_radius, outer_radius)`.
///
/// `OURS:` Users may supply inner and outer sizes in either order; equal walls
/// (within `WALL_EQUAL_TOL`) are refused because a zero-thickness wall cannot
/// define a valid B-rep solid.
pub fn normalize_thick_radii(
    first_value: f64,
    second_value: f64,
    mode: PipeSizeMode,
) -> Result<(f64, f64), PipeOptionError> {
    let r1 = normalize_size_to_radius(first_value, mode)?;
    let r2 = normalize_size_to_radius(second_value, mode)?;
    if (r1 - r2).abs() <= WALL_EQUAL_TOL {
        return Err(PipeOptionError::EqualWalls);
    }
    if r1 < r2 {
        Ok((r1, r2))
    } else {
        Ok((r2, r1))
    }
}

/// Validate and normalize all `Pipe` build parameters into radius units.
#[allow(clippy::too_many_arguments)]
pub fn resolve_pipe_plan(
    cap_text: &str,
    size_mode_text: &str,
    blend_text: &str,
    thick: bool,
    start_value: f64,
    end_value: f64,
    second_start_value: f64,
    second_end_value: f64,
) -> Result<PipePlan, PipeOptionError> {
    let cap = parse_cap_mode(cap_text)?;
    let size_mode = parse_size_mode(size_mode_text)?;
    let blend = parse_blend_mode(blend_text)?;

    let (inner_start, outer_start, inner_end, outer_end) = if thick {
        let (is0, os0) = normalize_thick_radii(start_value, second_start_value, size_mode)?;
        let (ie1, oe1) = normalize_thick_radii(end_value, second_end_value, size_mode)?;
        (is0, os0, ie1, oe1)
    } else {
        let os0 = normalize_size_to_radius(start_value, size_mode)?;
        let oe1 = normalize_size_to_radius(end_value, size_mode)?;
        (0.0, os0, 0.0, oe1)
    };

    let tapered = (outer_start - outer_end).abs() > TAPER_TOL
        || (thick && (inner_start - inner_end).abs() > TAPER_TOL);

    Ok(PipePlan {
        cap,
        blend,
        thick,
        tapered,
        outer_start,
        outer_end,
        inner_start,
        inner_end,
    })
}

/// Validate, convert to radius units, sort along the rail, and deduplicate-check
/// interior radius stations `(normalized_arc_length, raw_size)`.
///
/// `OURS:` Stations are parameterized by normalized arc length in `(0, 1)`.
/// Points within `STATION_DUP_TOL` (`1e-6`) of either rail endpoint (`0` or `1`)
/// or of another station are explicitly refused as duplicates. `thick` is refused here:
/// one size per station cannot give both walls, so the caller orders each station's two
/// sizes with [`normalize_thick_radii`] and passes the outer ones without `thick`.
pub fn normalize_pipe_stations(
    stations: &[(f64, f64)],
    mode: PipeSizeMode,
    thick: bool,
) -> Result<Vec<PipeStation>, PipeOptionError> {
    if stations.is_empty() {
        return Ok(Vec::new());
    }
    if thick {
        return Err(PipeOptionError::ThickWithStations);
    }
    let mut out = Vec::with_capacity(stations.len());
    for &(param, raw_size) in stations {
        if !param.is_finite() || !(0.0..=1.0).contains(&param) {
            return Err(PipeOptionError::InvalidStationParam);
        }
        if param <= STATION_DUP_TOL || param >= 1.0 - STATION_DUP_TOL {
            return Err(PipeOptionError::DuplicateStation);
        }
        let radius = normalize_size_to_radius(raw_size, mode)?;
        out.push(PipeStation { param, radius });
    }
    out.sort_by(|a, b| a.param.total_cmp(&b.param));
    for pair in out.windows(2) {
        if (pair[1].param - pair[0].param).abs() <= STATION_DUP_TOL {
            return Err(PipeOptionError::DuplicateStation);
        }
    }
    Ok(out)
}

/// Evaluate the piecewise variable-radius law at a normalized span coordinate `s` in `[0, 1]`.
///
/// `OURS:` Multi-station blending applies the chosen `ShapeBlending` between each
/// pair of neighbouring stations `(s_i, r_i) -> (s_{i+1}, r_{i+1})`:
///   * `Global`: linear per span.
///   * `Local`: cubic Hermite S-curve (`3u^2 - 2u^3`, matching OCCT `Law_S` per
///     span), giving zero slope at start, end, and every interior station.
///
/// MEASURED contract of the built OCCT pipe: each station radius is exact at its
/// normalized rail ARC-LENGTH position, but BETWEEN stations the OCCT law runs in the
/// rail's law (curve) parameter, not in arc length. On a nonuniform rail the radius
/// between stations therefore differs from this arc-length model (a collinear nonuniform
/// cubic with radii 1/2/1 measures a tube centroid x=4.575 Global / 4.493 Local, not 5).
/// This function is the per-span model only; it is not a claim about the built geometry.
pub fn eval_pipe_radius_law(
    start_radius: f64,
    end_radius: f64,
    sorted_stations: &[PipeStation],
    blend: PipeBlendMode,
    s: f64,
) -> Result<f64, PipeOptionError> {
    if !start_radius.is_finite()
        || start_radius <= 0.0
        || !end_radius.is_finite()
        || end_radius <= 0.0
    {
        return Err(PipeOptionError::NonPositive);
    }
    if !s.is_finite() || !(0.0..=1.0).contains(&s) {
        return Err(PipeOptionError::InvalidStationParam);
    }
    let mut prev_p = 0.0_f64;
    let mut prev_r = start_radius;
    for st in sorted_stations {
        if !st.param.is_finite()
            || st.param <= prev_p + STATION_DUP_TOL
            || st.param >= 1.0 - STATION_DUP_TOL
        {
            return Err(PipeOptionError::DuplicateStation);
        }
        if !st.radius.is_finite() || st.radius <= 0.0 {
            return Err(PipeOptionError::NonPositive);
        }
        if s <= st.param {
            return Ok(eval_span(prev_p, prev_r, st.param, st.radius, blend, s));
        }
        prev_p = st.param;
        prev_r = st.radius;
    }
    Ok(eval_span(prev_p, prev_r, 1.0, end_radius, blend, s))
}

fn eval_span(u0: f64, r0: f64, u1: f64, r1: f64, blend: PipeBlendMode, s: f64) -> f64 {
    let u = ((s - u0) / (u1 - u0)).clamp(0.0, 1.0);
    let weight = match blend {
        PipeBlendMode::Global => u,
        PipeBlendMode::Local => u * u * (3.0 - 2.0 * u),
    };
    r0 + (r1 - r0) * weight
}

fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if len == 0 {
        return None;
    }
    let start = ptr as usize;
    let bytes = len.checked_mul(size_of::<T>())?;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

fn ranges_overlap(a: Option<(usize, usize)>, b: Option<(usize, usize)>) -> bool {
    match (a, b) {
        (Some((a0, a1)), Some((b0, b1))) => a0 < b1 && b0 < a1,
        _ => false,
    }
}

/// C ABI: convert a single entered radius or diameter to a validated radius.
///
/// Writes `out_radius` only when returning `PIPE_OK` (`0`).
///
/// # Safety
/// `out_radius` must point to one writable, aligned `f64` (may be uninitialized).
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_pipe_radius_from_input_v1(
    value: f64,
    is_diameter: u8,
    out_radius: *mut f64,
) -> i32 {
    if is_diameter > 1 || !raw_span_is_valid(out_radius.cast_const(), 1) {
        return PIPE_ERR_INVALID_ABI;
    }
    let mode = if is_diameter != 0 {
        PipeSizeMode::Diameter
    } else {
        PipeSizeMode::Radius
    };
    match normalize_size_to_radius(value, mode) {
        Ok(radius) => {
            unsafe { ptr::write(out_radius, radius) };
            PIPE_OK
        }
        Err(err) => err.status_code(),
    }
}

/// C ABI: validate and normalize `Pipe` options into a `PipePlanC`.
///
/// Writes `out_plan` only when returning `PIPE_OK` (`0`).
///
/// # Safety
/// Input byte pointers must reference their stated lengths (or be null when len
/// is 0). `out_plan` must point to one writable, aligned `PipePlanC` (may be
/// uninitialized) and must not overlap any input buffer.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_pipe_plan_v1(
    cap_ptr: *const u8,
    cap_len: usize,
    size_mode_ptr: *const u8,
    size_mode_len: usize,
    blend_ptr: *const u8,
    blend_len: usize,
    thick: u8,
    start_value: f64,
    end_value: f64,
    second_start_value: f64,
    second_end_value: f64,
    out_plan: *mut PipePlanC,
) -> i32 {
    if cap_len > MAX_TEXT_INPUT
        || size_mode_len > MAX_TEXT_INPUT
        || blend_len > MAX_TEXT_INPUT
        || thick > 1
        || !raw_span_is_valid(out_plan.cast_const(), 1)
    {
        return PIPE_ERR_INVALID_ABI;
    }
    if !raw_span_is_valid(cap_ptr, cap_len)
        || !raw_span_is_valid(size_mode_ptr, size_mode_len)
        || !raw_span_is_valid(blend_ptr, blend_len)
    {
        return PIPE_ERR_INVALID_ABI;
    }
    let out_range = byte_range(out_plan.cast_const(), 1);
    if ranges_overlap(byte_range(cap_ptr, cap_len), out_range)
        || ranges_overlap(byte_range(size_mode_ptr, size_mode_len), out_range)
        || ranges_overlap(byte_range(blend_ptr, blend_len), out_range)
    {
        return PIPE_ERR_INVALID_ABI;
    }

    let Some(cap_bytes) = (unsafe { checked_slice(cap_ptr, cap_len) }) else {
        return PIPE_ERR_INVALID_ABI;
    };
    let Some(size_bytes) = (unsafe { checked_slice(size_mode_ptr, size_mode_len) }) else {
        return PIPE_ERR_INVALID_ABI;
    };
    let Some(blend_bytes) = (unsafe { checked_slice(blend_ptr, blend_len) }) else {
        return PIPE_ERR_INVALID_ABI;
    };
    let (Ok(cap_text), Ok(size_text), Ok(blend_text)) = (
        std::str::from_utf8(cap_bytes),
        std::str::from_utf8(size_bytes),
        std::str::from_utf8(blend_bytes),
    ) else {
        return PIPE_ERR_INVALID_ABI;
    };

    match resolve_pipe_plan(
        cap_text,
        size_text,
        blend_text,
        thick != 0,
        start_value,
        end_value,
        second_start_value,
        second_end_value,
    ) {
        Ok(plan) => {
            unsafe { ptr::write(out_plan, PipePlanC::from(plan)) };
            PIPE_OK
        }
        Err(err) => err.status_code(),
    }
}

/// C ABI: validate, convert, sort, and deduplicate-check interior pipe radius stations.
///
/// Writes `count` sorted `PipeStationC` records into `out_stations` only when
/// returning `PIPE_OK` (`0`).
///
/// # Safety
/// `params_ptr` and `sizes_ptr` must reference `count` `f64` values (or be null
/// when `count == 0`). `out_stations` must point to `out_capacity` writable,
/// aligned `PipeStationC` slots (when `count > 0`) and must not overlap either
/// input buffer.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_pipe_normalize_stations_v1(
    params_ptr: *const f64,
    sizes_ptr: *const f64,
    count: usize,
    is_diameter: u8,
    thick: u8,
    out_stations: *mut PipeStationC,
    out_capacity: usize,
) -> i32 {
    if is_diameter > 1 || thick > 1 || count > MAX_PIPE_STATIONS || out_capacity < count {
        return PIPE_ERR_INVALID_ABI;
    }
    if count == 0 {
        return PIPE_OK;
    }
    if !raw_span_is_valid(params_ptr, count)
        || !raw_span_is_valid(sizes_ptr, count)
        || !raw_span_is_valid(out_stations.cast_const(), count)
    {
        return PIPE_ERR_INVALID_ABI;
    }
    let out_range = byte_range(out_stations.cast_const(), count);
    if ranges_overlap(byte_range(params_ptr, count), out_range)
        || ranges_overlap(byte_range(sizes_ptr, count), out_range)
    {
        return PIPE_ERR_INVALID_ABI;
    }
    let Some(params) = (unsafe { checked_slice(params_ptr, count) }) else {
        return PIPE_ERR_INVALID_ABI;
    };
    let Some(sizes) = (unsafe { checked_slice(sizes_ptr, count) }) else {
        return PIPE_ERR_INVALID_ABI;
    };
    let pairs: Vec<(f64, f64)> = params.iter().copied().zip(sizes.iter().copied()).collect();
    let mode = if is_diameter != 0 {
        PipeSizeMode::Diameter
    } else {
        PipeSizeMode::Radius
    };
    match normalize_pipe_stations(&pairs, mode, thick != 0) {
        Ok(normalized) => {
            for (idx, st) in normalized.into_iter().enumerate() {
                unsafe { ptr::write(out_stations.add(idx), PipeStationC::from(st)) };
            }
            PIPE_OK
        }
        Err(err) => err.status_code(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    #[test]
    fn diameter_halves_to_exact_radius() {
        assert_eq!(
            normalize_size_to_radius(4.0, PipeSizeMode::Diameter),
            Ok(2.0)
        );
        assert_eq!(normalize_size_to_radius(2.5, PipeSizeMode::Radius), Ok(2.5));
        assert_eq!(
            normalize_size_to_radius(0.0, PipeSizeMode::Diameter),
            Err(PipeOptionError::NonPositive)
        );
        assert_eq!(
            normalize_size_to_radius(-3.0, PipeSizeMode::Radius),
            Err(PipeOptionError::NonPositive)
        );
        assert_eq!(
            normalize_size_to_radius(f64::NAN, PipeSizeMode::Radius),
            Err(PipeOptionError::NonPositive)
        );
        assert_eq!(
            normalize_size_to_radius(f64::INFINITY, PipeSizeMode::Diameter),
            Err(PipeOptionError::NonPositive)
        );
    }

    #[test]
    fn thick_orders_inner_outer_and_refuses_equal_or_non_positive() {
        assert_eq!(
            normalize_thick_radii(3.0, 1.5, PipeSizeMode::Radius),
            Ok((1.5, 3.0))
        );
        assert_eq!(
            normalize_thick_radii(2.0, 6.0, PipeSizeMode::Diameter),
            Ok((1.0, 3.0))
        );
        assert_eq!(
            normalize_thick_radii(2.0, 2.0, PipeSizeMode::Radius),
            Err(PipeOptionError::EqualWalls)
        );
        assert_eq!(
            normalize_thick_radii(4.0, 4.0 + 1e-13, PipeSizeMode::Diameter),
            Err(PipeOptionError::EqualWalls)
        );
        assert_eq!(
            normalize_thick_radii(0.0, 2.0, PipeSizeMode::Radius),
            Err(PipeOptionError::NonPositive)
        );
    }

    #[test]
    fn cap_size_and_blend_modes_validate_strictly() {
        assert_eq!(parse_cap_mode("None"), Ok(PipeCapMode::None));
        assert_eq!(parse_cap_mode("Flat"), Ok(PipeCapMode::Flat));
        assert_eq!(parse_cap_mode("Round"), Ok(PipeCapMode::Round));
        assert_eq!(parse_cap_mode("round"), Ok(PipeCapMode::Round));
        assert_eq!(parse_cap_mode("Bevel"), Err(PipeOptionError::InvalidCap));

        assert_eq!(parse_size_mode("Radius"), Ok(PipeSizeMode::Radius));
        assert_eq!(parse_size_mode("Diameter"), Ok(PipeSizeMode::Diameter));
        assert_eq!(
            parse_size_mode("Width"),
            Err(PipeOptionError::InvalidSizeMode)
        );

        assert_eq!(parse_blend_mode("Local"), Ok(PipeBlendMode::Local));
        assert_eq!(parse_blend_mode("Global"), Ok(PipeBlendMode::Global));
        assert_eq!(
            parse_blend_mode("Cubic"),
            Err(PipeOptionError::InvalidBlend)
        );
    }

    #[test]
    fn resolve_plan_handles_round_cap_diameter_and_thick_taper() {
        let plan = resolve_pipe_plan("Round", "Diameter", "Global", true, 6.0, 8.0, 2.0, 4.0)
            .expect("valid thick tapered round-cap plan");
        assert_eq!(plan.cap, PipeCapMode::Round);
        assert_eq!(plan.blend, PipeBlendMode::Global);
        assert!(plan.thick);
        assert!(plan.tapered);
        assert_eq!(plan.inner_start, 1.0);
        assert_eq!(plan.outer_start, 3.0);
        assert_eq!(plan.inner_end, 2.0);
        assert_eq!(plan.outer_end, 4.0);
    }

    #[test]
    fn ffi_plan_accepts_uninit_output_and_rejects_overlap() {
        let cap = b"Round";
        let size = b"Diameter";
        let blend = b"Local";
        let mut out = MaybeUninit::<PipePlanC>::uninit();
        let rc = unsafe {
            narwhal_pure_core_pipe_plan_v1(
                cap.as_ptr(),
                cap.len(),
                size.as_ptr(),
                size.len(),
                blend.as_ptr(),
                blend.len(),
                1,
                8.0,
                8.0,
                4.0,
                4.0,
                out.as_mut_ptr(),
            )
        };
        assert_eq!(rc, PIPE_OK);
        let plan = unsafe { out.assume_init() };
        assert_eq!(plan.cap, PipeCapMode::Round as i32);
        assert_eq!(plan.blend, PipeBlendMode::Local as i32);
        assert_eq!(plan.thick, 1);
        assert_eq!(plan.tapered, 0);
        assert_eq!(plan.inner_start, 2.0);
        assert_eq!(plan.outer_start, 4.0);

        // Overlapping input and output must be rejected before any read/write.
        let mut raw = [0u8; 64];
        raw[..4].copy_from_slice(b"Flat");
        let plan_ptr = raw.as_mut_ptr().cast::<PipePlanC>();
        let overlap_rc = unsafe {
            narwhal_pure_core_pipe_plan_v1(
                raw.as_ptr(),
                4,
                size.as_ptr(),
                size.len(),
                blend.as_ptr(),
                blend.len(),
                0,
                2.0,
                2.0,
                0.0,
                0.0,
                plan_ptr,
            )
        };
        assert_eq!(overlap_rc, PIPE_ERR_INVALID_ABI);
    }

    #[test]
    fn ffi_radius_from_input_uninit_and_errors() {
        let mut out = MaybeUninit::<f64>::uninit();
        let rc = unsafe { narwhal_pure_core_pipe_radius_from_input_v1(5.0, 1, out.as_mut_ptr()) };
        assert_eq!(rc, PIPE_OK);
        assert_eq!(unsafe { out.assume_init() }, 2.5);

        let rc_bad =
            unsafe { narwhal_pure_core_pipe_radius_from_input_v1(-1.0, 0, out.as_mut_ptr()) };
        assert_eq!(rc_bad, PIPE_ERR_NON_POSITIVE);

        let rc_null =
            unsafe { narwhal_pure_core_pipe_radius_from_input_v1(1.0, 0, ptr::null_mut()) };
        assert_eq!(rc_null, PIPE_ERR_INVALID_ABI);
    }

    #[test]
    fn stations_sort_convert_and_refuse_duplicates_and_thick() {
        let sorted = normalize_pipe_stations(
            &[(0.75, 6.0), (0.25, 4.0), (0.5, 8.0)],
            PipeSizeMode::Diameter,
            false,
        )
        .expect("unsorted diameter stations should normalize and sort");
        assert_eq!(
            sorted,
            vec![
                PipeStation {
                    param: 0.25,
                    radius: 2.0
                },
                PipeStation {
                    param: 0.5,
                    radius: 4.0
                },
                PipeStation {
                    param: 0.75,
                    radius: 3.0
                },
            ]
        );

        // Duplicate interior station refused
        assert_eq!(
            normalize_pipe_stations(
                &[(0.5, 2.0), (0.5 + 5e-7, 3.0)],
                PipeSizeMode::Radius,
                false
            ),
            Err(PipeOptionError::DuplicateStation)
        );
        // Endpoint stations (at 0 or 1) refused as duplicates
        assert_eq!(
            normalize_pipe_stations(&[(0.0, 2.0)], PipeSizeMode::Radius, false),
            Err(PipeOptionError::DuplicateStation)
        );
        assert_eq!(
            normalize_pipe_stations(&[(1.0, 2.0)], PipeSizeMode::Radius, false),
            Err(PipeOptionError::DuplicateStation)
        );
        // Out of range / non-finite param refused
        assert_eq!(
            normalize_pipe_stations(&[(-0.1, 2.0)], PipeSizeMode::Radius, false),
            Err(PipeOptionError::InvalidStationParam)
        );
        assert_eq!(
            normalize_pipe_stations(&[(f64::NAN, 2.0)], PipeSizeMode::Radius, false),
            Err(PipeOptionError::InvalidStationParam)
        );
        // Non-positive radius refused
        assert_eq!(
            normalize_pipe_stations(&[(0.5, 0.0)], PipeSizeMode::Radius, false),
            Err(PipeOptionError::NonPositive)
        );
        // Thick=Yes with stations refused by name, empty stations allowed
        assert_eq!(
            normalize_pipe_stations(&[(0.5, 2.0)], PipeSizeMode::Radius, true),
            Err(PipeOptionError::ThickWithStations)
        );
        assert_eq!(
            normalize_pipe_stations(&[], PipeSizeMode::Radius, true),
            Ok(vec![])
        );
    }

    #[test]
    fn radius_law_global_is_piecewise_linear_and_local_has_zero_slope_at_stations() {
        let stations = vec![PipeStation {
            param: 0.5,
            radius: 2.0,
        }];
        // Endpoint and station exactness
        for blend in [PipeBlendMode::Global, PipeBlendMode::Local] {
            assert!(
                (eval_pipe_radius_law(1.0, 1.0, &stations, blend, 0.0).unwrap() - 1.0).abs()
                    < 1e-12
            );
            assert!(
                (eval_pipe_radius_law(1.0, 1.0, &stations, blend, 0.5).unwrap() - 2.0).abs()
                    < 1e-12
            );
            assert!(
                (eval_pipe_radius_law(1.0, 1.0, &stations, blend, 1.0).unwrap() - 1.0).abs()
                    < 1e-12
            );
        }

        // Global: 3 interior points per span are exact linear interpolation in arc length
        for &(s, expected) in &[
            (0.125, 1.25),
            (0.25, 1.5),
            (0.375, 1.75),
            (0.625, 1.75),
            (0.75, 1.5),
            (0.875, 1.25),
        ] {
            let r = eval_pipe_radius_law(1.0, 1.0, &stations, PipeBlendMode::Global, s).unwrap();
            assert!(
                (r - expected).abs() < 1e-12,
                "Global at s={s}: got {r}, want {expected}"
            );
        }

        // Local: finite-difference slope at start, interior station, and end is < 1e-4
        let h = 1e-6;
        let slope_start = (eval_pipe_radius_law(1.0, 1.0, &stations, PipeBlendMode::Local, h)
            .unwrap()
            - eval_pipe_radius_law(1.0, 1.0, &stations, PipeBlendMode::Local, 0.0).unwrap())
            / h;
        let slope_mid_left = (eval_pipe_radius_law(1.0, 1.0, &stations, PipeBlendMode::Local, 0.5)
            .unwrap()
            - eval_pipe_radius_law(1.0, 1.0, &stations, PipeBlendMode::Local, 0.5 - h).unwrap())
            / h;
        let slope_mid_right =
            (eval_pipe_radius_law(1.0, 1.0, &stations, PipeBlendMode::Local, 0.5 + h).unwrap()
                - eval_pipe_radius_law(1.0, 1.0, &stations, PipeBlendMode::Local, 0.5).unwrap())
                / h;
        let slope_end = (eval_pipe_radius_law(1.0, 1.0, &stations, PipeBlendMode::Local, 1.0)
            .unwrap()
            - eval_pipe_radius_law(1.0, 1.0, &stations, PipeBlendMode::Local, 1.0 - h).unwrap())
            / h;
        assert!(slope_start.abs() < 1e-4, "slope_start={slope_start}");
        assert!(
            slope_mid_left.abs() < 1e-4,
            "slope_mid_left={slope_mid_left}"
        );
        assert!(
            slope_mid_right.abs() < 1e-4,
            "slope_mid_right={slope_mid_right}"
        );
        assert!(slope_end.abs() < 1e-4, "slope_end={slope_end}");
    }

    #[test]
    fn ffi_normalize_stations_sorts_validates_and_rejects_bad_abi() {
        let params = [0.75, 0.25];
        let sizes = [6.0, 4.0];
        let mut out = [MaybeUninit::<PipeStationC>::uninit(); 2];
        let rc = unsafe {
            narwhal_pure_core_pipe_normalize_stations_v1(
                params.as_ptr(),
                sizes.as_ptr(),
                2,
                1,
                0,
                out.as_mut_ptr().cast::<PipeStationC>(),
                2,
            )
        };
        assert_eq!(rc, PIPE_OK);
        let s0 = unsafe { out[0].assume_init() };
        let s1 = unsafe { out[1].assume_init() };
        assert_eq!(s0.param, 0.25);
        assert_eq!(s0.radius, 2.0);
        assert_eq!(s1.param, 0.75);
        assert_eq!(s1.radius, 3.0);

        // Duplicate station returns PIPE_ERR_DUPLICATE_STATION
        let dup_params = [0.5, 0.5];
        let dup_rc = unsafe {
            narwhal_pure_core_pipe_normalize_stations_v1(
                dup_params.as_ptr(),
                sizes.as_ptr(),
                2,
                0,
                0,
                out.as_mut_ptr().cast::<PipeStationC>(),
                2,
            )
        };
        assert_eq!(dup_rc, PIPE_ERR_DUPLICATE_STATION);

        // Thick + stations returns PIPE_ERR_THICK_WITH_STATIONS
        let thick_rc = unsafe {
            narwhal_pure_core_pipe_normalize_stations_v1(
                params.as_ptr(),
                sizes.as_ptr(),
                2,
                0,
                1,
                out.as_mut_ptr().cast::<PipeStationC>(),
                2,
            )
        };
        assert_eq!(thick_rc, PIPE_ERR_THICK_WITH_STATIONS);

        // Short capacity rejected
        let cap_rc = unsafe {
            narwhal_pure_core_pipe_normalize_stations_v1(
                params.as_ptr(),
                sizes.as_ptr(),
                2,
                0,
                0,
                out.as_mut_ptr().cast::<PipeStationC>(),
                1,
            )
        };
        assert_eq!(cap_rc, PIPE_ERR_INVALID_ABI);

        // Empty count with null pointers succeeds
        let empty_rc = unsafe {
            narwhal_pure_core_pipe_normalize_stations_v1(
                ptr::null(),
                ptr::null(),
                0,
                0,
                1,
                ptr::null_mut(),
                0,
            )
        };
        assert_eq!(empty_rc, PIPE_OK);
    }
}
