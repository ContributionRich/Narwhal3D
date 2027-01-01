//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Sweep1 and Sweep2 station parameterisation, rotation-minimising (Freeform)
//! and fixed-up (Roadlike) frames, and Sweep2 rail correspondence + scaling.
//!
//! Reuses `arclength::station_params_by_arclength` (Gauss-Legendre span
//! integration + bisection-guarded Newton) and `nearest::Nurbs` evaluation.
//! Pure math only: never owns document geometry; callers orient cross-section
//! curves with `bridge.transform_geometry` and skin them with the existing loft.
use crate::detmath::DetMath;

use std::mem::{align_of, size_of};
use std::ptr;

use crate::arclength::station_params_by_arclength;
use crate::nearest::Nurbs;

/// Maximum automatic station count: never flood the loft, however curved the rail.
pub const SWEEP_MAX_STATIONS: usize = 96;
/// Approximate turning angle per automatic station in degrees.
pub const SWEEP_STATION_ANGLE_DEG: f64 = 5.0;
const DEFAULT_PROBE_COUNT: usize = 64;
const MAX_EXPLICIT_STATIONS: usize = 4096;
const MAX_CVS: usize = 1 << 20;
const CV_STRIDE: usize = 4;
/// Doubles per serialized orthonormal frame: `[origin(3), x(3), y(3), z(3)]`.
pub const FRAME_STRIDE: usize = 12;

pub const STYLE_FREEFORM: u32 = 0;
pub const STYLE_ROADLIKE: u32 = 1;

pub const STATUS_OK: i32 = 0;
pub const STATUS_SHORT: i32 = 1;
pub const ERR_NULL: i32 = -1;
pub const ERR_INPUT: i32 = -2;
pub const ERR_STYLE: i32 = -4;
pub const ERR_DEGENERATE_TANGENT: i32 = -5;
pub const ERR_DEGENERATE_UP: i32 = -6;
pub const ERR_PARALLEL_UP: i32 = -7;
pub const ERR_COINCIDENT_SECTION: i32 = -8;
pub const ERR_RAILS_MEET: i32 = -9;

/// An orthonormal station frame `(origin, x, y, z)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub origin: [f64; 3],
    pub x: [f64; 3],
    pub y: [f64; 3],
    pub z: [f64; 3],
}

impl Frame {
    fn to_array(self) -> [f64; FRAME_STRIDE] {
        [
            self.origin[0],
            self.origin[1],
            self.origin[2],
            self.x[0],
            self.x[1],
            self.x[2],
            self.y[0],
            self.y[1],
            self.y[2],
            self.z[0],
            self.z[1],
            self.z[2],
        ]
    }
}

/// Output of `sweep2_frames`.
#[derive(Clone, Debug)]
pub struct Sweep2Result {
    pub base_frame: Frame,
    pub frames: Vec<Frame>,
    pub scales: Vec<f64>,
}

#[inline]
pub(crate) fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
pub(crate) fn scale(a: [f64; 3], s: f64) -> [f64; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}

#[inline]
pub(crate) fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
pub(crate) fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn norm(a: [f64; 3]) -> f64 {
    dot(a, a).sqrt()
}

#[inline]
pub(crate) fn unit(a: [f64; 3]) -> Option<[f64; 3]> {
    let n = norm(a);
    if !n.is_finite() || n < 1e-15 {
        return None;
    }
    let out = [a[0] / n, a[1] / n, a[2] / n];
    out.iter().all(|v| v.is_finite()).then_some(out)
}

#[inline]
pub(crate) fn finite3(p: [f64; 3]) -> bool {
    p[0].is_finite() && p[1].is_finite() && p[2].is_finite()
}

fn unit_tangent(curve: &Nurbs<'_>, t: f64) -> Option<[f64; 3]> {
    let [_, v] = curve.point_and_tangent(t);
    if !finite3(v) {
        return None;
    }
    unit(v)
}

fn eval_point(curve: &Nurbs<'_>, t: f64) -> Option<[f64; 3]> {
    let p = curve.point(t);
    finite3(p).then_some(p)
}

