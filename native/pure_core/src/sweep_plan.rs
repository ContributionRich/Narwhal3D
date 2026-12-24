//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! What a sweep builds, decided before any host geometry exists: the frame
//! style, the exact or the sampled construction, a pipe's start circle and cap,
//! and the rigid or scaled matrix that carries the section to each station.
//!
//! The matrices reproduce openNURBS' plane, plane-to-plane and scale arithmetic
//! operation for operation, so a section placed here has the same coordinates,
//! bit for bit, as one placed by the host's own `Transform` constructors.

use std::ptr;

use crate::arclength::station_params_by_arclength;
use crate::nearest::Nurbs;
use crate::sweep_frames::{
    any_perp, byte_range, cross, curve_rail_up, default_stations, dot, finite3, has_any_overlap,
    parse_nurbs, scale, sub, unit, ERR_INPUT, ERR_NULL, ERR_STYLE, FRAME_STRIDE, STATUS_OK,
    STYLE_FREEFORM, STYLE_ROADLIKE,
};

pub const ERR_PIPE_RADIUS: i32 = -10;
pub const ERR_PIPE_START: i32 = -11;
pub const ERR_CAP_ROUND: i32 = -12;
pub const ERR_CAP_UNKNOWN: i32 = -13;

/// Skin sections placed at stations along the rail.
pub const ROUTE_SAMPLED: u32 = 0;
/// The kernel sweeps the section itself, rotation-minimising.
pub const ROUTE_EXACT: u32 = 1;
/// The kernel sweeps the section itself about a constant binormal.
pub const ROUTE_EXACT_BINORMAL: u32 = 2;

/// Doubles per row-major 4x4 matrix.
pub const XFORM_STRIDE: usize = 16;
/// How far from +-1 the cosine between a Roadlike up and the rail's plane
/// normal may be for the kernel's constant binormal to be the same frame.
const UP_IS_NORMAL_TOL: f64 = 1e-9;
const MAX_NAME_BYTES: usize = 256;
const MAX_STATIONS: usize = 4096;

type Matrix = [[f64; 4]; 4];

/// The built frame style called `name`, ignoring case.
pub fn frame_style(name: &str) -> Option<u32> {
    match name.to_lowercase().as_str() {
        "freeform" => Some(STYLE_FREEFORM),
        "roadlike" => Some(STYLE_ROADLIKE),
        _ => None,
    }
}

/// The construction of a one-rail sweep whose rail lies in a plane of unit
/// `normal`. A Roadlike up that is not that normal frames the section in a way
/// the kernel does not, so it keeps the sampled construction.
pub fn planar_route(style: u32, up: Option<[f64; 3]>, normal: [f64; 3]) -> u32 {
    if style == STYLE_FREEFORM {
        return ROUTE_EXACT;
    }
    let along = match up {
        None => Some(normal),
        Some(up) => unit(up),
    }
    .map_or(0.0, |axis| dot(axis, normal).abs());
    if (along - 1.0).abs() <= UP_IS_NORMAL_TOL {
        ROUTE_EXACT_BINORMAL
    } else {
        ROUTE_SAMPLED
    }
}

/// A pipe's construction: `(exact, flat_caps)`. Of several bad options the radius is
/// reported first, then the frame style, then the cap.
pub fn pipe_plan(
    radius: f64,
    style: &str,
    cap: &str,
    has_up: bool,
    has_stations: bool,
) -> Result<(bool, bool), i32> {
    check_radius(radius)?;
    let style = frame_style(style).ok_or(ERR_STYLE)?;
    let flat = match cap.to_lowercase().as_str() {
        "none" => false,
        "flat" => true,
        "round" => return Err(ERR_CAP_ROUND),
        _ => return Err(ERR_CAP_UNKNOWN),
    };
    Ok((style == STYLE_FREEFORM && !has_up && !has_stations, flat))
}

fn check_radius(radius: f64) -> Result<(), i32> {
    if radius.is_finite() && radius > 0.0 {
        Ok(())
    } else {
        Err(ERR_PIPE_RADIUS)
    }
}

