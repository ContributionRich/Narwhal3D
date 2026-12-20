//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure bounding-box frame projection, union, and world-point arithmetic for
//! the `BoundingBox` command.
//!
//! All coordinates and frame axes cross the C ABI as explicit finite `f64`
//! values; no host callbacks occur inside numeric loops.
#[cfg(test)]
use crate::detmath::DetMath;

use crate::nearest::Nurbs;
use crate::{checked_slice, checked_slice_mut, raw_span_is_valid};
use std::mem::size_of;

const OK: i32 = 0;
const ERR_NULL: i32 = -1;
const ERR_INPUT: i32 = -2;
const ERR_SIZE: i32 = -3;
const ERR_EMPTY: i32 = -4;
const MAX_BOUNDS: usize = 10_000_000;
const MAX_CURVE_CVS: usize = 1 << 20;
const CV_STRIDE: usize = 4;
const CURVE_SAMPLES_PER_SPAN: usize = 32;
const CURVE_BISECT_ITERS: usize = 80;

pub(crate) fn ranges_overlap_mixed<A, B>(
    a: *const A,
    a_len: usize,
    b: *const B,
    b_len: usize,
) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let Some(a_bytes) = a_len.checked_mul(size_of::<A>()) else {
        return true;
    };
    let Some(b_bytes) = b_len.checked_mul(size_of::<B>()) else {
        return true;
    };
    let a0 = a as usize;
    let b0 = b as usize;
    let (Some(a1), Some(b1)) = (a0.checked_add(a_bytes), b0.checked_add(b_bytes)) else {
        return true;
    };
    a0 < b1 && b0 < a1
}

fn ranges_overlap<T>(a: *const T, a_len: usize, b: *const T, b_len: usize) -> bool {
    ranges_overlap_mixed(a, a_len, b, b_len)
}

#[inline]
fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn to_world(
    origin: [f64; 3],
    xaxis: [f64; 3],
    yaxis: [f64; 3],
    zaxis: [f64; 3],
    u: f64,
    v: f64,
    w: f64,
) -> [f64; 3] {
    [
        origin[0] + xaxis[0] * u + yaxis[0] * v + zaxis[0] * w,
        origin[1] + xaxis[1] * u + yaxis[1] * v + zaxis[1] * w,
        origin[2] + xaxis[2] * u + yaxis[2] * v + zaxis[2] * w,
    ]
}

#[inline]
fn all_finite(values: &[f64]) -> bool {
    values.iter().all(|v| v.is_finite())
}

#[derive(Clone, Copy, Debug)]
pub struct Frame {
    pub origin: [f64; 3],
    pub xaxis: [f64; 3],
    pub yaxis: [f64; 3],
    pub zaxis: [f64; 3],
}

pub(crate) fn decode_frame(frame: &[f64], has_zaxis: u32) -> Option<Frame> {
    if has_zaxis > 1 || !all_finite(frame) {
        return None;
    }
    let expected = if has_zaxis == 1 { 12 } else { 9 };
    if frame.len() != expected {
        return None;
    }
    let origin = [frame[0], frame[1], frame[2]];
    let xaxis = [frame[3], frame[4], frame[5]];
    let yaxis = [frame[6], frame[7], frame[8]];
    let zaxis = if has_zaxis == 1 {
        [frame[9], frame[10], frame[11]]
    } else {
        cross(xaxis, yaxis)
    };
    if !all_finite(&zaxis) {
        return None;
    }
    Some(Frame {
        origin,
        xaxis,
        yaxis,
        zaxis,
    })
}

/// Return the 8 corners of an axis-aligned box in `x -> y -> z` order as 24 `f64` values.
pub fn corners(min: [f64; 3], max: [f64; 3]) -> Option<[f64; 24]> {
    if !all_finite(&min) || !all_finite(&max) {
        return None;
    }
    let xs = [min[0], max[0]];
    let ys = [min[1], max[1]];
    let zs = [min[2], max[2]];
    let mut out = [0.0; 24];
    let mut idx = 0;
    for x in xs {
        for y in ys {
            for z in zs {
                out[idx] = x;
                out[idx + 1] = y;
                out[idx + 2] = z;
                idx += 3;
            }
        }
    }
    Some(out)
}

/// Project an axis-aligned world box into `frame` and return `[min_u, min_v, min_w, max_u, max_v, max_w]`.
pub fn frame_bounds(min: [f64; 3], max: [f64; 3], frame: Frame) -> Option<[f64; 6]> {
    if !all_finite(&frame.origin)
        || !all_finite(&frame.xaxis)
        || !all_finite(&frame.yaxis)
        || !all_finite(&frame.zaxis)
    {
        return None;
    }
    let all_corners = corners(min, max)?;
    let mut lo = [0.0; 3];
    let mut hi = [0.0; 3];
    let (corner_triples, _) = all_corners.as_chunks::<3>();
    for (i, corner) in corner_triples.iter().enumerate() {
        let d = [
            corner[0] - frame.origin[0],
            corner[1] - frame.origin[1],
            corner[2] - frame.origin[2],
        ];
        let p = [
            dot(d, frame.xaxis),
            dot(d, frame.yaxis),
            dot(d, frame.zaxis),
        ];
        if !all_finite(&p) {
            return None;
        }
        if i == 0 {
            lo = p;
            hi = p;
        } else {
            for k in 0..3 {
                if p[k] < lo[k] {
                    lo[k] = p[k];
                }
                if p[k] > hi[k] {
                    hi[k] = p[k];
                }
            }
        }
    }
    Some([lo[0], lo[1], lo[2], hi[0], hi[1], hi[2]])
}

/// Union a slice of packed `[min_x, min_y, min_z, max_x, max_y, max_z]` bounds.
pub fn union_bounds(bounds: &[f64]) -> Result<[f64; 6], i32> {
    if bounds.is_empty() {
        return Err(ERR_EMPTY);
    }
    if !bounds.len().is_multiple_of(6) || !all_finite(bounds) {
        return Err(ERR_INPUT);
    }
    let (items, _) = bounds.as_chunks::<6>();
    let mut out = items[0];
    for item in items.iter().skip(1) {
        for k in 0..3 {
            if item[k] < out[k] {
                out[k] = item[k];
            }
            if item[3 + k] > out[3 + k] {
                out[3 + k] = item[3 + k];
            }
        }
    }
    Ok(out)
}

/// Return `[p1.x, p1.y, p1.z, p2.x, p2.y, p2.z, height]` in world coordinates for an exact box producer.
pub fn box_points(min: [f64; 3], max: [f64; 3], frame: Frame) -> Option<[f64; 7]> {
    if !all_finite(&min)
        || !all_finite(&max)
        || !all_finite(&frame.origin)
        || !all_finite(&frame.xaxis)
        || !all_finite(&frame.yaxis)
        || !all_finite(&frame.zaxis)
    {
        return None;
    }
    let p1 = to_world(
        frame.origin,
        frame.xaxis,
        frame.yaxis,
        frame.zaxis,
        min[0],
        min[1],
        min[2],
    );
    let p2 = to_world(
        frame.origin,
        frame.xaxis,
        frame.yaxis,
        frame.zaxis,
        max[0],
        max[1],
        min[2],
    );
    let height = max[2] - min[2];
    let out = [p1[0], p1[1], p1[2], p2[0], p2[1], p2[2], height];
    all_finite(&out).then_some(out)
}

/// Closed planar face rectangles for a frame-aligned bounding box.
///
/// A 3D box produces 6 face rectangles; a flat (planar) box with exactly one
/// zero extent produces 1 rectangle; a collinear or single-point box produces 0.
#[derive(Clone, Copy, Debug)]
pub struct FaceRectangles {
    pub count: usize,
    pub rects: [[[f64; 3]; 5]; 6],
}