/// A unit vector perpendicular to `z`, chosen from the world axis least aligned
/// with `z` (preserving X -> Y -> Z tie-breaking).
pub fn any_perp(z: [f64; 3]) -> Option<[f64; 3]> {
    let ax = if z[0].abs() <= z[1].abs() && z[0].abs() <= z[2].abs() {
        [1.0, 0.0, 0.0]
    } else if z[1].abs() <= z[2].abs() {
        [0.0, 1.0, 0.0]
    } else {
        [0.0, 0.0, 1.0]
    };
    unit(cross(z, ax))
}

/// Default Roadlike up-axis: the rail's plane normal when the sampled points
/// are planar, otherwise world Z `[0, 0, 1]`.
pub fn rail_up(points: &[[f64; 3]]) -> [f64; 3] {
    let n = points.len();
    if n < 3 {
        return [0.0, 0.0, 1.0];
    }
    let (mut nx, mut ny, mut nz) = (0.0, 0.0, 0.0);
    let (mut cx, mut cy, mut cz) = (0.0, 0.0, 0.0);
    let (mut min_p, mut max_p) = (points[0], points[0]);
    for i in 0..n {
        let [x0, y0, z0] = points[i];
        let [x1, y1, z1] = points[(i + 1) % n];
        nx += (y0 - y1) * (z0 + z1);
        ny += (z0 - z1) * (x0 + x1);
        nz += (x0 - x1) * (y0 + y1);
        cx += x0;
        cy += y0;
        cz += z0;
        for axis in 0..3 {
            if points[i][axis] < min_p[axis] {
                min_p[axis] = points[i][axis];
            }
            if points[i][axis] > max_p[axis] {
                max_p[axis] = points[i][axis];
            }
        }
    }
    let Some(up) = unit([nx, ny, nz]) else {
        return [0.0, 0.0, 1.0];
    };
    let inv_n = 1.0 / (n as f64);
    let centroid = [cx * inv_n, cy * inv_n, cz * inv_n];
    let span = (max_p[0] - min_p[0])
        .max(max_p[1] - min_p[1])
        .max(max_p[2] - min_p[2]);
    let planar_tol = (1e-6 * span).max(1e-6);
    for &p in points {
        let dev = dot(sub(p, centroid), up).abs();
        if dev > planar_tol {
            return [0.0, 0.0, 1.0];
        }
    }
    up
}

/// Default Roadlike up-axis sampled directly along `curve`, independent of
/// requested station count (so `stations == 2` on a planar curve still finds
/// the rail's plane normal).
pub(crate) fn curve_rail_up(curve: &Nurbs<'_>) -> Option<[f64; 3]> {
    let (t0, t1) = curve.domain();
    let mut pts = Vec::with_capacity(DEFAULT_PROBE_COUNT + 1);
    for i in 0..=DEFAULT_PROBE_COUNT {
        let t = t0 + (t1 - t0) * (i as f64) / (DEFAULT_PROBE_COUNT as f64);
        pts.push(eval_point(curve, t)?);
    }
    Some(rail_up(&pts))
}

/// Automatic station count sized from total turning along `curve`.
pub fn default_stations(curve: &Nurbs<'_>, is_linear: bool) -> usize {
    if is_linear {
        return 2;
    }
    let (t0, t1) = curve.domain();
    let mut prev: Option<[f64; 3]> = None;
    let mut turning = 0.0;
    for i in 0..=DEFAULT_PROBE_COUNT {
        let t = t0 + (t1 - t0) * (i as f64) / (DEFAULT_PROBE_COUNT as f64);
        let Some(z) = unit_tangent(curve, t) else {
            continue;
        };
        if let Some(p) = prev {
            let c = dot(p, z).clamp(-1.0, 1.0);
            turning += c.dacos().to_degrees();
        }
        prev = Some(z);
    }
    let n = (turning / SWEEP_STATION_ANGLE_DEG).ceil() as usize + 1;
    n.clamp(2, SWEEP_MAX_STATIONS)
}