/// An orthonormal plane built the way openNURBS builds one from two axes.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Plane {
    origin: [f64; 3],
    axes: [[f64; 3]; 3],
}

const WORLD_XY: Plane = Plane {
    origin: [0.0; 3],
    axes: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
};

/// openNURBS' vector length: the largest component is factored out first.
fn host_length(v: [f64; 3]) -> f64 {
    let [mut x, mut y, mut z] = v.map(f64::abs);
    if y >= x && y >= z {
        std::mem::swap(&mut x, &mut y);
    } else if z >= x && z >= y {
        std::mem::swap(&mut x, &mut z);
    }
    if x == 0.0 {
        return 0.0;
    }
    y /= x;
    z /= x;
    x * (1.0 + y * y + z * z).sqrt()
}

fn host_unit(v: [f64; 3]) -> Option<[f64; 3]> {
    let length = host_length(v);
    let out = v.map(|c| c / length);
    (length > f64::MIN_POSITIVE && finite3(out)).then_some(out)
}

impl Plane {
    fn new(origin: [f64; 3], x: [f64; 3], y: [f64; 3]) -> Option<Self> {
        let x = host_unit(x)?;
        let y = host_unit(sub(y, scale(x, dot(y, x))))?;
        let z = host_unit(cross(x, y))?;
        finite3(origin).then_some(Self {
            origin,
            axes: [x, y, z],
        })
    }

    fn from_frame(frame: &[f64]) -> Option<Self> {
        let at = |i: usize| Some([*frame.get(i)?, *frame.get(i + 1)?, *frame.get(i + 2)?]);
        Self::new(at(0)?, at(3)?, at(6)?)
    }