/// Turn frame-space bounds `[min_u, min_v, min_w]..[max_u, max_v, max_w]` and `frame`
/// into closed 5-vertex world-space face rectangles.
pub fn face_rectangles(
    min: [f64; 3],
    max: [f64; 3],
    frame: Frame,
    tol: f64,
) -> Option<FaceRectangles> {
    if !all_finite(&min)
        || !all_finite(&max)
        || !all_finite(&frame.origin)
        || !all_finite(&frame.xaxis)
        || !all_finite(&frame.yaxis)
        || !all_finite(&frame.zaxis)
        || !tol.is_finite()
        || tol < 0.0
    {
        return None;
    }
    if min[0] > max[0] || min[1] > max[1] || min[2] > max[2] {
        return None;
    }
    let du = max[0] - min[0];
    let dv = max[1] - min[1];
    let dw = max[2] - min[2];
    if !all_finite(&[du, dv, dw]) {
        return None;
    }
    let local = corners(min, max)?;
    let (local_pts, _) = local.as_chunks::<3>();
    let mut w = [[0.0_f64; 3]; 8];
    for (i, c) in local_pts.iter().enumerate() {
        let pt = to_world(
            frame.origin,
            frame.xaxis,
            frame.yaxis,
            frame.zaxis,
            c[0],
            c[1],
            c[2],
        );
        if !all_finite(&pt) {
            return None;
        }
        w[i] = pt;
    }

    let pos_u = du > tol;
    let pos_v = dv > tol;
    let pos_w = dw > tol;
    let mut rects = [[[0.0_f64; 3]; 5]; 6];
    let count = match (pos_u, pos_v, pos_w) {
        (true, true, true) => {
            rects[0] = [w[0], w[4], w[6], w[2], w[0]]; // bottom (w0)
            rects[1] = [w[1], w[5], w[7], w[3], w[1]]; // top (w1)
            rects[2] = [w[0], w[4], w[5], w[1], w[0]]; // front (v0)
            rects[3] = [w[2], w[6], w[7], w[3], w[2]]; // back (v1)
            rects[4] = [w[0], w[2], w[3], w[1], w[0]]; // left (u0)
            rects[5] = [w[4], w[6], w[7], w[5], w[4]]; // right (u1)
            6
        }
        (true, true, false) => {
            rects[0] = [w[0], w[4], w[6], w[2], w[0]]; // flat in W (XY)
            1
        }
        (true, false, true) => {
            rects[0] = [w[0], w[4], w[5], w[1], w[0]]; // flat in V (XZ)
            1
        }
        (false, true, true) => {
            rects[0] = [w[0], w[2], w[3], w[1], w[0]]; // flat in U (YZ)
            1
        }
        _ => 0,
    };
    Some(FaceRectangles { count, rects })
}

/// Compute the 8 corners of an axis-aligned box into `output` (`capacity >= 24`).
///
/// Returns 0 on success, -1 on null/misaligned/overlapping pointers, -2 on non-finite input,
/// and -3 on insufficient output capacity. No output is written on any error.
///
/// # Safety
/// `minimum` and `maximum` must reference 3 readable `f64` values; `output` must reference
/// `capacity` writable `f64` values and must not overlap any input span.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_bounding_box_corners_v1(
    minimum: *const f64,
    maximum: *const f64,
    output: *mut f64,
    capacity: usize,
) -> i32 {
    if capacity < 24 {
        return ERR_SIZE;
    }
    let Some(min_s) = (unsafe { checked_slice(minimum, 3) }) else {
        return ERR_NULL;
    };
    let Some(max_s) = (unsafe { checked_slice(maximum, 3) }) else {
        return ERR_NULL;
    };
    if !raw_span_is_valid(output.cast_const(), 24)
        || ranges_overlap(minimum, 3, output.cast_const(), 24)
        || ranges_overlap(maximum, 3, output.cast_const(), 24)
    {
        return ERR_NULL;
    }
    let Some(result) = corners(
        [min_s[0], min_s[1], min_s[2]],
        [max_s[0], max_s[1], max_s[2]],
    ) else {
        return ERR_INPUT;
    };
    let Some(out) = (unsafe { checked_slice_mut(output, 24) }) else {
        return ERR_NULL;
    };
    out.copy_from_slice(&result);
    OK
}

/// Project an axis-aligned world box into `frame` (`9` or `12` `f64`s depending on `has_zaxis`).
///
/// Writes `[min_u, min_v, min_w, max_u, max_v, max_w]` into `output` (`capacity >= 6`).
/// Returns 0 on success, -1 on pointer/overlap error, -2 on invalid/non-finite input, -3 on
/// insufficient capacity. No output is written on any error.
///
/// # Safety
/// `minimum` and `maximum` must reference 3 readable `f64` values; `frame` must reference `12`
/// (`has_zaxis == 1`) or `9` (`has_zaxis == 0`) readable `f64` values; `output` must reference
/// `capacity` writable `f64` values without overlap.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_bounding_box_frame_bounds_v1(
    minimum: *const f64,
    maximum: *const f64,
    frame: *const f64,
    has_zaxis: u32,
    output: *mut f64,
    capacity: usize,
) -> i32 {
    if has_zaxis > 1 {
        return ERR_INPUT;
    }
    if capacity < 6 {
        return ERR_SIZE;
    }
    let frame_len = if has_zaxis == 1 { 12 } else { 9 };
    let Some(min_s) = (unsafe { checked_slice(minimum, 3) }) else {
        return ERR_NULL;
    };
    let Some(max_s) = (unsafe { checked_slice(maximum, 3) }) else {
        return ERR_NULL;
    };
    let Some(frame_s) = (unsafe { checked_slice(frame, frame_len) }) else {
        return ERR_NULL;
    };
    if !raw_span_is_valid(output.cast_const(), 6)
        || ranges_overlap(minimum, 3, output.cast_const(), 6)
        || ranges_overlap(maximum, 3, output.cast_const(), 6)
        || ranges_overlap(frame, frame_len, output.cast_const(), 6)
    {
        return ERR_NULL;
    }
    let Some(decoded) = decode_frame(frame_s, has_zaxis) else {
        return ERR_INPUT;
    };
    let Some(result) = frame_bounds(
        [min_s[0], min_s[1], min_s[2]],
        [max_s[0], max_s[1], max_s[2]],
        decoded,
    ) else {
        return ERR_INPUT;
    };
    let Some(out) = (unsafe { checked_slice_mut(output, 6) }) else {
        return ERR_NULL;
    };
    out.copy_from_slice(&result);
    OK
}

/// Union `count` packed `[min_u, min_v, min_w, max_u, max_v, max_w]` bounds into `output`.
///
/// Returns 0 on success, -1 on pointer/overlap error, -2 on non-finite/excessive input, -3 on
/// insufficient capacity, -4 on `count == 0`. No output is written on any error.
///
/// # Safety
/// `bounds` must reference `6 * count` readable `f64` values (or may be null when `count == 0`);
/// `output` must reference `capacity` writable `f64` values without overlap.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_bounding_box_union_v1(
    bounds: *const f64,
    count: usize,
    output: *mut f64,
    capacity: usize,
) -> i32 {
    if capacity < 6 {
        return ERR_SIZE;
    }
    if !raw_span_is_valid(output.cast_const(), 6) {
        return ERR_NULL;
    }
    if count == 0 {
        return ERR_EMPTY;
    }
    if count > MAX_BOUNDS {
        return ERR_INPUT;
    }
    let Some(total) = count.checked_mul(6) else {
        return ERR_INPUT;
    };
    let Some(bounds_s) = (unsafe { checked_slice(bounds, total) }) else {
        return ERR_NULL;
    };
    if ranges_overlap(bounds, total, output.cast_const(), 6) {
        return ERR_NULL;
    }
    let result = match union_bounds(bounds_s) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let Some(out) = (unsafe { checked_slice_mut(output, 6) }) else {
        return ERR_NULL;
    };
    out.copy_from_slice(&result);
    OK
}