/// Roadlike frames: fixed `up` axis with `x = unit(z x up)`, `y = unit(x x z)`.
pub fn roadlike_frames(curve: &Nurbs<'_>, params: &[f64], up: [f64; 3]) -> Result<Vec<Frame>, i32> {
    let axis = unit(up).ok_or(ERR_DEGENERATE_UP)?;
    let mut frames = Vec::with_capacity(params.len());
    for &t in params {
        let z = unit_tangent(curve, t).ok_or(ERR_DEGENERATE_TANGENT)?;
        let x = unit(cross(z, axis)).ok_or(ERR_PARALLEL_UP)?;
        let y = unit(cross(x, z)).ok_or(ERR_PARALLEL_UP)?;
        let origin = eval_point(curve, t).ok_or(ERR_INPUT)?;
        frames.push(Frame { origin, x, y, z });
    }
    Ok(frames)
}

/// Rotation-minimising frames by the double-reflection method (Wang et al.).
pub fn freeform_frames(curve: &Nurbs<'_>, params: &[f64]) -> Result<Vec<Frame>, i32> {
    if params.is_empty() {
        return Err(ERR_INPUT);
    }
    let z0 = unit_tangent(curve, params[0]).ok_or(ERR_DEGENERATE_TANGENT)?;
    let x0 = any_perp(z0).ok_or(ERR_DEGENERATE_TANGENT)?;
    let y0 = unit(cross(z0, x0)).ok_or(ERR_DEGENERATE_TANGENT)?;
    let p0 = eval_point(curve, params[0]).ok_or(ERR_INPUT)?;
    let mut frames = Vec::with_capacity(params.len());
    frames.push(Frame {
        origin: p0,
        x: x0,
        y: y0,
        z: z0,
    });
    for &t in &params[1..] {
        let prev = frames[frames.len() - 1];
        let p_i = eval_point(curve, t).ok_or(ERR_INPUT)?;
        let z_i = unit_tangent(curve, t).unwrap_or(prev.z);
        let v1 = sub(p_i, prev.origin);
        let c1 = dot(v1, v1);
        let x_raw = if c1 < 1e-18 {
            sub(prev.x, scale(z_i, dot(prev.x, z_i)))
        } else {
            let r_l = sub(prev.x, scale(v1, (2.0 / c1) * dot(v1, prev.x)));
            let t_l = sub(prev.z, scale(v1, (2.0 / c1) * dot(v1, prev.z)));
            let v2 = sub(z_i, t_l);
            let c2 = dot(v2, v2);
            if c2 < 1e-18 {
                r_l
            } else {
                sub(r_l, scale(v2, (2.0 / c2) * dot(v2, r_l)))
            }
        };
        let x_i = unit(x_raw)
            .or_else(|| any_perp(z_i))
            .ok_or(ERR_DEGENERATE_TANGENT)?;
        let y_i = unit(cross(z_i, x_i)).ok_or(ERR_DEGENERATE_TANGENT)?;
        frames.push(Frame {
            origin: p_i,
            x: x_i,
            y: y_i,
            z: z_i,
        });
    }
    Ok(frames)
}

/// Project `up` perpendicular to `direction` (minimal twist), falling back to
/// `any_perp(direction)` if `up` is parallel to `direction`.
pub fn transport_up(up: [f64; 3], direction: [f64; 3]) -> [f64; 3] {
    let Some(d) = unit(direction) else {
        return [0.0, 0.0, 1.0];
    };
    let perp = sub(up, scale(d, dot(up, d)));
    unit(perp)
        .or_else(|| any_perp(d))
        .unwrap_or([0.0, 0.0, 1.0])
}

/// Sweep1 station parameters and frames for a NURBS rail.
pub fn compute_sweep1(
    curve: &Nurbs<'_>,
    is_linear: bool,
    style: u32,
    explicit_up: Option<[f64; 3]>,
    requested_stations: usize,
    tolerance: f64,
) -> Result<(Vec<f64>, Vec<Frame>), i32> {
    if style != STYLE_FREEFORM && style != STYLE_ROADLIKE {
        return Err(ERR_STYLE);
    }
    if requested_stations > MAX_EXPLICIT_STATIONS {
        return Err(ERR_INPUT);
    }
    let n = if requested_stations == 0 {
        default_stations(curve, is_linear)
    } else {
        requested_stations.max(2)
    };
    let params = station_params_by_arclength(curve, n, tolerance).ok_or(ERR_INPUT)?;
    let frames = if style == STYLE_ROADLIKE {
        let up = match explicit_up {
            Some(u) => u,
            None => curve_rail_up(curve).ok_or(ERR_INPUT)?,
        };
        roadlike_frames(curve, &params, up)?
    } else {
        freeform_frames(curve, &params)?
    };
    Ok((params, frames))
}