    /// Rows are the axes: world directions to plane coordinates.
    fn to_local(self) -> Matrix {
        let [x, y, z] = self.axes;
        [
            [x[0], x[1], x[2], 0.0],
            [y[0], y[1], y[2], 0.0],
            [z[0], z[1], z[2], 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ]
    }

    /// Columns are the axes, each multiplied by its factor.
    fn to_world(self, factors: [f64; 3]) -> Matrix {
        let [x, y, z] = self.axes;
        let [a, b, c] = factors;
        let row = |i: usize| [a * x[i], b * y[i], c * z[i], 0.0];
        [row(0), row(1), row(2), [0.0, 0.0, 0.0, 1.0]]
    }
}

fn mul(a: Matrix, b: Matrix) -> Matrix {
    let mut out = [[0.0; 4]; 4];
    for (row, left) in out.iter_mut().zip(a) {
        for (j, cell) in row.iter_mut().enumerate() {
            *cell = left[0] * b[0][j] + left[1] * b[1][j] + left[2] * b[2][j] + left[3] * b[3][j];
        }
    }
    out
}

fn translation(v: [f64; 3]) -> Matrix {
    [
        [1.0, 0.0, 0.0, v[0]],
        [0.0, 1.0, 0.0, v[1]],
        [0.0, 0.0, 1.0, v[2]],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

fn plane_to_plane(from: Plane, to: Plane) -> Matrix {
    let turn = mul(to.to_world([1.0; 3]), from.to_local());
    mul(
        translation(to.origin),
        mul(turn, translation(sub([0.0; 3], from.origin))),
    )
}

fn scale_in_plane(plane: Plane, factors: [f64; 3]) -> Matrix {
    let [a, b, c] = factors;
    let linear = if a == b && b == c {
        [
            [a, 0.0, 0.0, 0.0],
            [0.0, b, 0.0, 0.0],
            [0.0, 0.0, c, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ]
    } else {
        mul(plane.to_world(factors), plane.to_local())
    };
    mul(
        translation(plane.origin),
        mul(linear, translation(sub([0.0; 3], plane.origin))),
    )
}

/// The matrix that carries the section from `base` to each of `frames`.
///
/// `widths` is empty for a one-rail sweep. For two rails it holds each
/// station's rail-to-rail span over the section's own: the section grows by it
/// in every direction, or only along the span when `maintain_height` is set.
pub fn station_transforms(
    base: &[f64],
    frames: &[f64],
    widths: &[f64],
    maintain_height: bool,
) -> Option<Vec<f64>> {
    let count = frames.len() / FRAME_STRIDE;
    if !frames.len().is_multiple_of(FRAME_STRIDE) || !(widths.is_empty() || widths.len() == count) {
        return None;
    }
    let base = Plane::from_frame(base)?;
    let mut out = Vec::with_capacity(count * XFORM_STRIDE);
    for (i, frame) in frames.chunks_exact(FRAME_STRIDE).enumerate() {
        let mut xform = plane_to_plane(base, Plane::from_frame(frame)?);
        if let Some(&w) = widths.get(i) {
            let factors = if maintain_height {
                [w, 1.0, 1.0]
            } else {
                [w; 3]
            };
            xform = mul(xform, scale_in_plane(base, factors));
        }
        out.extend(xform.into_iter().flatten());
    }
    out.iter().all(|v| v.is_finite()).then_some(out)
}

/// The matrix that carries a circle about the origin of the world XY plane to
/// the rail's start `point`, perpendicular to the rail's `tangent` there.
pub fn pipe_circle_transform(
    radius: f64,
    point: [f64; 3],
    tangent: [f64; 3],
) -> Result<Vec<f64>, i32> {
    check_radius(radius)?;
    let z = unit(tangent).ok_or(ERR_PIPE_START)?;
    let x = any_perp(z).ok_or(ERR_PIPE_START)?;
    let y = unit(cross(z, x)).ok_or(ERR_PIPE_START)?;
    let target = Plane::new(point, x, y).ok_or(ERR_INPUT)?;
    Ok(plane_to_plane(WORLD_XY, target)
        .into_iter()
        .flatten()
        .collect())
}

/// The construction and, for [`ROUTE_EXACT_BINORMAL`], the binormal of a
/// one-rail sweep along a rail the host reports as planar.
fn rail_route(
    rail: &Nurbs<'_>,
    is_linear: bool,
    style: u32,
    up: Option<[f64; 3]>,
    tolerance: f64,
) -> Result<(u32, [f64; 3]), i32> {
    // A rail that cannot be stationed is refused here, not handed to the kernel.
    station_params_by_arclength(rail, default_stations(rail, is_linear), tolerance)
        .ok_or(ERR_INPUT)?;
    let normal = curve_rail_up(rail).ok_or(ERR_INPUT)?;
    Ok((planar_route(style, up, normal), normal))
}

unsafe fn name<'a>(ptr: *const u8, len: usize) -> Option<&'a str> {
    if len > MAX_NAME_BYTES {
        return None;
    }
    std::str::from_utf8(unsafe { crate::checked_slice(ptr, len) }?).ok()
}

/// Resolve a frame style name to its code.
///
/// # Safety
/// `text` must reference `text_len` initialized bytes and `out_style` one
/// writable aligned `u32` outside them.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_sweep_style_v1(
    text: *const u8,
    text_len: usize,
    out_style: *mut u32,
) -> i32 {
    let (Some(input), Some(output)) = (byte_range(text, text_len), byte_range(out_style, 1)) else {
        return ERR_NULL;
    };
    if has_any_overlap(&[output], &[input]) {
        return ERR_NULL;
    }
    match unsafe { name(text, text_len) }.and_then(frame_style) {
        Some(style) => {
            unsafe { ptr::write(out_style, style) };
            STATUS_OK
        }
        None => ERR_STYLE,
    }
}

/// Choose the construction of a one-rail sweep.
///
/// `sampled` is set when the caller asked for a station count, `planar` when
/// the host reports a planar rail. Writes a `ROUTE_*` code and the binormal
/// (zero unless the route is [`ROUTE_EXACT_BINORMAL`]). Outputs are untouched
/// on error.
///
/// # Safety
/// Every non-empty input span must reference initialized values; `out_route`
/// and the three doubles at `out_binormal` must be writable, aligned and
/// overlap nothing else.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_sweep1_route_v1(
    order: usize,
    knots: *const f64,
    knot_count: usize,
    cvs: *const f64,
    cv_count: usize,
    rational: u8,
    is_linear: u8,
    style: u32,
    has_up: u8,
    up_axis: *const f64,
    sampled: u8,
    planar: u8,
    tolerance: f64,
    out_route: *mut u32,
    out_binormal: *mut f64,
) -> i32 {
    if [rational, is_linear, has_up, sampled, planar]
        .iter()
        .any(|&flag| flag > 1)
    {
        return ERR_INPUT;
    }
    if style != STYLE_FREEFORM && style != STYLE_ROADLIKE {
        return ERR_STYLE;
    }
    if !tolerance.is_finite() || tolerance <= 0.0 || cv_count > 1 << 20 {
        return ERR_INPUT;
    }
    let up_len = usize::from(has_up) * 3;
    let (Some(r_knots), Some(r_cvs), Some(r_up), Some(r_route), Some(r_binormal)) = (
        byte_range(knots, knot_count),
        byte_range(cvs, cv_count * 4),
        byte_range(up_axis, up_len),
        byte_range(out_route.cast_const(), 1),
        byte_range(out_binormal.cast_const(), 3),
    ) else {
        return ERR_NULL;
    };
    if has_any_overlap(&[r_route, r_binormal], &[r_knots, r_cvs, r_up]) {
        return ERR_NULL;
    }
    let mut decided = (ROUTE_SAMPLED, [0.0; 3]);
    if sampled == 0 && planar == 1 {
        let (Some(knots), Some(cvs), Some(up)) = (
            unsafe { crate::checked_slice(knots, knot_count) },
            unsafe { crate::checked_slice(cvs, cv_count * 4) },
            unsafe { crate::checked_slice(up_axis, up_len) },
        ) else {
            return ERR_NULL;
        };
        let Some(rail) = parse_nurbs(order, knots, cvs, rational) else {
            return ERR_INPUT;
        };
        let up = up.first_chunk::<3>().copied();
        match rail_route(&rail, is_linear == 1, style, up, tolerance) {
            Ok(route) => decided = route,
            Err(code) => return code,
        }
    }
    let binormal = if decided.0 == ROUTE_EXACT_BINORMAL {
        decided.1
    } else {
        [0.0; 3]
    };
    unsafe {
        ptr::write(out_route, decided.0);
        ptr::copy_nonoverlapping(binormal.as_ptr(), out_binormal, 3);
    }
    STATUS_OK
}

/// Check a pipe's options and choose its construction: bit 0 of `out_plan` is
/// the exact route, bit 1 flat caps. `out_plan` is untouched on error.
///
/// # Safety
/// `style` and `cap` must reference their lengths of initialized bytes and
/// `out_plan` one writable aligned `u32` outside them.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_sweep_pipe_plan_v1(
    radius: f64,
    style: *const u8,
    style_len: usize,
    cap: *const u8,
    cap_len: usize,
    has_up: u8,
    has_stations: u8,
    out_plan: *mut u32,
) -> i32 {
    if has_up > 1 || has_stations > 1 {
        return ERR_INPUT;
    }
    let (Some(first), Some(second), Some(output)) = (
        byte_range(style, style_len),
        byte_range(cap, cap_len),
        byte_range(out_plan, 1),
    ) else {
        return ERR_NULL;
    };
    if has_any_overlap(&[output], &[first, second]) {
        return ERR_NULL;
    }
    let style = unsafe { name(style, style_len) }.unwrap_or("");
    let cap = unsafe { name(cap, cap_len) }.unwrap_or("");
    match pipe_plan(radius, style, cap, has_up == 1, has_stations == 1) {
        Ok((exact, flat)) => {
            unsafe { ptr::write(out_plan, u32::from(exact) | u32::from(flat) << 1) };
            STATUS_OK
        }
        Err(code) => code,
    }
}

/// Write the row-major matrix of a pipe's start circle (see
/// [`pipe_circle_transform`]). `out_xform` is untouched on error.
///
/// # Safety
/// `point` and `tangent` must each reference three initialized doubles and
/// `out_xform` sixteen writable aligned doubles outside them.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_sweep_pipe_circle_v1(
    radius: f64,
    point: *const f64,
    tangent: *const f64,
    out_xform: *mut f64,
) -> i32 {
    let (Some(r_point), Some(r_tangent), Some(r_out)) = (
        byte_range(point, 3),
        byte_range(tangent, 3),
        byte_range(out_xform.cast_const(), XFORM_STRIDE),
    ) else {
        return ERR_NULL;
    };
    if has_any_overlap(&[r_out], &[r_point, r_tangent]) {
        return ERR_NULL;
    }
    let (Some(p), Some(t)) = (unsafe { crate::checked_slice(point, 3) }, unsafe {
        crate::checked_slice(tangent, 3)
    }) else {
        return ERR_NULL;
    };
    match pipe_circle_transform(radius, [p[0], p[1], p[2]], [t[0], t[1], t[2]]) {
        Ok(xform) => {
            unsafe { ptr::copy_nonoverlapping(xform.as_ptr(), out_xform, XFORM_STRIDE) };
            STATUS_OK
        }
        Err(code) => code,
    }
}