/// Convert frame-space bounds `[min_u, min_v, min_w, max_u, max_v, max_w]` and `frame` into
/// `[p1.x, p1.y, p1.z, p2.x, p2.y, p2.z, height]` (`capacity >= 7`).
///
/// Returns 0 on success, -1 on pointer/overlap error, -2 on invalid/non-finite input, -3 on
/// insufficient capacity. No output is written on any error.
///
/// # Safety
/// `bounds` must reference 6 readable `f64` values; `frame` must reference `12` (`has_zaxis == 1`)
/// or `9` (`has_zaxis == 0`) readable `f64` values; `output` must reference `capacity` writable
/// `f64` values without overlap.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_bounding_box_points_v1(
    bounds: *const f64,
    frame: *const f64,
    has_zaxis: u32,
    output: *mut f64,
    capacity: usize,
) -> i32 {
    if has_zaxis > 1 {
        return ERR_INPUT;
    }
    if capacity < 7 {
        return ERR_SIZE;
    }
    let frame_len = if has_zaxis == 1 { 12 } else { 9 };
    let Some(bounds_s) = (unsafe { checked_slice(bounds, 6) }) else {
        return ERR_NULL;
    };
    let Some(frame_s) = (unsafe { checked_slice(frame, frame_len) }) else {
        return ERR_NULL;
    };
    if !raw_span_is_valid(output.cast_const(), 7)
        || ranges_overlap(bounds, 6, output.cast_const(), 7)
        || ranges_overlap(frame, frame_len, output.cast_const(), 7)
    {
        return ERR_NULL;
    }
    let Some(decoded) = decode_frame(frame_s, has_zaxis) else {
        return ERR_INPUT;
    };
    let Some(result) = box_points(
        [bounds_s[0], bounds_s[1], bounds_s[2]],
        [bounds_s[3], bounds_s[4], bounds_s[5]],
        decoded,
    ) else {
        return ERR_INPUT;
    };
    let Some(out) = (unsafe { checked_slice_mut(output, 7) }) else {
        return ERR_NULL;
    };
    out.copy_from_slice(&result);
    OK
}

/// Compute the tight axis-aligned bounding box `[min_x, min_y, min_z, max_x, max_y, max_z]`
/// of a NURBS curve itself (not its control-point hull).
///
/// A coordinate's extremum lies at a domain end, an interior knot (where a C0 kink can place a
/// corner extremum), or a root of `dC/dt = 0` inside a knot span. Each span is evaluated on its
/// own span index so one-sided derivatives at C0 kinks are exact, bracketed at
/// `CURVE_SAMPLES_PER_SPAN` uniform subdivisions, and bisected to `f64` convergence.
pub fn nurbs_curve_bounding_box(curve: &Nurbs<'_>) -> Option<[f64; 6]> {
    let (t0, t1) = curve.domain();
    if !t0.is_finite() || !t1.is_finite() || t1 < t0 {
        return None;
    }
    let (_, knots) = curve.degree_and_knots();
    let mut breaks = Vec::with_capacity(knots.len() + 2);
    breaks.push(t0);
    breaks.push(t1);
    for &k in knots {
        if t0 < k && k < t1 {
            breaks.push(k);
        }
    }
    breaks.sort_by(f64::total_cmp);
    breaks.dedup();

    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    let mut include = |p: [f64; 3]| -> Option<()> {
        if !all_finite(&p) {
            return None;
        }
        for k in 0..3 {
            if p[k] < lo[k] {
                lo[k] = p[k];
            }
            if p[k] > hi[k] {
                hi[k] = p[k];
            }
        }
        Some(())
    };

    // Domain endpoints.
    include(curve.point(t0))?;
    include(curve.point(t1))?;
    // Interior knots (required for C0 kinks where dC/dt jumps sign across the knot).
    for &k in &breaks[1..breaks.len().saturating_sub(1)] {
        include(curve.point(k))?;
    }

    // Interior derivative roots per knot span.
    for w in breaks.windows(2) {
        let a = w[0];
        let b = w[1];
        if b <= a {
            continue;
        }
        let span = curve.span_index(0.5 * (a + b));
        let mut ts = [0.0_f64; CURVE_SAMPLES_PER_SPAN + 1];
        let mut derivs = [[0.0_f64; 3]; CURVE_SAMPLES_PER_SPAN + 1];
        for i in 0..=CURVE_SAMPLES_PER_SPAN {
            let t = if i == 0 {
                a
            } else if i == CURVE_SAMPLES_PER_SPAN {
                b
            } else {
                a + (b - a) * (i as f64) / (CURVE_SAMPLES_PER_SPAN as f64)
            };
            ts[i] = t;
            let d = curve.point_and_tangent_in_span(span, t)[1];
            if !all_finite(&d) {
                return None;
            }
            derivs[i] = d;
        }
        for axis in [0_usize, 1, 2] {
            for i in 0..CURVE_SAMPLES_PER_SPAN {
                let ta = ts[i];
                let tb = ts[i + 1];
                let da = derivs[i][axis];
                let db = derivs[i + 1][axis];
                if da == 0.0 {
                    if i > 0 {
                        include(curve.point_in_span(span, ta))?;
                    }
                } else if db != 0.0 && (da < 0.0) != (db < 0.0) {
                    let (mut xlo, mut xhi, mut flo) = (ta, tb, da);
                    for _ in 0..CURVE_BISECT_ITERS {
                        let mid = 0.5 * (xlo + xhi);
                        if mid == xlo || mid == xhi {
                            break;
                        }
                        let fm = curve.point_and_tangent_in_span(span, mid)[1][axis];
                        if !fm.is_finite() {
                            return None;
                        }
                        if fm == 0.0 {
                            xlo = mid;
                            xhi = mid;
                            break;
                        }
                        if (fm < 0.0) == (flo < 0.0) {
                            xlo = mid;
                            flo = fm;
                        } else {
                            xhi = mid;
                        }
                    }
                    include(curve.point_in_span(span, 0.5 * (xlo + xhi)))?;
                }
            }
        }
    }

    let out = [lo[0], lo[1], lo[2], hi[0], hi[1], hi[2]];
    all_finite(&out).then_some(out)
}

/// Compute the tight axis-aligned bounding box of a NURBS curve in openNURBS form into `output`
/// (`capacity >= 6`, layout `[min_x, min_y, min_z, max_x, max_y, max_z]`).
///
/// `knots` has openNURBS length `cv_count + order - 2` (omitting the two superfluous end knots);
/// `cvs` holds `cv_count * 4` homogeneous `[x*w, y*w, z*w, w]` values with `w > 0`.
/// Returns 0 on success, -1 on pointer/alignment/overlap error, -2 on invalid/non-finite curve
/// input, and -3 on insufficient output capacity. No output is written on any error, and `output`
/// may be uninitialized memory.
///
/// # Safety
/// `knots` must reference `knot_count` readable `f64` values; `cvs` must reference `cv_count * 4`
/// readable `f64` values; `output` must reference `capacity` writable (possibly uninitialized)
/// `f64` values and must not overlap `knots` or `cvs`.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_bounding_box_nurbs_curve_v1(
    order: usize,
    knots: *const f64,
    knot_count: usize,
    cvs: *const f64,
    cv_count: usize,
    rational: u8,
    output: *mut f64,
    capacity: usize,
) -> i32 {
    if capacity < 6 {
        return ERR_SIZE;
    }
    if rational > 1 || cv_count > MAX_CURVE_CVS {
        return ERR_INPUT;
    }
    let Some(cv_len) = cv_count.checked_mul(CV_STRIDE) else {
        return ERR_INPUT;
    };
    let Some(knots_s) = (unsafe { checked_slice(knots, knot_count) }) else {
        return ERR_NULL;
    };
    let Some(cvs_s) = (unsafe { checked_slice(cvs, cv_len) }) else {
        return ERR_NULL;
    };
    if !raw_span_is_valid(output.cast_const(), 6)
        || ranges_overlap(knots, knot_count, output.cast_const(), 6)
        || ranges_overlap(cvs, cv_len, output.cast_const(), 6)
    {
        return ERR_NULL;
    }
    if !all_finite(knots_s) || !all_finite(cvs_s) {
        return ERR_INPUT;
    }
    let Some(curve) = Nurbs::new(order, knots_s, cvs_s, rational == 1) else {
        return ERR_INPUT;
    };
    let Some(result) = nurbs_curve_bounding_box(&curve) else {
        return ERR_INPUT;
    };
    unsafe {
        std::ptr::copy_nonoverlapping(result.as_ptr(), output, 6);
    }
    OK
}