/// Sweep2 base frame, station frames, and uniform scale factors.
#[allow(clippy::too_many_arguments)]
pub fn compute_sweep2(
    rail_a: &Nurbs<'_>,
    is_linear_a: bool,
    rail_b: &Nurbs<'_>,
    is_linear_b: bool,
    section_start: [f64; 3],
    section_end: [f64; 3],
    requested_stations: usize,
    tolerance: f64,
) -> Result<Sweep2Result, i32> {
    sweep2_stations(
        [(rail_a, is_linear_a), (rail_b, is_linear_b)],
        [section_start, section_end],
        requested_stations,
        tolerance,
        false,
    )
}

/// [`compute_sweep2`] for two rails that end in one point (Sweep2 `Point`, #55): the last
/// station, where the section has no width left, is left out.
pub fn compute_sweep2_to_point(
    rails: [(&Nurbs<'_>, bool); 2],
    section: [[f64; 3]; 2],
    requested_stations: usize,
    tolerance: f64,
) -> Result<Sweep2Result, i32> {
    sweep2_stations(rails, section, requested_stations, tolerance, true)
}

fn sweep2_stations(
    [(rail_a, is_linear_a), (rail_b, is_linear_b)]: [(&Nurbs<'_>, bool); 2],
    [section_start, section_end]: [[f64; 3]; 2],
    requested_stations: usize,
    tolerance: f64,
    to_point: bool,
) -> Result<Sweep2Result, i32> {
    if requested_stations > MAX_EXPLICIT_STATIONS
        || !finite3(section_start)
        || !finite3(section_end)
    {
        return Err(ERR_INPUT);
    }
    let base_span = sub(section_end, section_start);
    let base_len = norm(base_span);
    if !base_len.is_finite() || base_len < 1e-9 {
        return Err(ERR_COINCIDENT_SECTION);
    }
    let dir_base = unit(base_span).ok_or(ERR_COINCIDENT_SECTION)?;
    let up_base = any_perp(dir_base).ok_or(ERR_COINCIDENT_SECTION)?;
    let z_base = unit(cross(dir_base, up_base)).ok_or(ERR_COINCIDENT_SECTION)?;
    let base_frame = Frame {
        origin: section_start,
        x: dir_base,
        y: up_base,
        z: z_base,
    };

    let n = if requested_stations == 0 {
        default_stations(rail_a, is_linear_a).max(default_stations(rail_b, is_linear_b))
    } else {
        requested_stations.max(2)
    };
    let params_a = station_params_by_arclength(rail_a, n, tolerance).ok_or(ERR_INPUT)?;
    let params_b = station_params_by_arclength(rail_b, n, tolerance).ok_or(ERR_INPUT)?;

    let mut frames = Vec::with_capacity(n);
    let mut scales = Vec::with_capacity(n);
    for i in 0..n - usize::from(to_point) {
        let a = eval_point(rail_a, params_a[i]).ok_or(ERR_INPUT)?;
        let b = eval_point(rail_b, params_b[i]).ok_or(ERR_INPUT)?;
        let span = sub(b, a);
        let length = norm(span);
        if !length.is_finite() || length < 1e-9 {
            return Err(ERR_RAILS_MEET);
        }
        let dir_i = unit(span).ok_or(ERR_RAILS_MEET)?;
        let up_i = transport_up(up_base, dir_i);
        let z_i = unit(cross(dir_i, up_i)).ok_or(ERR_RAILS_MEET)?;
        frames.push(Frame {
            origin: a,
            x: dir_i,
            y: up_i,
            z: z_i,
        });
        scales.push(length / base_len);
    }

    Ok(Sweep2Result {
        base_frame,
        frames,
        scales,
    })
}

// ---------------------------------------------------------------------------
// FFI pointer, span, and pairwise overlap validation (no &mut [T] over uninit)
// ---------------------------------------------------------------------------

pub(crate) fn byte_range<T>(ptr: *const T, len: usize) -> Option<(usize, usize)> {
    if len == 0 {
        return Some((0, 0));
    }
    if ptr.is_null() || !(ptr as usize).is_multiple_of(align_of::<T>()) {
        return None;
    }
    let bytes = len.checked_mul(size_of::<T>())?;
    if bytes > isize::MAX as usize {
        return None;
    }
    let start = ptr as usize;
    let end = start.checked_add(bytes)?;
    Some((start, end))
}

#[inline]
fn ranges_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    if a.0 == a.1 || b.0 == b.1 {
        return false;
    }
    a.0 < b.1 && b.0 < a.1
}

pub(crate) fn has_any_overlap(outputs: &[(usize, usize)], inputs: &[(usize, usize)]) -> bool {
    for i in 0..outputs.len() {
        for j in (i + 1)..outputs.len() {
            if ranges_overlap(outputs[i], outputs[j]) {
                return true;
            }
        }
        for &inp in inputs {
            if ranges_overlap(outputs[i], inp) {
                return true;
            }
        }
    }
    false
}

pub(crate) fn parse_nurbs<'a>(
    order: usize,
    knots: &'a [f64],
    cvs: &'a [f64],
    rational: u8,
) -> Option<Nurbs<'a>> {
    if rational > 1 {
        return None;
    }
    if !knots.iter().all(|v| v.is_finite()) || !cvs.iter().all(|v| v.is_finite()) {
        return None;
    }
    Nurbs::new(order, knots, cvs, rational == 1)
}

/// Compute station parameters and default Roadlike rail up-axis for a NURBS rail.
///
/// Writes `out_station_count` on both [`STATUS_OK`] and [`STATUS_SHORT`].
/// Never reads/writes overlapping or invalid buffers, and never constructs
/// `&mut [T]` over uninitialized caller memory.
///
/// # Safety
/// Every non-empty input span must reference initialized `f64` values; every
/// non-empty output span must reference writable memory of the stated capacity
/// and must not overlap any input or other output buffer.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_sweep_rail_stations_v1(
    order: usize,
    knots: *const f64,
    knot_count: usize,
    cvs: *const f64,
    cv_count: usize,
    rational: u8,
    is_linear: u8,
    requested_stations: usize,
    tolerance: f64,
    out_params: *mut f64,
    out_params_cap: usize,
    out_rail_up: *mut f64,
    out_rail_up_cap: usize,
    out_station_count: *mut usize,
) -> i32 {
    if cv_count > MAX_CVS || rational > 1 || is_linear > 1 {
        return ERR_INPUT;
    }
    let Some(cv_doubles) = cv_count.checked_mul(CV_STRIDE) else {
        return ERR_NULL;
    };
    let (Some(r_knots), Some(r_cvs), Some(r_out_p), Some(r_out_up), Some(r_out_n)) = (
        byte_range(knots, knot_count),
        byte_range(cvs, cv_doubles),
        byte_range(out_params.cast_const(), out_params_cap),
        byte_range(out_rail_up.cast_const(), out_rail_up_cap),
        byte_range(out_station_count.cast_const(), 1),
    ) else {
        return ERR_NULL;
    };
    if has_any_overlap(&[r_out_p, r_out_up, r_out_n], &[r_knots, r_cvs]) {
        return ERR_NULL;
    }
    if requested_stations > MAX_EXPLICIT_STATIONS || !tolerance.is_finite() || tolerance <= 0.0 {
        return ERR_INPUT;
    }
    let (Some(k_slice), Some(c_slice)) =
        (unsafe { crate::checked_slice(knots, knot_count) }, unsafe {
            crate::checked_slice(cvs, cv_doubles)
        })
    else {
        return ERR_NULL;
    };
    let Some(curve) = parse_nurbs(order, k_slice, c_slice, rational) else {
        return ERR_INPUT;
    };
    let n = if requested_stations == 0 {
        default_stations(&curve, is_linear == 1)
    } else {
        requested_stations.max(2)
    };
    let Some(params) = station_params_by_arclength(&curve, n, tolerance) else {
        return ERR_INPUT;
    };
    let Some(up) = curve_rail_up(&curve) else {
        return ERR_INPUT;
    };

    if out_params_cap < n || out_rail_up_cap < 3 {
        unsafe {
            ptr::write(out_station_count, n);
        }
        return STATUS_SHORT;
    }
    unsafe {
        ptr::copy_nonoverlapping(params.as_ptr(), out_params, n);
        ptr::copy_nonoverlapping(up.as_ptr(), out_rail_up, 3);
        ptr::write(out_station_count, n);
    }
    STATUS_OK
}