/// Write one row-major matrix per station (see [`station_transforms`]).
///
/// `width_count` is zero for a one-rail sweep and `frame_count` for two rails;
/// `out_xforms` must hold exactly sixteen doubles per frame. It is untouched on
/// error.
///
/// # Safety
/// `base` must reference twelve initialized doubles, `frames` twelve per frame
/// and `widths` `width_count`; the output span must be writable, aligned and
/// overlap no input.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_sweep_transforms_v1(
    base: *const f64,
    frames: *const f64,
    frame_count: usize,
    widths: *const f64,
    width_count: usize,
    maintain_height: u8,
    out_xforms: *mut f64,
    out_len: usize,
) -> i32 {
    if maintain_height > 1
        || !(1..=MAX_STATIONS).contains(&frame_count)
        || width_count > MAX_STATIONS
        || out_len != frame_count * XFORM_STRIDE
    {
        return ERR_INPUT;
    }
    let (Some(r_base), Some(r_frames), Some(r_widths), Some(r_out)) = (
        byte_range(base, FRAME_STRIDE),
        byte_range(frames, frame_count * FRAME_STRIDE),
        byte_range(widths, width_count),
        byte_range(out_xforms.cast_const(), out_len),
    ) else {
        return ERR_NULL;
    };
    if has_any_overlap(&[r_out], &[r_base, r_frames, r_widths]) {
        return ERR_NULL;
    }
    let (Some(base), Some(frames), Some(widths)) = (
        unsafe { crate::checked_slice(base, FRAME_STRIDE) },
        unsafe { crate::checked_slice(frames, frame_count * FRAME_STRIDE) },
        unsafe { crate::checked_slice(widths, width_count) },
    ) else {
        return ERR_NULL;
    };
    let Some(out) = station_transforms(base, frames, widths, maintain_height == 1) else {
        return ERR_INPUT;
    };
    unsafe { ptr::copy_nonoverlapping(out.as_ptr(), out_xforms, out_len) };
    STATUS_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Origin, x and y as given; the unused stored z is left at zero.
    fn frame(origin: [f64; 3], x: [f64; 3], y: [f64; 3]) -> Vec<f64> {
        [origin, x, y, [0.0; 3]].concat()
    }

    #[test]
    fn styles_are_named_in_any_case_and_no_other_is_accepted() {
        assert_eq!(frame_style("Freeform"), Some(STYLE_FREEFORM));
        assert_eq!(frame_style("ROADLIKE"), Some(STYLE_ROADLIKE));
        for other in ["RoadlikeTop", "Developable", "", " freeform"] {
            assert_eq!(frame_style(other), None, "{other:?}");
        }
    }

    #[test]
    fn a_planar_rail_is_exact_unless_the_roadlike_up_leaves_its_normal() {
        let normal = [0.0, 0.0, 1.0];
        let road = |up| planar_route(STYLE_ROADLIKE, up, normal);
        assert_eq!(
            planar_route(STYLE_FREEFORM, Some([1.0, 0.0, 0.0]), normal),
            ROUTE_EXACT
        );
        assert_eq!(road(None), ROUTE_EXACT_BINORMAL);
        assert_eq!(road(Some([0.0, 0.0, -5.0])), ROUTE_EXACT_BINORMAL);
        // The cosine is 1 - t^2/2: 5e-11 and 5e-9 either side of the limit.
        assert_eq!(road(Some([1e-5, 0.0, 1.0])), ROUTE_EXACT_BINORMAL);
        assert_eq!(road(Some([1e-4, 0.0, 1.0])), ROUTE_SAMPLED);
        assert_eq!(road(Some([0.0, 1.0, 0.0])), ROUTE_SAMPLED);
        assert_eq!(road(Some([0.0; 3])), ROUTE_SAMPLED);
    }

    #[test]
    fn pipe_options_choose_route_and_caps_or_refuse() {
        let plan = |radius, cap| pipe_plan(radius, "Freeform", cap, false, false);
        assert_eq!(plan(2.0, "None"), Ok((true, false)));
        assert_eq!(plan(2.0, "FLAT"), Ok((true, true)));
        assert_eq!(plan(2.0, "Round"), Err(ERR_CAP_ROUND));
        assert_eq!(plan(2.0, "Spherical"), Err(ERR_CAP_UNKNOWN));
        for radius in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(plan(radius, "Flat"), Err(ERR_PIPE_RADIUS));
        }
        let sampled = Ok((false, true));
        assert_eq!(pipe_plan(2.0, "Roadlike", "Flat", false, false), sampled);
        assert_eq!(pipe_plan(2.0, "Freeform", "Flat", true, false), sampled);
        assert_eq!(pipe_plan(2.0, "Freeform", "Flat", false, true), sampled);
    }

    #[test]
    fn of_several_bad_pipe_options_the_radius_is_named_then_the_style_then_the_cap() {
        let plan = |radius, style, cap| pipe_plan(radius, style, cap, false, false);
        for cap in ["Round", "Dome"] {
            assert_eq!(plan(-1.0, "Sideways", cap), Err(ERR_PIPE_RADIUS));
            assert_eq!(plan(-1.0, "Freeform", cap), Err(ERR_PIPE_RADIUS));
            assert_eq!(plan(1.0, "Sideways", cap), Err(ERR_STYLE));
        }
        assert_eq!(plan(-1.0, "Sideways", "Flat"), Err(ERR_PIPE_RADIUS));
        assert_eq!(plan(1.0, "Freeform", "Dome"), Err(ERR_CAP_UNKNOWN));
    }

    #[test]
    fn a_pipe_starts_on_a_circle_across_the_rail() {
        // Rail along +Z: the axis least aligned with it is X, so the circle's
        // x is Z x X = Y and its y is Z x Y = -X.
        let xform = pipe_circle_transform(2.0, [1.0, 2.0, 3.0], [0.0, 0.0, 7.0]);
        #[rustfmt::skip]
        assert_eq!(xform.unwrap(), [
            0.0, -1.0, 0.0, 1.0,
            1.0,  0.0, 0.0, 2.0,
            0.0,  0.0, 1.0, 3.0,
            0.0,  0.0, 0.0, 1.0,
        ]);
        let refuse = |radius, tangent| pipe_circle_transform(radius, [0.0; 3], tangent);
        assert_eq!(refuse(2.0, [0.0; 3]), Err(ERR_PIPE_START));
        assert_eq!(refuse(-2.0, [0.0, 0.0, 1.0]), Err(ERR_PIPE_RADIUS));
    }

    #[test]
    fn stations_turn_move_and_widen_the_section() {
        // A quarter turn about Z taking (1, 2, 3) to (10, 0, 0).
        let base = frame([1.0, 2.0, 3.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
        let to = frame([10.0, 0.0, 0.0], [0.0, 1.0, 0.0], [-1.0, 0.0, 0.0]);
        let place = |widths: &[f64], keep| station_transforms(&base, &to, widths, keep);
        #[rustfmt::skip]
        assert_eq!(place(&[], false).unwrap(), [
            0.0, -1.0, 0.0, 12.0,
            1.0,  0.0, 0.0, -1.0,
            0.0,  0.0, 1.0, -3.0,
            0.0,  0.0, 0.0,  1.0,
        ]);
        #[rustfmt::skip]
        assert_eq!(place(&[2.0], false).unwrap(), [
            0.0, -2.0, 0.0, 14.0,
            2.0,  0.0, 0.0, -2.0,
            0.0,  0.0, 2.0, -6.0,
            0.0,  0.0, 0.0,  1.0,
        ]);
        #[rustfmt::skip]
        assert_eq!(place(&[2.0], true).unwrap(), [
            0.0, -1.0, 0.0, 12.0,
            2.0,  0.0, 0.0, -2.0,
            0.0,  0.0, 1.0, -3.0,
            0.0,  0.0, 0.0,  1.0,
        ]);
        assert_eq!(place(&[1.0, 2.0], false), None);
        let flat = frame([0.0; 3], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]);
        assert_eq!(station_transforms(&flat, &to, &[], false), None);
    }

    /// Captured from rhino3dm 8.35.0: `PlaneToPlane(a, b)` alone, then times
    /// `Scale(a.Origin, 1.7)`, then times `Scale(a, 1.7, 1, 1)`. The axes are
    /// neither unit nor square, so openNURBS' own squaring is covered too.
    #[test]
    #[allow(clippy::excessive_precision)]
    fn matrices_equal_the_host_constructors_bit_for_bit() {
        let a = frame([1.1, -2.3, 3.7], [0.6, 0.7, 0.2], [-0.3, 0.5, 0.9]);
        let b = frame([-4.2, 5.9, 0.3], [0.1, -0.8, 0.4], [0.9, 0.3, -0.2]);
        #[rustfmt::skip]
        let turned = [
            -0.43156890971386497, 0.2741120156440347, 0.8594247372795073, -6.274688091267646,
            -0.3547446343113364, -0.9275259223593564, 0.11769412805548778, 3.721441202510646,
            0.8294000968143794, -0.25408318761970416, 0.4975311177939608, -3.0375965738587922,
            0.0, 0.0, 0.0, 1.0,
        ];
        #[rustfmt::skip]
        let scaled = [
            -0.7336671465135705, 0.46599042659485895, 1.4610220533751623, -7.7269697551549985,
            -0.6030658783292718, -1.5767940680109058, 0.2000800176943292, 2.196450044268098,
            1.409980164584445, -0.4319414189534971, 0.8458029002497334, -5.373914175559946,
            0.0, 0.0, 0.0, 1.0,
        ];
        #[rustfmt::skip]
        let widened = [
            -0.38210234198023485, 0.33182301133326997, 0.8759135931907175, -6.257374792560876,
            -0.7504771761803776, -1.3892138878732379, -0.014216719234192654, 3.582934812856482,
            1.0272663677488998, -0.023239204862763457, 0.5634865414388008, -2.968343379031709,
            0.0, 0.0, 0.0, 1.0,
        ];
        assert_eq!(station_transforms(&a, &b, &[], false).unwrap(), turned);
        assert_eq!(station_transforms(&a, &b, &[1.7], false).unwrap(), scaled);
        assert_eq!(station_transforms(&a, &b, &[1.7], true).unwrap(), widened);
    }

    #[test]
    fn exports_answer_and_leave_outputs_alone_on_refusal() {
        // A quarter circle of radius 10 in the XY plane, counter-clockwise.
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let knots = [0.0, 0.0, 1.0, 1.0];
        let cvs = [
            10.0,
            0.0,
            0.0,
            1.0,
            10.0 * w,
            10.0 * w,
            0.0,
            w,
            0.0,
            10.0,
            0.0,
            1.0,
        ];
        let up = [0.0, 0.0, 2.0];
        let route = |style, sampled, planar, tolerance| {
            let (mut route, mut binormal) = (99, [7.0; 3]);
            let code = unsafe {
                narwhal_pure_core_sweep1_route_v1(
                    3,
                    knots.as_ptr(),
                    4,
                    cvs.as_ptr(),
                    3,
                    1,
                    0,
                    style,
                    1,
                    up.as_ptr(),
                    sampled,
                    planar,
                    tolerance,
                    &mut route,
                    binormal.as_mut_ptr(),
                )
            };
            (code, route, binormal)
        };
        let zero = [0.0; 3];
        assert_eq!(route(0, 0, 1, 1e-6), (STATUS_OK, ROUTE_EXACT, zero));
        assert_eq!(route(1, 1, 1, 1e-6), (STATUS_OK, ROUTE_SAMPLED, zero));
        assert_eq!(route(1, 0, 0, 1e-6), (STATUS_OK, ROUTE_SAMPLED, zero));
        assert_eq!(
            route(1, 0, 1, 1e-6),
            (STATUS_OK, ROUTE_EXACT_BINORMAL, [0.0, 0.0, 1.0])
        );
        assert_eq!(route(2, 0, 1, 1e-6), (ERR_STYLE, 99, [7.0; 3]));
        assert_eq!(route(1, 0, 1, 0.0), (ERR_INPUT, 99, [7.0; 3]));

        let mut style = 99;
        let mut named = |text: &[u8]| {
            let code =
                unsafe { narwhal_pure_core_sweep_style_v1(text.as_ptr(), text.len(), &mut style) };
            (code, style)
        };
        assert_eq!(named(b"\xff"), (ERR_STYLE, 99));
        assert_eq!(named(b"Roadlike"), (STATUS_OK, STYLE_ROADLIKE));

        let mut plan = 99;
        let mut pipe = |cap: &str, has_up| {
            let (text, len) = (cap.as_ptr(), cap.len());
            let code = unsafe {
                narwhal_pure_core_sweep_pipe_plan_v1(
                    1.0,
                    b"Freeform".as_ptr(),
                    8,
                    text,
                    len,
                    has_up,
                    0,
                    &mut plan,
                )
            };
            (code, plan)
        };
        assert_eq!(pipe("Round", 0), (ERR_CAP_ROUND, 99));
        assert_eq!(pipe("Flat", 0), (STATUS_OK, 3));
        assert_eq!(pipe("Flat", 1), (STATUS_OK, 2));
        assert_eq!(pipe("None", 0), (STATUS_OK, 1));

        let mut buffer = [5.0; 40];
        let out = buffer.as_mut_ptr();
        let inside = out.cast_const();
        let codes = unsafe {
            [
                narwhal_pure_core_sweep_pipe_circle_v1(1.0, inside, up.as_ptr(), out),
                narwhal_pure_core_sweep_pipe_circle_v1(1.0, ptr::null(), up.as_ptr(), out),
                narwhal_pure_core_sweep_transforms_v1(
                    inside,
                    inside,
                    1,
                    ptr::null(),
                    0,
                    0,
                    out,
                    16,
                ),
                narwhal_pure_core_sweep_transforms_v1(
                    up.as_ptr(),
                    up.as_ptr(),
                    1,
                    ptr::null(),
                    0,
                    0,
                    out,
                    15,
                ),
            ]
        };
        assert_eq!(codes, [ERR_NULL, ERR_NULL, ERR_NULL, ERR_INPUT]);
        assert_eq!(buffer, [5.0; 40]);
    }
}