/// Convert frame-space bounds `[min_u, min_v, min_w, max_u, max_v, max_w]` and `frame` into
/// `0`, `1`, or `6` closed 5-vertex world-space face rectangles (`15` `f64`s per rectangle).
///
/// Writes the rectangle count to `out_rect_count` and `15 * count` coordinates to `output`.
/// Returns 0 on success, -1 on pointer/alignment/overlap error, -2 on invalid/non-finite input,
/// and -3 on insufficient `capacity`. No output is written on any error.
///
/// # Safety
/// `bounds` must reference 6 readable `f64` values; `frame` must reference `12` (`has_zaxis == 1`)
/// or `9` (`has_zaxis == 0`) readable `f64` values; `out_rect_count` must reference 1 writable
/// `usize`; `output` must reference `capacity` writable `f64` values. Output spans may be
/// uninitialized and must not overlap any input span or each other.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_bounding_box_face_rectangles_v1(
    bounds: *const f64,
    frame: *const f64,
    has_zaxis: u32,
    tol: f64,
    out_rect_count: *mut usize,
    output: *mut f64,
    capacity: usize,
) -> i32 {
    if has_zaxis > 1 || !tol.is_finite() || tol < 0.0 {
        return ERR_INPUT;
    }
    let frame_len = if has_zaxis == 1 { 12 } else { 9 };
    let Some(bounds_s) = (unsafe { checked_slice(bounds, 6) }) else {
        return ERR_NULL;
    };
    let Some(frame_s) = (unsafe { checked_slice(frame, frame_len) }) else {
        return ERR_NULL;
    };
    if !raw_span_is_valid(out_rect_count.cast_const(), 1)
        || !raw_span_is_valid(output.cast_const(), capacity)
        || ranges_overlap_mixed(bounds, 6, out_rect_count.cast_const(), 1)
        || ranges_overlap_mixed(bounds, 6, output.cast_const(), capacity)
        || ranges_overlap_mixed(frame, frame_len, out_rect_count.cast_const(), 1)
        || ranges_overlap_mixed(frame, frame_len, output.cast_const(), capacity)
        || ranges_overlap_mixed(
            out_rect_count.cast_const(),
            1,
            output.cast_const(),
            capacity,
        )
    {
        return ERR_NULL;
    }
    let Some(decoded) = decode_frame(frame_s, has_zaxis) else {
        return ERR_INPUT;
    };
    let Some(result) = face_rectangles(
        [bounds_s[0], bounds_s[1], bounds_s[2]],
        [bounds_s[3], bounds_s[4], bounds_s[5]],
        decoded,
        tol,
    ) else {
        return ERR_INPUT;
    };
    let needed = result.count * 15;
    if capacity < needed {
        return ERR_SIZE;
    }
    let mut flat = [0.0_f64; 90];
    let mut idx = 0;
    for rect in &result.rects[..result.count] {
        for pt in rect {
            flat[idx] = pt[0];
            flat[idx + 1] = pt[1];
            flat[idx + 2] = pt[2];
            idx += 3;
        }
    }
    unsafe {
        std::ptr::write(out_rect_count, result.count);
        if needed > 0 {
            std::ptr::copy_nonoverlapping(flat.as_ptr(), output, needed);
        }
    }
    OK
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_close(a: &[f64], b: &[f64], tol: f64) {
        assert_eq!(a.len(), b.len());
        for (i, (x, y)) in a.iter().zip(b).enumerate() {
            assert!(
                (x - y).abs() <= tol,
                "index {i}: {x} vs {y} (diff {})",
                (x - y).abs()
            );
        }
    }

    #[test]
    fn corners_match_xyz_lexicographic_order() {
        let got = corners([1.0, 2.0, 3.0], [4.0, 5.0, 6.0]).unwrap();
        let expected = [
            1.0, 2.0, 3.0, //
            1.0, 2.0, 6.0, //
            1.0, 5.0, 3.0, //
            1.0, 5.0, 6.0, //
            4.0, 2.0, 3.0, //
            4.0, 2.0, 6.0, //
            4.0, 5.0, 3.0, //
            4.0, 5.0, 6.0, //
        ];
        assert_eq!(got, expected);
    }

    #[test]
    fn frame_bounds_rotated_and_translated_frame() {
        // 45-degree rotation in XY with origin at (10, -5, 2)
        let s = std::f64::consts::FRAC_1_SQRT_2;
        let origin = [10.0, -5.0, 2.0];
        let xaxis = [s, s, 0.0];
        let yaxis = [-s, s, 0.0];
        let zaxis = cross(xaxis, yaxis);
        // Box [10, 12] x [-5, -3] x [2, 7]
        // Relative corners in XY: (0,0), (2,0), (0,2), (2,2)
        // u = s*(dx + dy) => min 0, max 4*s = 2*sqrt(2)
        // v = s*(-dx + dy) => min -2*s = -sqrt(2), max 2*s = sqrt(2)
        // w = z - 2 => [0, 5]
        let frame = Frame {
            origin,
            xaxis,
            yaxis,
            zaxis,
        };
        let got = frame_bounds([10.0, -5.0, 2.0], [12.0, -3.0, 7.0], frame).unwrap();
        assert_close(&got, &[0.0, -2.0 * s, 0.0, 4.0 * s, 2.0 * s, 5.0], 1e-12);
    }

    #[test]
    fn frame_bounds_3d_tilted_frame_and_box_points_roundtrip() {
        // Right-handed frame rotated around X by 30 deg and Z by 60 deg, translated
        let a = std::f64::consts::FRAC_PI_3;
        let b = std::f64::consts::FRAC_PI_6;
        let xaxis = [a.dcos(), a.dsin(), 0.0];
        let raw_y = [-a.dsin() * b.dcos(), a.dcos() * b.dcos(), b.dsin()];
        let zaxis = cross(xaxis, raw_y);
        let origin = [-3.5, 4.25, 1.5];
        let frame = Frame {
            origin,
            xaxis,
            yaxis: raw_y,
            zaxis,
        };

        let bounds = frame_bounds([-1.0, -2.0, 0.5], [3.0, 5.0, 4.5], frame).unwrap();
        let pts = box_points(
            [bounds[0], bounds[1], bounds[2]],
            [bounds[3], bounds[4], bounds[5]],
            frame,
        )
        .unwrap();

        // Base points share minimum w; height is max_w - min_w
        assert_close(&[pts[6]], &[bounds[5] - bounds[2]], 1e-12);
        let p1_local = [
            dot(
                [pts[0] - origin[0], pts[1] - origin[1], pts[2] - origin[2]],
                xaxis,
            ),
            dot(
                [pts[0] - origin[0], pts[1] - origin[1], pts[2] - origin[2]],
                raw_y,
            ),
            dot(
                [pts[0] - origin[0], pts[1] - origin[1], pts[2] - origin[2]],
                zaxis,
            ),
        ];
        let p2_local = [
            dot(
                [pts[3] - origin[0], pts[4] - origin[1], pts[5] - origin[2]],
                xaxis,
            ),
            dot(
                [pts[3] - origin[0], pts[4] - origin[1], pts[5] - origin[2]],
                raw_y,
            ),
            dot(
                [pts[3] - origin[0], pts[4] - origin[1], pts[5] - origin[2]],
                zaxis,
            ),
        ];
        assert_close(&p1_local, &[bounds[0], bounds[1], bounds[2]], 1e-12);
        assert_close(&p2_local, &[bounds[3], bounds[4], bounds[2]], 1e-12);
    }

    #[test]
    fn union_handles_single_multiple_negative_extrema_and_empty() {
        assert_eq!(union_bounds(&[]), Err(ERR_EMPTY));
        let single = union_bounds(&[-5.0, -2.0, 0.0, 1.0, 3.0, 4.0]).unwrap();
        assert_eq!(single, [-5.0, -2.0, 0.0, 1.0, 3.0, 4.0]);

        let multi = union_bounds(&[
            -1.0, 2.0, -3.0, 4.0, 5.0, 6.0, //
            -10.0, 1.0, 0.0, 2.0, 8.0, 7.0, //
            0.0, -4.0, -9.0, 9.0, 3.0, 1.0, //
        ])
        .unwrap();
        assert_eq!(multi, [-10.0, -4.0, -9.0, 9.0, 8.0, 7.0]);
    }

    #[test]
    fn ffi_preserves_output_on_all_errors_and_handles_missing_zaxis() {
        let sentinel = f64::from_bits(0x7ff8_0000_0000_0017);
        let min = [0.0, 1.0, 2.0];
        let max = [3.0, 4.0, 5.0];
        let frame9 = [1.0, 2.0, 3.0, 0.0, 1.0, 0.0, -1.0, 0.0, 0.0];
        let mut out6 = [sentinel; 6];
        let mut out7 = [sentinel; 7];
        let mut out24 = [sentinel; 24];

        unsafe {
            // Short capacity leaves buffers untouched
            assert_eq!(
                narwhal_pure_core_bounding_box_corners_v1(
                    min.as_ptr(),
                    max.as_ptr(),
                    out24.as_mut_ptr(),
                    23
                ),
                ERR_SIZE
            );
            assert!(out24.iter().all(|v| v.to_bits() == sentinel.to_bits()));

            // Null / overlap refusal
            assert_eq!(
                narwhal_pure_core_bounding_box_corners_v1(
                    std::ptr::null(),
                    max.as_ptr(),
                    out24.as_mut_ptr(),
                    24
                ),
                ERR_NULL
            );
            assert_eq!(
                narwhal_pure_core_bounding_box_frame_bounds_v1(
                    min.as_ptr(),
                    max.as_ptr(),
                    frame9.as_ptr(),
                    2,
                    out6.as_mut_ptr(),
                    6
                ),
                ERR_INPUT
            );
            assert_eq!(
                narwhal_pure_core_bounding_box_union_v1(std::ptr::null(), 0, out6.as_mut_ptr(), 6),
                ERR_EMPTY
            );
            assert!(out6.iter().all(|v| v.to_bits() == sentinel.to_bits()));

            // Non-finite input leaves output untouched
            let bad = [f64::NAN, 0.0, 0.0];
            assert_eq!(
                narwhal_pure_core_bounding_box_frame_bounds_v1(
                    bad.as_ptr(),
                    max.as_ptr(),
                    frame9.as_ptr(),
                    0,
                    out6.as_mut_ptr(),
                    6
                ),
                ERR_INPUT
            );
            assert!(out6.iter().all(|v| v.to_bits() == sentinel.to_bits()));

            // Overlap refusal
            let mut overlap_buf = [1.0; 24];
            assert_eq!(
                narwhal_pure_core_bounding_box_union_v1(
                    overlap_buf.as_ptr(),
                    1,
                    overlap_buf.as_mut_ptr(),
                    6
                ),
                ERR_NULL
            );

            // Overflowing projection is caught cleanly
            let huge = [1.5e308, 1.5e308, 0.0];
            let rot = [
                0.0,
                0.0,
                0.0,
                std::f64::consts::FRAC_1_SQRT_2,
                std::f64::consts::FRAC_1_SQRT_2,
                0.0,
                -std::f64::consts::FRAC_1_SQRT_2,
                std::f64::consts::FRAC_1_SQRT_2,
                0.0,
            ];
            assert_eq!(
                narwhal_pure_core_bounding_box_frame_bounds_v1(
                    min.as_ptr(),
                    huge.as_ptr(),
                    rot.as_ptr(),
                    0,
                    out6.as_mut_ptr(),
                    6
                ),
                ERR_INPUT
            );
            assert!(out6.iter().all(|v| v.to_bits() == sentinel.to_bits()));

            // Valid 9-double frame (derived zaxis) + box_points round-trip
            assert_eq!(
                narwhal_pure_core_bounding_box_frame_bounds_v1(
                    min.as_ptr(),
                    max.as_ptr(),
                    frame9.as_ptr(),
                    0,
                    out6.as_mut_ptr(),
                    6
                ),
                OK
            );
            assert_close(&out6, &[-1.0, -2.0, -1.0, 2.0, 1.0, 2.0], 1e-12);

            assert_eq!(
                narwhal_pure_core_bounding_box_points_v1(
                    out6.as_ptr(),
                    frame9.as_ptr(),
                    0,
                    out7.as_mut_ptr(),
                    7
                ),
                OK
            );
            assert_close(&out7, &[3.0, 1.0, 2.0, 0.0, 4.0, 2.0, 3.0], 1e-12);
        }
    }

    #[test]
    fn nurbs_curve_tight_bbox_beats_control_hull_on_cubic_wave() {
        // Degree-3 clamped Bezier matching the MEASURED case in analysis.py:
        // control points (0,0,0), (2,6,0), (5,-4,0), (8,0,0) have y-hull [-4, 6],
        // while y(t) = 18t - 48t^2 + 30t^3 has exact extrema at t = (8 +/- sqrt(19))/15
        // giving y in [-0.97523097..., 1.97029270...].
        let knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let cvs = [
            0.0, 0.0, 0.0, 1.0, //
            2.0, 6.0, 0.0, 1.0, //
            5.0, -4.0, 0.0, 1.0, //
            8.0, 0.0, 0.0, 1.0, //
        ];
        let curve = Nurbs::new(4, &knots, &cvs, false).unwrap();
        let got = nurbs_curve_bounding_box(&curve).unwrap();

        let s19 = 19.0_f64.sqrt();
        let eval_y = |t: f64| 18.0 * t - 48.0 * t * t + 30.0 * t * t * t;
        let want_ymin = eval_y((8.0 + s19) / 15.0);
        let want_ymax = eval_y((8.0 - s19) / 15.0);

        assert!((want_ymin - (-0.975)).abs() < 1e-3);
        assert!((want_ymax - 1.970).abs() < 1e-3);
        assert_close(&got, &[0.0, want_ymin, 0.0, 8.0, want_ymax, 0.0], 1e-12);
    }

    #[test]
    fn nurbs_curve_tight_bbox_and_bottom_centre_ignore_z_hull_overhang() {
        // Degree-3 NURBS curve whose control hull dips below its lowest curve point by > 3 units:
        // control points (0,0,0), (2,0,6), (5,0,-4), (8,0,0) -> hull z in [-4, 6],
        // while z(t) = 18t - 48t^2 + 30t^3 has exact minimum at t = (8 + sqrt(19))/15 (~ -0.97523).
        let knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let cvs = [
            0.0, 0.0, 0.0, 1.0, //
            2.0, 0.0, 6.0, 1.0, //
            5.0, 0.0, -4.0, 1.0, //
            8.0, 0.0, 0.0, 1.0, //
        ];
        let curve = Nurbs::new(4, &knots, &cvs, false).unwrap();
        let got = nurbs_curve_bounding_box(&curve).unwrap();

        let s19 = 19.0_f64.sqrt();
        let eval_z = |t: f64| 18.0 * t - 48.0 * t * t + 30.0 * t * t * t;
        let want_zmin = eval_z((8.0 + s19) / 15.0);
        let want_zmax = eval_z((8.0 - s19) / 15.0);

        let hull_zmin = -4.0_f64;
        assert!(want_zmin - hull_zmin >= 1.0);
        assert_close(&got, &[0.0, 0.0, want_zmin, 8.0, 0.0, want_zmax], 1e-12);

        // Library base point is the world-XY bounding box bottom centre:
        // translating the curve by -base places its lowest point at Z = 0 within 1e-9.
        let base = [0.5 * (got[0] + got[3]), 0.5 * (got[1] + got[4]), got[2]];
        assert_close(&base, &[4.0, 0.0, want_zmin], 1e-9);
        assert!((want_zmin - base[2]).abs() < 1e-9);
        assert!((want_zmin - hull_zmin) >= 1.0);

        // Verify the C ABI produces the exact same tight bounds.
        let mut abi_out = [0.0_f64; 6];
        let rc = unsafe {
            narwhal_pure_core_bounding_box_nurbs_curve_v1(
                4,
                knots.as_ptr(),
                knots.len(),
                cvs.as_ptr(),
                4,
                0,
                abi_out.as_mut_ptr(),
                6,
            )
        };
        assert_eq!(rc, OK);
        assert_close(&abi_out, &got, 1e-12);
    }

    #[test]
    fn nurbs_curve_tight_bbox_rational_circle_r5_axis_aligned_and_rotated() {
        // 9-CV rational quadratic circle (order 3, 4 quarter-arc spans), radius 5.
        // Control hull is [-5, 5]^2 for axis-aligned, and [-5*sqrt(2), 5*sqrt(2)]^2 when rotated,
        // while the true tight box is [-5, 5] x [-5, 5] x [0, 0] in every rotation.
        let r = 5.0;
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let knots = [0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0];
        let raw_pts = [
            (r, 0.0, 1.0),
            (r, r, w),
            (0.0, r, 1.0),
            (-r, r, w),
            (-r, 0.0, 1.0),
            (-r, -r, w),
            (0.0, -r, 1.0),
            (r, -r, w),
            (r, 0.0, 1.0),
        ];

        for angle_deg in [0.0_f64, 25.0, 45.0] {
            let a = angle_deg.to_radians();
            let (ca, sa) = (a.dcos(), a.dsin());
            let mut cvs = Vec::with_capacity(9 * 4);
            for (x, y, wt) in raw_pts {
                let rx = x * ca - y * sa;
                let ry = x * sa + y * ca;
                cvs.extend_from_slice(&[rx * wt, ry * wt, 0.0, wt]);
            }
            let curve = Nurbs::new(3, &knots, &cvs, true).unwrap();
            let got = nurbs_curve_bounding_box(&curve).unwrap();
            assert_close(&got, &[-5.0, -5.0, 0.0, 5.0, 5.0, 0.0], 1e-12);
        }
    }

    #[test]
    fn nurbs_curve_tight_bbox_c0_kinked_polycurve_extremum_at_interior_knot() {
        // Degree-3 (order 4) NURBS with multiplicity-3 interior knot at t = 1.0:
        // sharp C0 corner at (2.0, 5.0, 1.0). On [0, 1], dy/dt > 0 and dz/dt > 0 everywhere;
        // on [1, 2], dy/dt < 0 and dz/dt < 0 everywhere. No interior derivative root exists on
        // either span, so the corner extremum is captured strictly by the knot candidate.
        let knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 2.0, 2.0, 2.0];
        let cvs = [
            0.0, 0.0, 0.0, 1.0, //
            0.5, 1.5, 0.3, 1.0, //
            1.2, 3.2, 0.7, 1.0, //
            2.0, 5.0, 1.0, 1.0, // C0 kink at t = 1.0
            2.8, 3.0, 0.6, 1.0, //
            3.5, 1.2, 0.2, 1.0, //
            4.0, 0.0, 0.0, 1.0, //
        ];
        let curve = Nurbs::new(4, &knots, &cvs, false).unwrap();
        let got = nurbs_curve_bounding_box(&curve).unwrap();
        assert_close(&got, &[0.0, 0.0, 0.0, 4.0, 5.0, 1.0], 1e-12);
    }

    #[test]
    fn nurbs_curve_bbox_ffi_maybe_uninit_overlap_and_error_guards() {
        use std::mem::MaybeUninit;

        let knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let cvs = [
            0.0, 0.0, 0.0, 1.0, //
            2.0, 6.0, 0.0, 1.0, //
            5.0, -4.0, 0.0, 1.0, //
            8.0, 0.0, 0.0, 1.0, //
        ];

        // 1. Uninitialized output buffer (MaybeUninit) succeeds with no UB.
        let mut uninit = MaybeUninit::<[f64; 6]>::uninit();
        let rc = unsafe {
            narwhal_pure_core_bounding_box_nurbs_curve_v1(
                4,
                knots.as_ptr(),
                knots.len(),
                cvs.as_ptr(),
                4,
                0,
                uninit.as_mut_ptr().cast::<f64>(),
                6,
            )
        };
        assert_eq!(rc, OK);
        let initialized = unsafe { uninit.assume_init() };
        assert_close(&initialized[0..1], &[0.0], 1e-12);
        assert_close(&initialized[3..4], &[8.0], 1e-12);
        assert!((initialized[1] - (-0.975)).abs() < 1e-3);
        assert!((initialized[4] - 1.970).abs() < 1e-3);

        // 2. Sentinel output must remain untouched on every error path.
        let sentinel = f64::from_bits(0x7ff8_0000_0000_0017);
        let mut out = [sentinel; 6];

        unsafe {
            // Short capacity
            assert_eq!(
                narwhal_pure_core_bounding_box_nurbs_curve_v1(
                    4,
                    knots.as_ptr(),
                    knots.len(),
                    cvs.as_ptr(),
                    4,
                    0,
                    out.as_mut_ptr(),
                    5,
                ),
                ERR_SIZE
            );
            assert!(out.iter().all(|v| v.to_bits() == sentinel.to_bits()));

            // Null pointers
            assert_eq!(
                narwhal_pure_core_bounding_box_nurbs_curve_v1(
                    4,
                    std::ptr::null(),
                    knots.len(),
                    cvs.as_ptr(),
                    4,
                    0,
                    out.as_mut_ptr(),
                    6,
                ),
                ERR_NULL
            );
            assert_eq!(
                narwhal_pure_core_bounding_box_nurbs_curve_v1(
                    4,
                    knots.as_ptr(),
                    knots.len(),
                    std::ptr::null(),
                    4,
                    0,
                    out.as_mut_ptr(),
                    6,
                ),
                ERR_NULL
            );
            assert_eq!(
                narwhal_pure_core_bounding_box_nurbs_curve_v1(
                    4,
                    knots.as_ptr(),
                    knots.len(),
                    cvs.as_ptr(),
                    4,
                    0,
                    std::ptr::null_mut(),
                    6,
                ),
                ERR_NULL
            );
            assert!(out.iter().all(|v| v.to_bits() == sentinel.to_bits()));

            // Pointer overlap (output overlaps knots or cvs)
            let mut overlap_k = knots;
            assert_eq!(
                narwhal_pure_core_bounding_box_nurbs_curve_v1(
                    4,
                    overlap_k.as_ptr(),
                    overlap_k.len(),
                    cvs.as_ptr(),
                    4,
                    0,
                    overlap_k.as_mut_ptr(),
                    6,
                ),
                ERR_NULL
            );
            let mut overlap_c = cvs;
            assert_eq!(
                narwhal_pure_core_bounding_box_nurbs_curve_v1(
                    4,
                    knots.as_ptr(),
                    knots.len(),
                    overlap_c.as_ptr(),
                    4,
                    0,
                    overlap_c.as_mut_ptr(),
                    6,
                ),
                ERR_NULL
            );

            // Invalid rational flag, invalid order, wrong knot count, non-finite input, zero weight
            assert_eq!(
                narwhal_pure_core_bounding_box_nurbs_curve_v1(
                    4,
                    knots.as_ptr(),
                    knots.len(),
                    cvs.as_ptr(),
                    4,
                    2,
                    out.as_mut_ptr(),
                    6,
                ),
                ERR_INPUT
            );
            assert_eq!(
                narwhal_pure_core_bounding_box_nurbs_curve_v1(
                    1,
                    knots.as_ptr(),
                    knots.len(),
                    cvs.as_ptr(),
                    4,
                    0,
                    out.as_mut_ptr(),
                    6,
                ),
                ERR_INPUT
            );
            assert_eq!(
                narwhal_pure_core_bounding_box_nurbs_curve_v1(
                    4,
                    knots.as_ptr(),
                    knots.len() - 1,
                    cvs.as_ptr(),
                    4,
                    0,
                    out.as_mut_ptr(),
                    6,
                ),
                ERR_INPUT
            );
            let mut nan_cvs = cvs;
            nan_cvs[1] = f64::NAN;
            assert_eq!(
                narwhal_pure_core_bounding_box_nurbs_curve_v1(
                    4,
                    knots.as_ptr(),
                    knots.len(),
                    nan_cvs.as_ptr(),
                    4,
                    0,
                    out.as_mut_ptr(),
                    6,
                ),
                ERR_INPUT
            );
            let mut zero_w = cvs;
            zero_w[3] = 0.0;
            assert_eq!(
                narwhal_pure_core_bounding_box_nurbs_curve_v1(
                    4,
                    knots.as_ptr(),
                    knots.len(),
                    zero_w.as_ptr(),
                    4,
                    1,
                    out.as_mut_ptr(),
                    6,
                ),
                ERR_INPUT
            );
            assert!(out.iter().all(|v| v.to_bits() == sentinel.to_bits()));
        }
    }

    fn rect_area(rect: &[[f64; 3]; 5]) -> f64 {
        let e1 = [
            rect[1][0] - rect[0][0],
            rect[1][1] - rect[0][1],
            rect[1][2] - rect[0][2],
        ];
        let e2 = [
            rect[3][0] - rect[0][0],
            rect[3][1] - rect[0][1],
            rect[3][2] - rect[0][2],
        ];
        let c = cross(e1, e2);
        dot(c, c).sqrt()
    }

    #[test]
    fn face_rectangles_3d_box_six_faces_exact_corners_and_areas() {
        let world = Frame {
            origin: [0.0, 0.0, 0.0],
            xaxis: [1.0, 0.0, 0.0],
            yaxis: [0.0, 1.0, 0.0],
            zaxis: [0.0, 0.0, 1.0],
        };
        let min = [1.0, -2.0, 3.0];
        let max = [11.0, 2.0, 5.0]; // 10 x 4 x 2
        let res = face_rectangles(min, max, world, 1e-12).unwrap();
        assert_eq!(res.count, 6);

        let raw_corners = corners(min, max).unwrap();
        let (box_corners, _) = raw_corners.as_chunks::<3>();
        let mut areas = Vec::new();
        for rect in &res.rects[..res.count] {
            // Closed loop: first vertex == last vertex
            assert_close(&rect[0], &rect[4], 1e-12);
            // Every vertex matches one of the 8 box corners
            for v in rect {
                assert!(
                    box_corners.iter().any(|c| {
                        (v[0] - c[0]).abs() <= 1e-12
                            && (v[1] - c[1]).abs() <= 1e-12
                            && (v[2] - c[2]).abs() <= 1e-12
                    }),
                    "vertex {v:?} does not match any box corner"
                );
            }
            areas.push(rect_area(rect));
        }
        areas.sort_by(|a, b| a.total_cmp(b));
        assert_close(&areas, &[8.0, 8.0, 20.0, 20.0, 40.0, 40.0], 1e-12);
    }

    #[test]
    fn face_rectangles_planar_boxes_xy_xz_yz_return_one_rectangle() {
        let world = Frame {
            origin: [0.0, 0.0, 0.0],
            xaxis: [1.0, 0.0, 0.0],
            yaxis: [0.0, 1.0, 0.0],
            zaxis: [0.0, 0.0, 1.0],
        };
        // Flat 6x6 in XY at z=0 (e.g. circle r=3 centered at origin)
        let xy = face_rectangles([-3.0, -3.0, 0.0], [3.0, 3.0, 0.0], world, 1e-12).unwrap();
        assert_eq!(xy.count, 1);
        assert_close(&xy.rects[0][0], &xy.rects[0][4], 1e-12);
        assert_close(&[rect_area(&xy.rects[0])], &[36.0], 1e-12);
        for v in &xy.rects[0] {
            assert!(v[2].abs() <= 1e-12);
        }

        // Flat in XZ at y=2.5 (4 x 5)
        let xz = face_rectangles([0.0, 2.5, -1.0], [4.0, 2.5, 4.0], world, 1e-12).unwrap();
        assert_eq!(xz.count, 1);
        assert_close(&xz.rects[0][0], &xz.rects[0][4], 1e-12);
        assert_close(&[rect_area(&xz.rects[0])], &[20.0], 1e-12);
        for v in &xz.rects[0] {
            assert!((v[1] - 2.5).abs() <= 1e-12);
        }

        // Flat in YZ at x=-1.5 (3 x 7)
        let yz = face_rectangles([-1.5, 1.0, 2.0], [-1.5, 4.0, 9.0], world, 1e-12).unwrap();
        assert_eq!(yz.count, 1);
        assert_close(&yz.rects[0][0], &yz.rects[0][4], 1e-12);
        assert_close(&[rect_area(&yz.rects[0])], &[21.0], 1e-12);
        for v in &yz.rects[0] {
            assert!((v[0] - (-1.5)).abs() <= 1e-12);
        }
    }

    #[test]
    fn face_rectangles_rotated_cplane_frame_aligned() {
        let s = std::f64::consts::FRAC_1_SQRT_2;
        let frame = Frame {
            origin: [1.0, 2.0, 3.0],
            xaxis: [s, s, 0.0],
            yaxis: [-s, s, 0.0],
            zaxis: [0.0, 0.0, 1.0],
        };
        let min = [0.0, -1.0, 2.0];
        let max = [4.0, 2.0, 7.0]; // 4 x 3 x 5 in frame
        let res = face_rectangles(min, max, frame, 1e-12).unwrap();
        assert_eq!(res.count, 6);

        let mut areas = Vec::new();
        for rect in &res.rects[..res.count] {
            assert_close(&rect[0], &rect[4], 1e-12);
            // Project back into frame: every vertex must land on min/max boundary
            for v in rect {
                let d = [
                    v[0] - frame.origin[0],
                    v[1] - frame.origin[1],
                    v[2] - frame.origin[2],
                ];
                let u = dot(d, frame.xaxis);
                let vv = dot(d, frame.yaxis);
                let w = dot(d, frame.zaxis);
                assert!((u - min[0]).abs() <= 1e-12 || (u - max[0]).abs() <= 1e-12);
                assert!((vv - min[1]).abs() <= 1e-12 || (vv - max[1]).abs() <= 1e-12);
                assert!((w - min[2]).abs() <= 1e-12 || (w - max[2]).abs() <= 1e-12);
            }
            areas.push(rect_area(rect));
        }
        areas.sort_by(|a, b| a.total_cmp(b));
        assert_close(&areas, &[12.0, 12.0, 15.0, 15.0, 20.0, 20.0], 1e-12);
    }

    #[test]
    fn face_rectangles_degenerate_and_invalid_inputs() {
        let world = Frame {
            origin: [0.0, 0.0, 0.0],
            xaxis: [1.0, 0.0, 0.0],
            yaxis: [0.0, 1.0, 0.0],
            zaxis: [0.0, 0.0, 1.0],
        };
        // Line segment (2 zero extents) -> 0 rectangles
        assert_eq!(
            face_rectangles([0.0, 1.0, 2.0], [5.0, 1.0, 2.0], world, 1e-12)
                .unwrap()
                .count,
            0
        );
        // Single point (3 zero extents) -> 0 rectangles
        assert_eq!(
            face_rectangles([1.0, 2.0, 3.0], [1.0, 2.0, 3.0], world, 1e-12)
                .unwrap()
                .count,
            0
        );
        // Inverted bounds -> None
        assert!(face_rectangles([5.0, 0.0, 0.0], [1.0, 2.0, 3.0], world, 1e-12).is_none());
        // Negative / NaN tol -> None
        assert!(face_rectangles([0.0, 0.0, 0.0], [1.0, 2.0, 3.0], world, -1.0).is_none());
        assert!(face_rectangles([0.0, 0.0, 0.0], [1.0, 2.0, 3.0], world, f64::NAN).is_none());
    }

    #[test]
    fn face_rectangles_ffi_maybeuninit_overlap_and_error_guards() {
        use std::mem::MaybeUninit;

        let bounds = [0.0, 0.0, 0.0, 10.0, 4.0, 2.0];
        let frame9 = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let sentinel = f64::from_bits(0x7ff8_0000_0000_0017);
        let sentinel_count: usize = 0xDEAD_BEEF;

        // 1. MaybeUninit output buffers succeed without reading uninitialized memory
        let mut uninit_count = MaybeUninit::<usize>::uninit();
        let mut uninit_out = [MaybeUninit::<f64>::uninit(); 90];
        unsafe {
            assert_eq!(
                narwhal_pure_core_bounding_box_face_rectangles_v1(
                    bounds.as_ptr(),
                    frame9.as_ptr(),
                    0,
                    1e-12,
                    uninit_count.as_mut_ptr(),
                    uninit_out.as_mut_ptr().cast::<f64>(),
                    90
                ),
                OK
            );
            assert_eq!(uninit_count.assume_init(), 6);
            let mut vals = [0.0_f64; 90];
            for (i, slot) in uninit_out.iter().enumerate() {
                vals[i] = slot.assume_init();
            }
            assert!(vals.iter().all(|v| v.is_finite()));
        }

        // 2. Undersized capacity leaves sentinel outputs untouched
        let mut count = sentinel_count;
        let mut out90 = [sentinel; 90];
        unsafe {
            assert_eq!(
                narwhal_pure_core_bounding_box_face_rectangles_v1(
                    bounds.as_ptr(),
                    frame9.as_ptr(),
                    0,
                    1e-12,
                    &mut count,
                    out90.as_mut_ptr(),
                    89
                ),
                ERR_SIZE
            );
            assert_eq!(count, sentinel_count);
            assert!(out90.iter().all(|v| v.to_bits() == sentinel.to_bits()));

            // 3. Null pointers refused without touching outputs
            assert_eq!(
                narwhal_pure_core_bounding_box_face_rectangles_v1(
                    std::ptr::null(),
                    frame9.as_ptr(),
                    0,
                    1e-12,
                    &mut count,
                    out90.as_mut_ptr(),
                    90
                ),
                ERR_NULL
            );
            assert_eq!(
                narwhal_pure_core_bounding_box_face_rectangles_v1(
                    bounds.as_ptr(),
                    frame9.as_ptr(),
                    0,
                    1e-12,
                    std::ptr::null_mut(),
                    out90.as_mut_ptr(),
                    90
                ),
                ERR_NULL
            );
            assert_eq!(
                narwhal_pure_core_bounding_box_face_rectangles_v1(
                    bounds.as_ptr(),
                    frame9.as_ptr(),
                    0,
                    1e-12,
                    &mut count,
                    std::ptr::null_mut(),
                    90
                ),
                ERR_NULL
            );
            assert_eq!(count, sentinel_count);
            assert!(out90.iter().all(|v| v.to_bits() == sentinel.to_bits()));

            // 4. Pairwise overlap checks: input/output and output/output
            let mut overlap = [0.0_f64; 90];
            overlap[..6].copy_from_slice(&bounds);
            assert_eq!(
                narwhal_pure_core_bounding_box_face_rectangles_v1(
                    overlap.as_ptr(),
                    frame9.as_ptr(),
                    0,
                    1e-12,
                    &mut count,
                    overlap.as_mut_ptr(),
                    90
                ),
                ERR_NULL
            );
            let mut overlap_frame = [0.0_f64; 90];
            overlap_frame[..9].copy_from_slice(&frame9);
            assert_eq!(
                narwhal_pure_core_bounding_box_face_rectangles_v1(
                    bounds.as_ptr(),
                    overlap_frame.as_ptr(),
                    0,
                    1e-12,
                    &mut count,
                    overlap_frame.as_mut_ptr(),
                    90
                ),
                ERR_NULL
            );
            // out_rect_count overlapping output
            let mut shared = [0_usize; 128];
            assert_eq!(
                narwhal_pure_core_bounding_box_face_rectangles_v1(
                    bounds.as_ptr(),
                    frame9.as_ptr(),
                    0,
                    1e-12,
                    shared.as_mut_ptr(),
                    shared.as_mut_ptr().cast::<f64>(),
                    90
                ),
                ERR_NULL
            );

            // 5. Non-finite / bad tol / bad has_zaxis refused without writing outputs
            let bad_bounds = [0.0, f64::NAN, 0.0, 1.0, 1.0, 1.0];
            assert_eq!(
                narwhal_pure_core_bounding_box_face_rectangles_v1(
                    bad_bounds.as_ptr(),
                    frame9.as_ptr(),
                    0,
                    1e-12,
                    &mut count,
                    out90.as_mut_ptr(),
                    90
                ),
                ERR_INPUT
            );
            assert_eq!(
                narwhal_pure_core_bounding_box_face_rectangles_v1(
                    bounds.as_ptr(),
                    frame9.as_ptr(),
                    2,
                    1e-12,
                    &mut count,
                    out90.as_mut_ptr(),
                    90
                ),
                ERR_INPUT
            );
            assert_eq!(
                narwhal_pure_core_bounding_box_face_rectangles_v1(
                    bounds.as_ptr(),
                    frame9.as_ptr(),
                    0,
                    -1e-12,
                    &mut count,
                    out90.as_mut_ptr(),
                    90
                ),
                ERR_INPUT
            );
            assert_eq!(count, sentinel_count);
            assert!(out90.iter().all(|v| v.to_bits() == sentinel.to_bits()));
        }
    }
}