/// Compute Sweep1 station parameters and orthonormal frames for a NURBS rail.
///
/// `style`: `0` = Freeform (double-reflection RMF), `1` = Roadlike.
/// Writes `out_station_count` on both [`STATUS_OK`] and [`STATUS_SHORT`].
///
/// # Safety
/// Every non-empty input span must reference initialized `f64` values; every
/// non-empty output span must reference writable memory of the stated capacity
/// and must not overlap any input or other output buffer.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_sweep1_frames_v1(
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
    requested_stations: usize,
    tolerance: f64,
    out_frames: *mut f64,
    out_frames_cap: usize,
    out_params: *mut f64,
    out_params_cap: usize,
    out_station_count: *mut usize,
) -> i32 {
    if cv_count > MAX_CVS || rational > 1 || is_linear > 1 || has_up > 1 {
        return ERR_INPUT;
    }
    let Some(cv_doubles) = cv_count.checked_mul(CV_STRIDE) else {
        return ERR_NULL;
    };
    let up_len = if has_up == 1 { 3 } else { 0 };
    let (Some(r_knots), Some(r_cvs), Some(r_up), Some(r_out_f), Some(r_out_p), Some(r_out_n)) = (
        byte_range(knots, knot_count),
        byte_range(cvs, cv_doubles),
        byte_range(up_axis, up_len),
        byte_range(out_frames.cast_const(), out_frames_cap),
        byte_range(out_params.cast_const(), out_params_cap),
        byte_range(out_station_count.cast_const(), 1),
    ) else {
        return ERR_NULL;
    };
    if has_any_overlap(&[r_out_f, r_out_p, r_out_n], &[r_knots, r_cvs, r_up]) {
        return ERR_NULL;
    }
    if style != STYLE_FREEFORM && style != STYLE_ROADLIKE {
        return ERR_STYLE;
    }
    if !tolerance.is_finite() || tolerance <= 0.0 {
        return ERR_INPUT;
    }
    let (Some(k_slice), Some(c_slice), Some(u_slice)) = (
        unsafe { crate::checked_slice(knots, knot_count) },
        unsafe { crate::checked_slice(cvs, cv_doubles) },
        unsafe { crate::checked_slice(up_axis, up_len) },
    ) else {
        return ERR_NULL;
    };
    let explicit_up = if has_up == 1 {
        let u = [u_slice[0], u_slice[1], u_slice[2]];
        if !finite3(u) {
            return ERR_INPUT;
        }
        Some(u)
    } else {
        None
    };
    let Some(curve) = parse_nurbs(order, k_slice, c_slice, rational) else {
        return ERR_INPUT;
    };
    let (params, frames) = match compute_sweep1(
        &curve,
        is_linear == 1,
        style,
        explicit_up,
        requested_stations,
        tolerance,
    ) {
        Ok(res) => res,
        Err(code) => return code,
    };

    let n = frames.len();
    let Some(needed_frame_doubles) = n.checked_mul(FRAME_STRIDE) else {
        return ERR_INPUT;
    };
    if out_frames_cap < needed_frame_doubles || out_params_cap < n {
        unsafe {
            ptr::write(out_station_count, n);
        }
        return STATUS_SHORT;
    }
    let mut flat = Vec::with_capacity(needed_frame_doubles);
    for fr in frames {
        flat.extend_from_slice(&fr.to_array());
    }
    unsafe {
        ptr::copy_nonoverlapping(flat.as_ptr(), out_frames, flat.len());
        ptr::copy_nonoverlapping(params.as_ptr(), out_params, n);
        ptr::write(out_station_count, n);
    }
    STATUS_OK
}

/// Compute Sweep2 base frame, station frames, and uniform scale factors.
///
/// Writes `out_station_count` on both [`STATUS_OK`] and [`STATUS_SHORT`].
///
/// # Safety
/// Every non-empty input span must reference initialized `f64` values; every
/// non-empty output span must reference writable memory of the stated capacity
/// and must not overlap any input or other output buffer.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_sweep2_frames_v1(
    order_a: usize,
    knots_a: *const f64,
    knot_count_a: usize,
    cvs_a: *const f64,
    cv_count_a: usize,
    rational_a: u8,
    is_linear_a: u8,
    order_b: usize,
    knots_b: *const f64,
    knot_count_b: usize,
    cvs_b: *const f64,
    cv_count_b: usize,
    rational_b: u8,
    is_linear_b: u8,
    section_start: *const f64,
    section_end: *const f64,
    requested_stations: usize,
    tolerance: f64,
    out_base_frame: *mut f64,
    out_base_frame_cap: usize,
    out_frames: *mut f64,
    out_frames_cap: usize,
    out_scales: *mut f64,
    out_scales_cap: usize,
    out_station_count: *mut usize,
) -> i32 {
    if cv_count_a > MAX_CVS
        || cv_count_b > MAX_CVS
        || rational_a > 1
        || rational_b > 1
        || is_linear_a > 1
        || is_linear_b > 1
    {
        return ERR_INPUT;
    }
    let (Some(cv_a_doubles), Some(cv_b_doubles)) = (
        cv_count_a.checked_mul(CV_STRIDE),
        cv_count_b.checked_mul(CV_STRIDE),
    ) else {
        return ERR_NULL;
    };
    let (
        Some(r_ka),
        Some(r_ca),
        Some(r_kb),
        Some(r_cb),
        Some(r_s0),
        Some(r_s1),
        Some(r_out_base),
        Some(r_out_f),
        Some(r_out_sc),
        Some(r_out_n),
    ) = (
        byte_range(knots_a, knot_count_a),
        byte_range(cvs_a, cv_a_doubles),
        byte_range(knots_b, knot_count_b),
        byte_range(cvs_b, cv_b_doubles),
        byte_range(section_start, 3),
        byte_range(section_end, 3),
        byte_range(out_base_frame.cast_const(), out_base_frame_cap),
        byte_range(out_frames.cast_const(), out_frames_cap),
        byte_range(out_scales.cast_const(), out_scales_cap),
        byte_range(out_station_count.cast_const(), 1),
    )
    else {
        return ERR_NULL;
    };
    if has_any_overlap(
        &[r_out_base, r_out_f, r_out_sc, r_out_n],
        &[r_ka, r_ca, r_kb, r_cb, r_s0, r_s1],
    ) {
        return ERR_NULL;
    }
    if !tolerance.is_finite() || tolerance <= 0.0 {
        return ERR_INPUT;
    }
    let (Some(ka), Some(ca), Some(kb), Some(cb), Some(s0), Some(s1)) = (
        unsafe { crate::checked_slice(knots_a, knot_count_a) },
        unsafe { crate::checked_slice(cvs_a, cv_a_doubles) },
        unsafe { crate::checked_slice(knots_b, knot_count_b) },
        unsafe { crate::checked_slice(cvs_b, cv_b_doubles) },
        unsafe { crate::checked_slice(section_start, 3) },
        unsafe { crate::checked_slice(section_end, 3) },
    ) else {
        return ERR_NULL;
    };
    let (Some(rail_a), Some(rail_b)) = (
        parse_nurbs(order_a, ka, ca, rational_a),
        parse_nurbs(order_b, kb, cb, rational_b),
    ) else {
        return ERR_INPUT;
    };
    let res = match compute_sweep2(
        &rail_a,
        is_linear_a == 1,
        &rail_b,
        is_linear_b == 1,
        [s0[0], s0[1], s0[2]],
        [s1[0], s1[1], s1[2]],
        requested_stations,
        tolerance,
    ) {
        Ok(r) => r,
        Err(code) => return code,
    };

    let n = res.frames.len();
    let Some(needed_frame_doubles) = n.checked_mul(FRAME_STRIDE) else {
        return ERR_INPUT;
    };
    if out_base_frame_cap < FRAME_STRIDE
        || out_frames_cap < needed_frame_doubles
        || out_scales_cap < n
    {
        unsafe {
            ptr::write(out_station_count, n);
        }
        return STATUS_SHORT;
    }
    let base_arr = res.base_frame.to_array();
    let mut flat = Vec::with_capacity(needed_frame_doubles);
    for fr in res.frames {
        flat.extend_from_slice(&fr.to_array());
    }
    unsafe {
        ptr::copy_nonoverlapping(base_arr.as_ptr(), out_base_frame, FRAME_STRIDE);
        ptr::copy_nonoverlapping(flat.as_ptr(), out_frames, flat.len());
        ptr::copy_nonoverlapping(res.scales.as_ptr(), out_scales, n);
        ptr::write(out_station_count, n);
    }
    STATUS_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    /// Exact degree-2 rational quarter circle of radius `r` in XY plane from (r,0,0) to (0,r,0).
    fn quarter_circle_xy(r: f64) -> (usize, Vec<f64>, Vec<f64>, bool) {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let knots = vec![0.0, 0.0, 1.0, 1.0];
        let cvs = vec![
            r,
            0.0,
            0.0,
            1.0, // P0
            r * w,
            r * w,
            0.0,
            w, // P1 (homogeneous)
            0.0,
            r,
            0.0,
            1.0, // P2
        ];
        (3, knots, cvs, true)
    }

    #[test]
    fn maybe_uninit_sweep1_short_ok_and_overlap() {
        let (order, knots, cvs, rational) = quarter_circle_xy(10.0);
        let mut count = MaybeUninit::<usize>::uninit();
        let mut short_frames = [MaybeUninit::<f64>::uninit(); 12];
        let mut short_params = [MaybeUninit::<f64>::uninit(); 1];
        let rc = unsafe {
            narwhal_pure_core_sweep1_frames_v1(
                order,
                knots.as_ptr(),
                knots.len(),
                cvs.as_ptr(),
                cvs.len() / 4,
                u8::from(rational),
                0,
                STYLE_FREEFORM,
                0,
                ptr::null(),
                5,
                1e-9,
                short_frames.as_mut_ptr().cast(),
                short_frames.len(),
                short_params.as_mut_ptr().cast(),
                short_params.len(),
                count.as_mut_ptr(),
            )
        };
        assert_eq!(rc, STATUS_SHORT);
        let needed = unsafe { count.assume_init() };
        assert_eq!(needed, 5);

        let mut frames = vec![MaybeUninit::<f64>::uninit(); needed * FRAME_STRIDE];
        let mut params = vec![MaybeUninit::<f64>::uninit(); needed];
        let mut count_ok = MaybeUninit::<usize>::uninit();
        let rc_ok = unsafe {
            narwhal_pure_core_sweep1_frames_v1(
                order,
                knots.as_ptr(),
                knots.len(),
                cvs.as_ptr(),
                cvs.len() / 4,
                u8::from(rational),
                0,
                STYLE_FREEFORM,
                0,
                ptr::null(),
                5,
                1e-9,
                frames.as_mut_ptr().cast(),
                frames.len(),
                params.as_mut_ptr().cast(),
                params.len(),
                count_ok.as_mut_ptr(),
            )
        };
        assert_eq!(rc_ok, STATUS_OK);
        assert_eq!(unsafe { count_ok.assume_init() }, 5);
        let params_init: Vec<f64> = params.iter().map(|v| unsafe { v.assume_init() }).collect();
        assert_eq!(params_init[0], 0.0);
        assert_eq!(params_init[4], 1.0);

        // Overlap rejection: out_params aliases out_frames; sentinels must stay untouched.
        let mut sentinel_buf = [777.0_f64; 60];
        let mut sentinel_count: usize = 0xDEAD_BEEF;
        let rc_overlap = unsafe {
            narwhal_pure_core_sweep1_frames_v1(
                order,
                knots.as_ptr(),
                knots.len(),
                cvs.as_ptr(),
                cvs.len() / 4,
                u8::from(rational),
                0,
                STYLE_FREEFORM,
                0,
                ptr::null(),
                5,
                1e-9,
                sentinel_buf.as_mut_ptr(),
                sentinel_buf.len(),
                sentinel_buf.as_mut_ptr(),
                5,
                &mut sentinel_count,
            )
        };
        assert_eq!(rc_overlap, ERR_NULL);
        assert_eq!(sentinel_count, 0xDEAD_BEEF);
        assert!(sentinel_buf.iter().all(|&v| v == 777.0));
    }
}
