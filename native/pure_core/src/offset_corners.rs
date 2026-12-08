//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Pure-core geometry for curve `Offset` corner styles (`Sharp`, `Chamfer`,
//! `Round`, `Smooth`), open-end caps (`Flat`, `Round`), `Loose` edit-point and
//! segment-independent offsets, and `Trim` inner-corner control.
//!
//! All geometric outputs are exact primitives (line segments, circular arcs
//! specified by start/mid/end on the exact circle, and degree-3 tangent cubic
//! Bezier spans) — never faceted polylines. Python owns only `rhino3dm` object
//! construction and command orchestration.

use crate::{checked_slice, raw_span_is_valid};
use std::mem::size_of;

pub const OK: i32 = 0;
pub const ERR_SHORT: i32 = 1;
pub const ERR_INVALID: i32 = -1;

pub const CORNER_SHARP: u32 = 0;
pub const CORNER_CHAMFER: u32 = 1;
pub const CORNER_ROUND: u32 = 2;
pub const CORNER_SMOOTH: u32 = 3;

pub const CAP_FLAT: u32 = 1;
pub const CAP_ROUND: u32 = 2;

pub const SEG_LINE: u32 = 0;
pub const SEG_ARC: u32 = 1;
pub const SEG_SMOOTH_BEZIER: u32 = 2;

/// OURS: Conservative admission cap to bound pure-core allocations against
/// malformed or hostile inputs.
pub const MAX_VERTS: usize = 1_048_576;

const EPS_LEN: f64 = 1e-12;
const EPS_TURN: f64 = 1e-12;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Vec3(pub f64, pub f64, pub f64);

impl Vec3 {
    #[inline]
    fn is_finite(self) -> bool {
        self.0.is_finite() && self.1.is_finite() && self.2.is_finite()
    }

    #[inline]
    fn add(self, other: Vec3) -> Vec3 {
        Vec3(self.0 + other.0, self.1 + other.1, self.2 + other.2)
    }

    #[inline]
    fn sub(self, other: Vec3) -> Vec3 {
        Vec3(self.0 - other.0, self.1 - other.1, self.2 - other.2)
    }

    #[inline]
    fn scale(self, s: f64) -> Vec3 {
        Vec3(self.0 * s, self.1 * s, self.2 * s)
    }

    #[inline]
    fn dot(self, other: Vec3) -> f64 {
        self.0 * other.0 + self.1 * other.1 + self.2 * other.2
    }

    #[inline]
    fn cross(self, other: Vec3) -> Vec3 {
        Vec3(
            self.1 * other.2 - self.2 * other.1,
            self.2 * other.0 - self.0 * other.2,
            self.0 * other.1 - self.1 * other.0,
        )
    }

    #[inline]
    fn norm(self) -> f64 {
        self.dot(self).sqrt()
    }

    #[inline]
    fn unit(self) -> Option<Vec3> {
        let m = self.norm();
        if !m.is_finite() || m <= EPS_LEN {
            return None;
        }
        let u = self.scale(1.0 / m);
        u.is_finite().then_some(u)
    }

    #[inline]
    fn dist(self, other: Vec3) -> f64 {
        self.sub(other).norm()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum OffsetSegment {
    Line(Vec3, Vec3),
    Arc { start: Vec3, mid: Vec3, end: Vec3 },
    SmoothBezier([Vec3; 4]),
}

impl OffsetSegment {
    fn kind(&self) -> u32 {
        match self {
            OffsetSegment::Line(_, _) => SEG_LINE,
            OffsetSegment::Arc { .. } => SEG_ARC,
            OffsetSegment::SmoothBezier(_) => SEG_SMOOTH_BEZIER,
        }
    }

    fn double_count(&self) -> usize {
        match self {
            OffsetSegment::Line(_, _) => 6,
            OffsetSegment::Arc { .. } => 9,
            OffsetSegment::SmoothBezier(_) => 12,
        }
    }

    fn push_doubles(&self, out: &mut Vec<f64>) {
        match *self {
            OffsetSegment::Line(a, b) => {
                out.extend_from_slice(&[a.0, a.1, a.2, b.0, b.1, b.2]);
            }
            OffsetSegment::Arc { start, mid, end } => {
                out.extend_from_slice(&[
                    start.0, start.1, start.2, mid.0, mid.1, mid.2, end.0, end.1, end.2,
                ]);
            }
            OffsetSegment::SmoothBezier(pts) => {
                for p in pts {
                    out.extend_from_slice(&[p.0, p.1, p.2]);
                }
            }
        }
    }
}

fn ranges_overlap<T, U>(a: *const T, a_len: usize, b: *const U, b_len: usize) -> bool {
    if a_len == 0 || b_len == 0 {
        return false;
    }
    let Some(a_bytes) = a_len.checked_mul(size_of::<T>()) else {
        return true;
    };
    let Some(b_bytes) = b_len.checked_mul(size_of::<U>()) else {
        return true;
    };
    let a0 = a as usize;
    let b0 = b as usize;
    let (Some(a1), Some(b1)) = (a0.checked_add(a_bytes), b0.checked_add(b_bytes)) else {
        return true;
    };
    a0 < b1 && b0 < a1
}

/// Exact line-line intersection in the plane perpendicular to `n`.
fn intersect_lines_in_plane(s0: Vec3, t0: Vec3, s1: Vec3, t1: Vec3, n: Vec3) -> Option<Vec3> {
    let denom = t0.cross(t1).dot(n);
    if !denom.is_finite() || denom.abs() <= EPS_TURN {
        return None;
    }
    let u = s1.sub(s0).cross(t1).dot(n) / denom;
    if !u.is_finite() {
        return None;
    }
    let p = s0.add(t0.scale(u));
    p.is_finite().then_some(p)
}

/// Build an exact degree-3 tangent Bezier segment connecting `e0` (unit
/// tangent `t0`) to `s1` (unit tangent `t1`), matching the reference CAD
/// application's "degree 3 tangent segment" description for `Corner=Smooth`.
///
/// OURS: symmetric tangent handle length `chord / 3` along `t0` and `-t1`.
/// Because `1/3 < 1/2 <= 1 / (2 * cos(theta / 2))` for every convex turn angle
/// `theta in (0, pi]`, `P1` and `P2` stay strictly inside the sharp-corner
/// hull while guaranteeing exact G1 tangent continuity at both ends.
fn build_smooth_corner(e0: Vec3, t0: Vec3, s1: Vec3, t1: Vec3) -> Option<OffsetSegment> {
    let chord = e0.dist(s1);
    if !chord.is_finite() || chord <= EPS_LEN {
        return None;
    }
    let handle = chord / 3.0;
    let p0 = e0;
    let p1 = e0.add(t0.scale(handle));
    let p2 = s1.sub(t1.scale(handle));
    let p3 = s1;
    let pts = [p0, p1, p2, p3];
    if pts.iter().any(|p| !p.is_finite()) {
        return None;
    }
    Some(OffsetSegment::SmoothBezier(pts))
}

/// Offset a planar polyline with exact corner geometry and inner-corner trim
/// control.
///
/// - `corner_style`: `CORNER_SHARP` (0), `CORNER_CHAMFER` (1), `CORNER_ROUND`
///   (2), `CORNER_SMOOTH` (3).
/// - `trim`: when `true`, concave (inner) corners are trimmed to their exact
///   line-line intersection; when `false`, inner offset segments retain their
///   untrimmed endpoints joined by a straight bridge segment (`OURS:`).
pub fn offset_polyline(
    raw_verts: &[Vec3],
    normal: Vec3,
    distance: f64,
    corner_style: u32,
    trim: bool,
    closed: bool,
) -> Option<Vec<OffsetSegment>> {
    if raw_verts.len() > MAX_VERTS || !distance.is_finite() || distance.abs() <= 1e-15 {
        return None;
    }
    if corner_style > CORNER_SMOOTH {
        return None;
    }
    if raw_verts.iter().any(|v| !v.is_finite()) || !normal.is_finite() {
        return None;
    }
    let n = normal.unit()?;

    let mut verts: Vec<Vec3> = raw_verts.to_vec();
    if closed && verts.len() >= 2 && verts[0].dist(*verts.last()?) < 1e-9 {
        verts.pop();
    }
    let m = verts.len();
    if (closed && m < 3) || (!closed && m < 2) {
        return None;
    }

    let ns = if closed { m } else { m - 1 };
    let mut dirs = Vec::with_capacity(ns);
    let mut seg_start = Vec::with_capacity(ns);
    let mut seg_end = Vec::with_capacity(ns);

    for i in 0..ns {
        let a = verts[i];
        let b = verts[(i + 1) % m];
        let t = b.sub(a).unit()?;
        let off_n = n.cross(t).unit()?;
        let shift = off_n.scale(distance);
        let s = a.add(shift);
        let e = b.add(shift);
        if !s.is_finite() || !e.is_finite() {
            return None;
        }
        dirs.push(t);
        seg_start.push(s);
        seg_end.push(e);
    }

    let corner_count = if closed { ns } else { ns - 1 };
    let mut fills: Vec<Option<OffsetSegment>> = vec![None; ns];

    for i in 0..corner_count {
        let j = (i + 1) % ns;
        let vertex = verts[(i + 1) % m];
        let t0 = dirs[i];
        let t1 = dirs[j];
        let e0 = seg_end[i];
        let s1 = seg_start[j];

        let turn = t0.cross(t1).dot(n);
        let cos_ang = t0.dot(t1);

        // Collinear forward continuation: no corner fill needed.
        if cos_ang > 1.0 - 1e-12 && e0.dist(s1) < 1e-9 {
            continue;
        }

        // Concave (inner) corner: turn * distance > 0.
        if turn * distance > EPS_TURN {
            if trim {
                if let Some(p) = intersect_lines_in_plane(seg_start[i], t0, seg_start[j], t1, n) {
                    seg_end[i] = p;
                    seg_start[j] = p;
                }
            } else if e0.dist(s1) > EPS_LEN {
                // OURS: Trim=No leaves inner offset segments untrimmed and
                // connects their full endpoints with a straight bridge segment.
                fills[i] = Some(OffsetSegment::Line(e0, s1));
            }
            continue;
        }

        // Convex (outer) corner (including 180-degree hairpin reversal).
        match corner_style {
            CORNER_SHARP => {
                if let Some(p) = intersect_lines_in_plane(seg_start[i], t0, seg_start[j], t1, n) {
                    seg_end[i] = p;
                    seg_start[j] = p;
                } else if e0.dist(s1) > EPS_LEN {
                    fills[i] = Some(OffsetSegment::Line(e0, s1));
                }
            }
            CORNER_CHAMFER => {
                if e0.dist(s1) > EPS_LEN {
                    fills[i] = Some(OffsetSegment::Line(e0, s1));
                }
            }
            CORNER_ROUND => {
                if e0.dist(s1) > EPS_LEN {
                    let r0 = e0.sub(vertex).unit()?;
                    let r1 = s1.sub(vertex).unit()?;
                    let sum = r0.add(r1);
                    let rmid = if sum.norm() > 1e-9 {
                        sum.unit()?
                    } else {
                        // 180-degree hairpin: semicircle bulges along incoming tangent.
                        t0
                    };
                    let mid = vertex.add(rmid.scale(distance.abs()));
                    if !mid.is_finite() {
                        return None;
                    }
                    fills[i] = Some(OffsetSegment::Arc {
                        start: e0,
                        mid,
                        end: s1,
                    });
                }
            }
            CORNER_SMOOTH => {
                if e0.dist(s1) > EPS_LEN {
                    fills[i] = Some(build_smooth_corner(e0, t0, s1, t1)?);
                }
            }
            _ => return None,
        }
    }

    let mut out = Vec::with_capacity(ns * 2);
    for i in 0..ns {
        let a = seg_start[i];
        let b = seg_end[i];
        if a.dist(b) > EPS_LEN || (ns == 1 && fills[i].is_none()) {
            out.push(OffsetSegment::Line(a, b));
        }
        if let Some(fill) = fills[i].take() {
            out.push(fill);
        }
    }

    if out.is_empty() {
        return None;
    }
    Some(out)
}

/// Compute an exact open-end cap (`CAP_FLAT` or `CAP_ROUND`) joining `p0` to
/// `p1` with outward tangent `outward_tangent`.
///
/// - `CAP_FLAT`: exact straight line segment `p0 -> p1`.
/// - `CAP_ROUND`: exact semicircle centered at `(p0 + p1) / 2` with radius
///   `||p1 - p0|| / 2`, bulging along the component of `outward_tangent`
///   perpendicular to `p1 - p0`.
pub fn offset_cap_segment(
    p0: Vec3,
    p1: Vec3,
    outward_tangent: Vec3,
    cap_style: u32,
) -> Option<OffsetSegment> {
    if !p0.is_finite() || !p1.is_finite() || !outward_tangent.is_finite() {
        return None;
    }
    let chord = p1.sub(p0);
    let chord_len = chord.norm();
    if !chord_len.is_finite() || chord_len <= EPS_LEN {
        return None;
    }
    match cap_style {
        CAP_FLAT => Some(OffsetSegment::Line(p0, p1)),
        CAP_ROUND => {
            let chord_dir = chord.unit()?;
            let tan = outward_tangent.unit()?;
            let perp = tan.sub(chord_dir.scale(tan.dot(chord_dir)));
            let perp_dir = perp.unit()?;
            let center = p0.add(p1).scale(0.5);
            let radius = 0.5 * chord_len;
            let mid = center.add(perp_dir.scale(radius));
            if !mid.is_finite() {
                return None;
            }
            Some(OffsetSegment::Arc {
                start: p0,
                mid,
                end: p1,
            })
        }
        _ => None,
    }
}

/// Offset each segment of a planar polyline independently (`Loose=Yes`),
/// letting segments break apart at corners (`Corner` and `Tolerance` unused).
///
/// Every output line segment remains strictly parallel to its source segment at
/// exact signed offset `distance` along `unit(normal x tangent)`.
pub fn offset_loose_polyline(
    raw_verts: &[Vec3],
    normal: Vec3,
    distance: f64,
    closed: bool,
) -> Option<Vec<OffsetSegment>> {
    if raw_verts.len() > MAX_VERTS || !distance.is_finite() || distance.abs() <= 1e-15 {
        return None;
    }
    if raw_verts.iter().any(|v| !v.is_finite()) || !normal.is_finite() {
        return None;
    }
    let n = normal.unit()?;

    let mut verts: Vec<Vec3> = raw_verts.to_vec();
    if closed && verts.len() >= 2 && verts[0].dist(*verts.last()?) < 1e-9 {
        verts.pop();
    }
    let m = verts.len();
    if (closed && m < 3) || (!closed && m < 2) {
        return None;
    }

    let ns = if closed { m } else { m - 1 };
    let mut out = Vec::with_capacity(ns);
    for i in 0..ns {
        let a = verts[i];
        let b = verts[(i + 1) % m];
        let t = b.sub(a).unit()?;
        let off_n = n.cross(t).unit()?;
        let shift = off_n.scale(distance);
        let s = a.add(shift);
        let e = b.add(shift);
        if !s.is_finite() || !e.is_finite() {
            return None;
        }
        out.push(OffsetSegment::Line(s, e));
    }
    Some(out)
}

/// Offset smooth NURBS control points along the in-plane curve normals at their
/// Greville edit-point tangents (`Loose=Yes`), preserving control-point count,
/// degree, weights, knot vector, and periodic/clamped seam closure.
pub fn offset_loose_points(
    points: &[Vec3],
    tangents: &[Vec3],
    normal: Vec3,
    distance: f64,
    closed: bool,
) -> Option<Vec<Vec3>> {
    let n_pts = points.len();
    if n_pts > MAX_VERTS || tangents.len() != n_pts || !distance.is_finite() || !normal.is_finite()
    {
        return None;
    }
    if (closed && n_pts < 3) || (!closed && n_pts < 2) {
        return None;
    }
    if points.iter().any(|p| !p.is_finite()) || tangents.iter().any(|t| !t.is_finite()) {
        return None;
    }
    let n = normal.unit()?;

    // Detect maximal periodic control-point wrap (e.g. overlap=1 for clamped
    // closed curves with P[0]==P[n-1], or overlap=degree for periodic NURBS
    // with P[0..d]==P[n-d..n]) so seam closure stays exact.
    let overlap = if closed {
        let mut found = 0usize;
        for k in (1..=(n_pts / 2)).rev() {
            if (0..k).all(|i| points[i].dist(points[n_pts - k + i]) < 1e-12) {
                found = k;
                break;
            }
        }
        found
    } else {
        0
    };
    let ring_len = n_pts - overlap;
    if closed && ring_len < 2 {
        return None;
    }

    let mut out = Vec::with_capacity(n_pts);
    let unique_count = if closed { ring_len } else { n_pts };
    for i in 0..unique_count {
        let t = tangents[i].unit()?;
        let off_n = n.cross(t).unit()?;
        let moved = points[i].add(off_n.scale(distance));
        if !moved.is_finite() {
            return None;
        }
        out.push(moved);
    }

    for i in 0..overlap {
        out.push(out[i]);
    }
    Some(out)
}

fn unpack_vec3s(flat: &[f64]) -> Option<Vec<Vec3>> {
    if !flat.len().is_multiple_of(3) {
        return None;
    }
    let mut pts = Vec::with_capacity(flat.len() / 3);
    for chunk in flat.chunks_exact(3) {
        let v = Vec3(chunk[0], chunk[1], chunk[2]);
        if !v.is_finite() {
            return None;
        }
        pts.push(v);
    }
    Some(pts)
}

/// C ABI: offset a planar polyline with `Sharp`/`Chamfer`/`Round`/`Smooth`
/// corners and `Trim` control.
///
/// # Safety
/// Caller must pass valid, disjoint buffers for all non-empty spans.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_offset_polyline_v1(
    verts: *const f64,
    vert_count: usize,
    normal: *const f64,
    distance: f64,
    corner_style: u32,
    trim: u32,
    closed: u32,
    out_kinds: *mut u32,
    kind_cap: usize,
    out_seg_count: *mut usize,
    out_points: *mut f64,
    point_double_cap: usize,
    out_point_doubles: *mut usize,
) -> i32 {
    if !(2..=MAX_VERTS).contains(&vert_count) || trim > 1 || closed > 1 {
        return ERR_INVALID;
    }
    let Some(vert_doubles) = vert_count.checked_mul(3) else {
        return ERR_INVALID;
    };
    if out_seg_count.is_null()
        || out_point_doubles.is_null()
        || !raw_span_is_valid(out_seg_count.cast_const(), 1)
        || !raw_span_is_valid(out_point_doubles.cast_const(), 1)
        || !raw_span_is_valid(out_kinds.cast_const(), kind_cap)
        || !raw_span_is_valid(out_points.cast_const(), point_double_cap)
    {
        return ERR_INVALID;
    }
    let Some(verts_slice) = (unsafe { checked_slice(verts, vert_doubles) }) else {
        return ERR_INVALID;
    };
    let Some(normal_slice) = (unsafe { checked_slice(normal, 3) }) else {
        return ERR_INVALID;
    };

    // Check all input-vs-output and output-vs-output overlaps before any writes.
    if ranges_overlap(verts, vert_doubles, out_kinds.cast_const(), kind_cap)
        || ranges_overlap(verts, vert_doubles, out_seg_count.cast_const(), 1)
        || ranges_overlap(
            verts,
            vert_doubles,
            out_points.cast_const(),
            point_double_cap,
        )
        || ranges_overlap(verts, vert_doubles, out_point_doubles.cast_const(), 1)
        || ranges_overlap(normal, 3, out_kinds.cast_const(), kind_cap)
        || ranges_overlap(normal, 3, out_seg_count.cast_const(), 1)
        || ranges_overlap(normal, 3, out_points.cast_const(), point_double_cap)
        || ranges_overlap(normal, 3, out_point_doubles.cast_const(), 1)
        || ranges_overlap(
            out_kinds.cast_const(),
            kind_cap,
            out_seg_count.cast_const(),
            1,
        )
        || ranges_overlap(
            out_kinds.cast_const(),
            kind_cap,
            out_points.cast_const(),
            point_double_cap,
        )
        || ranges_overlap(
            out_kinds.cast_const(),
            kind_cap,
            out_point_doubles.cast_const(),
            1,
        )
        || ranges_overlap(
            out_seg_count.cast_const(),
            1,
            out_points.cast_const(),
            point_double_cap,
        )
        || ranges_overlap(
            out_seg_count.cast_const(),
            1,
            out_point_doubles.cast_const(),
            1,
        )
        || ranges_overlap(
            out_points.cast_const(),
            point_double_cap,
            out_point_doubles.cast_const(),
            1,
        )
    {
        return ERR_INVALID;
    }

    let Some(pts) = unpack_vec3s(verts_slice) else {
        return ERR_INVALID;
    };
    let n = Vec3(normal_slice[0], normal_slice[1], normal_slice[2]);
    let Some(segs) = offset_polyline(&pts, n, distance, corner_style, trim != 0, closed != 0)
    else {
        return ERR_INVALID;
    };

    let needed_segs = segs.len();
    let needed_doubles: usize = segs.iter().map(OffsetSegment::double_count).sum();
    unsafe {
        out_seg_count.write(needed_segs);
        out_point_doubles.write(needed_doubles);
    }
    if kind_cap < needed_segs || point_double_cap < needed_doubles {
        return ERR_SHORT;
    }

    let mut kinds = Vec::with_capacity(needed_segs);
    let mut flat_points = Vec::with_capacity(needed_doubles);
    for seg in &segs {
        kinds.push(seg.kind());
        seg.push_doubles(&mut flat_points);
    }
    unsafe {
        std::ptr::copy_nonoverlapping(kinds.as_ptr(), out_kinds, needed_segs);
        std::ptr::copy_nonoverlapping(flat_points.as_ptr(), out_points, needed_doubles);
    }
    OK
}

/// C ABI: compute an exact open-end cap (`CAP_FLAT` or `CAP_ROUND`).
///
/// # Safety
/// Caller must pass valid, disjoint buffers for all non-empty spans.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_offset_cap_v1(
    p0: *const f64,
    p1: *const f64,
    outward_tangent: *const f64,
    cap_style: u32,
    out_kind: *mut u32,
    out_points: *mut f64,
    point_double_cap: usize,
    out_point_doubles: *mut usize,
) -> i32 {
    if out_kind.is_null()
        || out_point_doubles.is_null()
        || !raw_span_is_valid(out_kind.cast_const(), 1)
        || !raw_span_is_valid(out_point_doubles.cast_const(), 1)
        || !raw_span_is_valid(out_points.cast_const(), point_double_cap)
    {
        return ERR_INVALID;
    }
    let Some(s0) = (unsafe { checked_slice(p0, 3) }) else {
        return ERR_INVALID;
    };
    let Some(s1) = (unsafe { checked_slice(p1, 3) }) else {
        return ERR_INVALID;
    };
    let Some(st) = (unsafe { checked_slice(outward_tangent, 3) }) else {
        return ERR_INVALID;
    };

    if ranges_overlap(p0, 3, out_kind.cast_const(), 1)
        || ranges_overlap(p0, 3, out_points.cast_const(), point_double_cap)
        || ranges_overlap(p0, 3, out_point_doubles.cast_const(), 1)
        || ranges_overlap(p1, 3, out_kind.cast_const(), 1)
        || ranges_overlap(p1, 3, out_points.cast_const(), point_double_cap)
        || ranges_overlap(p1, 3, out_point_doubles.cast_const(), 1)
        || ranges_overlap(outward_tangent, 3, out_kind.cast_const(), 1)
        || ranges_overlap(
            outward_tangent,
            3,
            out_points.cast_const(),
            point_double_cap,
        )
        || ranges_overlap(outward_tangent, 3, out_point_doubles.cast_const(), 1)
        || ranges_overlap(
            out_kind.cast_const(),
            1,
            out_points.cast_const(),
            point_double_cap,
        )
        || ranges_overlap(out_kind.cast_const(), 1, out_point_doubles.cast_const(), 1)
        || ranges_overlap(
            out_points.cast_const(),
            point_double_cap,
            out_point_doubles.cast_const(),
            1,
        )
    {
        return ERR_INVALID;
    }

    let Some(seg) = offset_cap_segment(
        Vec3(s0[0], s0[1], s0[2]),
        Vec3(s1[0], s1[1], s1[2]),
        Vec3(st[0], st[1], st[2]),
        cap_style,
    ) else {
        return ERR_INVALID;
    };

    let needed = seg.double_count();
    unsafe {
        out_kind.write(seg.kind());
        out_point_doubles.write(needed);
    }
    if point_double_cap < needed {
        return ERR_SHORT;
    }
    let mut flat = Vec::with_capacity(needed);
    seg.push_doubles(&mut flat);
    unsafe {
        std::ptr::copy_nonoverlapping(flat.as_ptr(), out_points, needed);
    }
    OK
}

/// C ABI: offset each segment of a planar polyline independently (`Loose=Yes`),
/// letting segments break apart at corners.
///
/// # Safety
/// Caller must pass valid, disjoint buffers for all non-empty spans.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_offset_loose_polyline_v1(
    verts: *const f64,
    vert_count: usize,
    normal: *const f64,
    distance: f64,
    closed: u32,
    out_points: *mut f64,
    point_double_cap: usize,
    out_point_doubles: *mut usize,
) -> i32 {
    if !(2..=MAX_VERTS).contains(&vert_count) || closed > 1 {
        return ERR_INVALID;
    }
    let Some(vert_doubles) = vert_count.checked_mul(3) else {
        return ERR_INVALID;
    };
    if out_point_doubles.is_null()
        || !raw_span_is_valid(out_point_doubles.cast_const(), 1)
        || !raw_span_is_valid(out_points.cast_const(), point_double_cap)
    {
        return ERR_INVALID;
    }
    let Some(verts_slice) = (unsafe { checked_slice(verts, vert_doubles) }) else {
        return ERR_INVALID;
    };
    let Some(normal_slice) = (unsafe { checked_slice(normal, 3) }) else {
        return ERR_INVALID;
    };

    if ranges_overlap(
        verts,
        vert_doubles,
        out_points.cast_const(),
        point_double_cap,
    ) || ranges_overlap(verts, vert_doubles, out_point_doubles.cast_const(), 1)
        || ranges_overlap(normal, 3, out_points.cast_const(), point_double_cap)
        || ranges_overlap(normal, 3, out_point_doubles.cast_const(), 1)
        || ranges_overlap(
            out_points.cast_const(),
            point_double_cap,
            out_point_doubles.cast_const(),
            1,
        )
    {
        return ERR_INVALID;
    }

    let Some(pts) = unpack_vec3s(verts_slice) else {
        return ERR_INVALID;
    };
    let n = Vec3(normal_slice[0], normal_slice[1], normal_slice[2]);
    let Some(segs) = offset_loose_polyline(&pts, n, distance, closed != 0) else {
        return ERR_INVALID;
    };

    let needed_doubles = segs.len() * 6;
    unsafe {
        out_point_doubles.write(needed_doubles);
    }
    if point_double_cap < needed_doubles {
        return ERR_SHORT;
    }

    let mut flat_points = Vec::with_capacity(needed_doubles);
    for seg in &segs {
        seg.push_doubles(&mut flat_points);
    }
    unsafe {
        std::ptr::copy_nonoverlapping(flat_points.as_ptr(), out_points, needed_doubles);
    }
    OK
}

/// C ABI: offset smooth NURBS control points along Greville edit-point offset
/// normals (`Loose=Yes`).
///
/// # Safety
/// Caller must pass valid, disjoint buffers for all non-empty spans.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_offset_loose_points_v1(
    points: *const f64,
    tangents: *const f64,
    point_count: usize,
    normal: *const f64,
    distance: f64,
    closed: u32,
    out_points: *mut f64,
    out_double_cap: usize,
    out_doubles: *mut usize,
) -> i32 {
    if !(2..=MAX_VERTS).contains(&point_count) || closed > 1 {
        return ERR_INVALID;
    }
    let Some(in_doubles) = point_count.checked_mul(3) else {
        return ERR_INVALID;
    };
    if out_doubles.is_null()
        || !raw_span_is_valid(out_doubles.cast_const(), 1)
        || !raw_span_is_valid(out_points.cast_const(), out_double_cap)
    {
        return ERR_INVALID;
    }
    let Some(pts_slice) = (unsafe { checked_slice(points, in_doubles) }) else {
        return ERR_INVALID;
    };
    let Some(tans_slice) = (unsafe { checked_slice(tangents, in_doubles) }) else {
        return ERR_INVALID;
    };
    let Some(normal_slice) = (unsafe { checked_slice(normal, 3) }) else {
        return ERR_INVALID;
    };

    if ranges_overlap(points, in_doubles, out_points.cast_const(), out_double_cap)
        || ranges_overlap(points, in_doubles, out_doubles.cast_const(), 1)
        || ranges_overlap(
            tangents,
            in_doubles,
            out_points.cast_const(),
            out_double_cap,
        )
        || ranges_overlap(tangents, in_doubles, out_doubles.cast_const(), 1)
        || ranges_overlap(normal, 3, out_points.cast_const(), out_double_cap)
        || ranges_overlap(normal, 3, out_doubles.cast_const(), 1)
        || ranges_overlap(
            out_points.cast_const(),
            out_double_cap,
            out_doubles.cast_const(),
            1,
        )
    {
        return ERR_INVALID;
    }

    let Some(pts) = unpack_vec3s(pts_slice) else {
        return ERR_INVALID;
    };
    let Some(tans) = unpack_vec3s(tans_slice) else {
        return ERR_INVALID;
    };
    let n = Vec3(normal_slice[0], normal_slice[1], normal_slice[2]);
    let Some(moved) = offset_loose_points(&pts, &tans, n, distance, closed != 0) else {
        return ERR_INVALID;
    };

    let needed = moved.len() * 3;
    unsafe {
        out_doubles.write(needed);
    }
    if out_double_cap < needed {
        return ERR_SHORT;
    }
    let mut flat = Vec::with_capacity(needed);
    for p in moved {
        flat.extend_from_slice(&[p.0, p.1, p.2]);
    }
    unsafe {
        std::ptr::copy_nonoverlapping(flat.as_ptr(), out_points, needed);
    }
    OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    const Z: Vec3 = Vec3(0.0, 0.0, 1.0);

    #[test]
    fn round_corner_on_convex_l_polyline_is_exact_arc() {
        // L-shape turning left at (4,0,0); distance = -1 offsets to outside (+X, -Y).
        let verts = [
            Vec3(0.0, 0.0, 0.0),
            Vec3(4.0, 0.0, 0.0),
            Vec3(4.0, 4.0, 0.0),
        ];
        let segs = offset_polyline(&verts, Z, -1.0, CORNER_ROUND, true, false).unwrap();
        assert_eq!(segs.len(), 3);
        let corner = Vec3(4.0, 0.0, 0.0);
        match segs[1] {
            OffsetSegment::Arc { start, mid, end } => {
                assert!((start.dist(corner) - 1.0).abs() < 1e-12);
                assert!((mid.dist(corner) - 1.0).abs() < 1e-12);
                assert!((end.dist(corner) - 1.0).abs() < 1e-12);
                assert!(start.dist(Vec3(4.0, -1.0, 0.0)) < 1e-12);
                assert!(end.dist(Vec3(5.0, 0.0, 0.0)) < 1e-12);
                let s2 = std::f64::consts::FRAC_1_SQRT_2;
                assert!(mid.dist(Vec3(4.0 + s2, -s2, 0.0)) < 1e-12);
            }
            _ => panic!("expected exact arc at convex Round corner"),
        }
    }

    #[test]
    fn concave_corner_keeps_sharp_intersection_even_for_round() {
        // Same L-shape; distance = +1 offsets to inside (concave corner at (4,0,0)).
        let verts = [
            Vec3(0.0, 0.0, 0.0),
            Vec3(4.0, 0.0, 0.0),
            Vec3(4.0, 4.0, 0.0),
        ];
        let segs = offset_polyline(&verts, Z, 1.0, CORNER_ROUND, true, false).unwrap();
        assert_eq!(segs.len(), 2);
        match (segs[0].clone(), segs[1].clone()) {
            (OffsetSegment::Line(a0, b0), OffsetSegment::Line(a1, b1)) => {
                assert!(a0.dist(Vec3(0.0, 1.0, 0.0)) < 1e-12);
                assert!(b0.dist(Vec3(3.0, 1.0, 0.0)) < 1e-12);
                assert!(a1.dist(Vec3(3.0, 1.0, 0.0)) < 1e-12);
                assert!(b1.dist(Vec3(3.0, 4.0, 0.0)) < 1e-12);
            }
            _ => panic!("expected Sharp trimmed lines at concave corner"),
        }
    }

    #[test]
    fn trim_false_keeps_untrimmed_inner_corner_segments() {
        let verts = [
            Vec3(0.0, 0.0, 0.0),
            Vec3(4.0, 0.0, 0.0),
            Vec3(4.0, 4.0, 0.0),
        ];
        let segs = offset_polyline(&verts, Z, 1.0, CORNER_SHARP, false, false).unwrap();
        assert_eq!(segs.len(), 3);
        match (&segs[0], &segs[1], &segs[2]) {
            (
                OffsetSegment::Line(a0, b0),
                OffsetSegment::Line(c0, c1),
                OffsetSegment::Line(a1, b1),
            ) => {
                assert!(a0.dist(Vec3(0.0, 1.0, 0.0)) < 1e-12);
                assert!(b0.dist(Vec3(4.0, 1.0, 0.0)) < 1e-12);
                assert!(c0.dist(Vec3(4.0, 1.0, 0.0)) < 1e-12);
                assert!(c1.dist(Vec3(3.0, 0.0, 0.0)) < 1e-12);
                assert!(a1.dist(Vec3(3.0, 0.0, 0.0)) < 1e-12);
                assert!(b1.dist(Vec3(3.0, 4.0, 0.0)) < 1e-12);
            }
            _ => panic!("expected untrimmed lines + bridge for Trim=No"),
        }
    }

    #[test]
    fn sharp_corner_open_and_closed_exact_literal_coords() {
        // Open L-shape (0,0)-(4,0)-(4,4): outer d=-1 meets at (5,-1,0); inner d=+1 meets at (3,1,0).
        let verts = [
            Vec3(0.0, 0.0, 0.0),
            Vec3(4.0, 0.0, 0.0),
            Vec3(4.0, 4.0, 0.0),
        ];
        let outer = offset_polyline(&verts, Z, -1.0, CORNER_SHARP, true, false).unwrap();
        assert_eq!(outer.len(), 2);
        match (&outer[0], &outer[1]) {
            (OffsetSegment::Line(a0, b0), OffsetSegment::Line(a1, b1)) => {
                assert!(a0.dist(Vec3(0.0, -1.0, 0.0)) < 1e-12);
                assert!(b0.dist(Vec3(5.0, -1.0, 0.0)) < 1e-12);
                assert!(a1.dist(Vec3(5.0, -1.0, 0.0)) < 1e-12);
                assert!(b1.dist(Vec3(5.0, 4.0, 0.0)) < 1e-12);
            }
            _ => panic!("expected Sharp outer lines"),
        }

        // Closed square (0,0)-(4,0)-(4,4)-(0,4): outer d=-1 -> (-1,-1)-(5,-1)-(5,5)-(-1,5).
        let sq = [
            Vec3(0.0, 0.0, 0.0),
            Vec3(4.0, 0.0, 0.0),
            Vec3(4.0, 4.0, 0.0),
            Vec3(0.0, 4.0, 0.0),
            Vec3(0.0, 0.0, 0.0),
        ];
        let sq_out = offset_polyline(&sq, Z, -1.0, CORNER_SHARP, true, true).unwrap();
        assert_eq!(sq_out.len(), 4);
        let expected = [
            (Vec3(-1.0, -1.0, 0.0), Vec3(5.0, -1.0, 0.0)),
            (Vec3(5.0, -1.0, 0.0), Vec3(5.0, 5.0, 0.0)),
            (Vec3(5.0, 5.0, 0.0), Vec3(-1.0, 5.0, 0.0)),
            (Vec3(-1.0, 5.0, 0.0), Vec3(-1.0, -1.0, 0.0)),
        ];
        for (seg, (ea, eb)) in sq_out.iter().zip(expected.iter()) {
            match seg {
                OffsetSegment::Line(a, b) => {
                    assert!(a.dist(*ea) < 1e-12);
                    assert!(b.dist(*eb) < 1e-12);
                }
                _ => panic!("expected Sharp closed square lines"),
            }
        }
    }

    #[test]
    fn smooth_corner_has_exact_g1_degree3_tangents() {
        let verts = [
            Vec3(0.0, 0.0, 0.0),
            Vec3(4.0, 0.0, 0.0),
            Vec3(4.0, 4.0, 0.0),
        ];
        let segs = offset_polyline(&verts, Z, -1.0, CORNER_SMOOTH, true, false).unwrap();
        assert_eq!(segs.len(), 3);
        match segs[1] {
            OffsetSegment::SmoothBezier(p) => {
                assert!(p[0].dist(Vec3(4.0, -1.0, 0.0)) < 1e-12);
                assert!(p[3].dist(Vec3(5.0, 0.0, 0.0)) < 1e-12);
                // G1 tangent at start: P1 - P0 strictly along +X with length chord/3
                let expected_handle = std::f64::consts::SQRT_2 / 3.0;
                let d01 = p[1].sub(p[0]);
                assert!(d01.cross(Vec3(1.0, 0.0, 0.0)).norm() < 1e-12);
                assert!((d01.norm() - expected_handle).abs() < 1e-12);
                // G1 tangent at end: P3 - P2 strictly along +Y with length chord/3
                let d23 = p[3].sub(p[2]);
                assert!(d23.cross(Vec3(0.0, 1.0, 0.0)).norm() < 1e-12);
                assert!((d23.norm() - expected_handle).abs() < 1e-12);
            }
            _ => panic!("expected degree-3 SmoothBezier at convex Smooth corner"),
        }
    }

    #[test]
    fn cap_flat_and_round_produce_exact_line_and_semicircle() {
        let p0 = Vec3(4.0, 0.0, 0.0);
        let p1 = Vec3(4.0, 2.0, 0.0);
        let tan = Vec3(1.0, 0.0, 0.0);
        assert_eq!(
            offset_cap_segment(p0, p1, tan, CAP_FLAT),
            Some(OffsetSegment::Line(p0, p1))
        );
        match offset_cap_segment(p0, p1, tan, CAP_ROUND).unwrap() {
            OffsetSegment::Arc { start, mid, end } => {
                let center = Vec3(4.0, 1.0, 0.0);
                assert!(start.dist(p0) < 1e-12);
                assert!(end.dist(p1) < 1e-12);
                assert!(mid.dist(Vec3(5.0, 1.0, 0.0)) < 1e-12);
                assert!((mid.dist(center) - 1.0).abs() < 1e-12);
            }
            _ => panic!("expected semicircle arc for CAP_ROUND"),
        }
    }

    #[test]
    fn loose_polyline_offsets_segments_independently_and_breaks_corners() {
        // Polyline (0,0)-(4,0)-(4,4) with d=+1:
        // seg 0 -> (0,1)->(4,1), seg 1 -> (3,0)->(3,4) (parallel to source, broken at corner).
        let verts = [
            Vec3(0.0, 0.0, 0.0),
            Vec3(4.0, 0.0, 0.0),
            Vec3(4.0, 4.0, 0.0),
        ];
        let segs = offset_loose_polyline(&verts, Z, 1.0, false).unwrap();
        assert_eq!(segs.len(), 2);
        match (&segs[0], &segs[1]) {
            (OffsetSegment::Line(a0, b0), OffsetSegment::Line(a1, b1)) => {
                assert!(a0.dist(Vec3(0.0, 1.0, 0.0)) < 1e-12);
                assert!(b0.dist(Vec3(4.0, 1.0, 0.0)) < 1e-12);
                assert!(a1.dist(Vec3(3.0, 0.0, 0.0)) < 1e-12);
                assert!(b1.dist(Vec3(3.0, 4.0, 0.0)) < 1e-12);
            }
            _ => panic!("expected independent line segments for Loose polyline"),
        }
    }

    #[test]
    fn loose_points_preserve_count_and_closed_seam() {
        let open = [
            Vec3(0.0, 0.0, 0.0),
            Vec3(2.0, 0.0, 0.0),
            Vec3(4.0, 0.0, 0.0),
        ];
        let open_tans = [
            Vec3(1.0, 0.0, 0.0),
            Vec3(1.0, 0.0, 0.0),
            Vec3(1.0, 0.0, 0.0),
        ];
        let moved = offset_loose_points(&open, &open_tans, Z, 1.5, false).unwrap();
        assert_eq!(moved.len(), 3);
        for (orig, off) in open.iter().zip(moved.iter()) {
            assert!(off.dist(Vec3(orig.0, 1.5, 0.0)) < 1e-12);
        }

        // Periodic cubic closed NURBS: 14 unique CVs + 3 wrapped CVs (total 17).
        let mut periodic = Vec::with_capacity(17);
        let mut periodic_tans = Vec::with_capacity(17);
        for i in 0..14 {
            let ang = std::f64::consts::TAU * (i as f64) / 14.0;
            let r = 3.0 + 0.4 * (3.0 * ang).cos();
            periodic.push(Vec3(r * ang.cos(), r * ang.sin(), 0.0));
            periodic_tans.push(Vec3(-ang.sin(), ang.cos(), 0.0));
        }
        for i in 0..3 {
            periodic.push(periodic[i]);
            periodic_tans.push(periodic_tans[i]);
        }
        let moved_periodic = offset_loose_points(&periodic, &periodic_tans, Z, -0.5, true).unwrap();
        assert_eq!(moved_periodic.len(), 17);
        for i in 0..3 {
            assert_eq!(moved_periodic[i], moved_periodic[14 + i]);
        }
    }

    #[test]
    fn ffi_polyline_maybeuninit_short_ok_and_overlap_checks() {
        let verts = [0.0, 0.0, 0.0, 4.0, 0.0, 0.0, 4.0, 4.0, 0.0];
        let normal = [0.0, 0.0, 1.0];
        let mut seg_count = MaybeUninit::<usize>::uninit();
        let mut point_doubles = MaybeUninit::<usize>::uninit();

        // Size query (ERR_SHORT) with null outputs
        let rc_short = unsafe {
            narwhal_pure_core_offset_polyline_v1(
                verts.as_ptr(),
                3,
                normal.as_ptr(),
                -1.0,
                CORNER_ROUND,
                1,
                0,
                std::ptr::null_mut(),
                0,
                seg_count.as_mut_ptr(),
                std::ptr::null_mut(),
                0,
                point_doubles.as_mut_ptr(),
            )
        };
        assert_eq!(rc_short, ERR_SHORT);
        let needed_segs = unsafe { seg_count.assume_init() };
        let needed_doubles = unsafe { point_doubles.assume_init() };
        assert_eq!(needed_segs, 3);
        assert_eq!(needed_doubles, 6 + 9 + 6);

        // Full OK write into MaybeUninit buffers
        let mut kinds = [MaybeUninit::<u32>::uninit(); 3];
        let mut points = [MaybeUninit::<f64>::uninit(); 21];
        let rc_ok = unsafe {
            narwhal_pure_core_offset_polyline_v1(
                verts.as_ptr(),
                3,
                normal.as_ptr(),
                -1.0,
                CORNER_ROUND,
                1,
                0,
                kinds.as_mut_ptr().cast::<u32>(),
                kinds.len(),
                seg_count.as_mut_ptr(),
                points.as_mut_ptr().cast::<f64>(),
                points.len(),
                point_doubles.as_mut_ptr(),
            )
        };
        assert_eq!(rc_ok, OK);
        let k0 = unsafe { kinds[0].assume_init() };
        let k1 = unsafe { kinds[1].assume_init() };
        let k2 = unsafe { kinds[2].assume_init() };
        assert_eq!([k0, k1, k2], [SEG_LINE, SEG_ARC, SEG_LINE]);

        // Overlap rejection: aliasing verts with out_points
        let mut aliased = [0.0, 0.0, 0.0, 4.0, 0.0, 0.0, 4.0, 4.0, 0.0];
        let mut kinds_ok = [0u32; 3];
        let mut sc = 999usize;
        let mut pd = 888usize;
        let rc_overlap = unsafe {
            narwhal_pure_core_offset_polyline_v1(
                aliased.as_ptr(),
                3,
                normal.as_ptr(),
                -1.0,
                CORNER_ROUND,
                1,
                0,
                kinds_ok.as_mut_ptr(),
                kinds_ok.len(),
                &mut sc,
                aliased.as_mut_ptr(),
                aliased.len(),
                &mut pd,
            )
        };
        assert_eq!(rc_overlap, ERR_INVALID);
        assert_eq!(sc, 999);
        assert_eq!(pd, 888);
    }

    #[test]
    fn ffi_cap_and_loose_maybeuninit_and_overlap_checks() {
        let p0 = [4.0, 0.0, 0.0];
        let p1 = [4.0, 2.0, 0.0];
        let tan = [1.0, 0.0, 0.0];
        let mut kind = MaybeUninit::<u32>::uninit();
        let mut doubles = MaybeUninit::<usize>::uninit();
        let mut pts = [MaybeUninit::<f64>::uninit(); 9];

        let rc_short = unsafe {
            narwhal_pure_core_offset_cap_v1(
                p0.as_ptr(),
                p1.as_ptr(),
                tan.as_ptr(),
                CAP_ROUND,
                kind.as_mut_ptr(),
                std::ptr::null_mut(),
                0,
                doubles.as_mut_ptr(),
            )
        };
        assert_eq!(rc_short, ERR_SHORT);
        assert_eq!(unsafe { kind.assume_init() }, SEG_ARC);
        assert_eq!(unsafe { doubles.assume_init() }, 9);

        let rc_ok = unsafe {
            narwhal_pure_core_offset_cap_v1(
                p0.as_ptr(),
                p1.as_ptr(),
                tan.as_ptr(),
                CAP_ROUND,
                kind.as_mut_ptr(),
                pts.as_mut_ptr().cast::<f64>(),
                pts.len(),
                doubles.as_mut_ptr(),
            )
        };
        assert_eq!(rc_ok, OK);
        let mid_x = unsafe { pts[3].assume_init() };
        assert!((mid_x - 5.0).abs() < 1e-12);

        // Loose polyline MaybeUninit + overlap check
        let lp_verts = [0.0, 0.0, 0.0, 4.0, 0.0, 0.0, 4.0, 4.0, 0.0];
        let normal = [0.0, 0.0, 1.0];
        let mut lp_len = MaybeUninit::<usize>::uninit();
        let mut lp_out = [MaybeUninit::<f64>::uninit(); 12];
        let rc_lp_short = unsafe {
            narwhal_pure_core_offset_loose_polyline_v1(
                lp_verts.as_ptr(),
                3,
                normal.as_ptr(),
                1.0,
                0,
                std::ptr::null_mut(),
                0,
                lp_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc_lp_short, ERR_SHORT);
        assert_eq!(unsafe { lp_len.assume_init() }, 12);

        let rc_lp_ok = unsafe {
            narwhal_pure_core_offset_loose_polyline_v1(
                lp_verts.as_ptr(),
                3,
                normal.as_ptr(),
                1.0,
                0,
                lp_out.as_mut_ptr().cast::<f64>(),
                lp_out.len(),
                lp_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc_lp_ok, OK);
        assert!((unsafe { lp_out[3].assume_init() } - 4.0).abs() < 1e-12);
        assert!((unsafe { lp_out[4].assume_init() } - 1.0).abs() < 1e-12);
        assert!((unsafe { lp_out[6].assume_init() } - 3.0).abs() < 1e-12);
        assert!((unsafe { lp_out[7].assume_init() } - 0.0).abs() < 1e-12);

        // Loose points MaybeUninit + overlap check
        let in_pts = [0.0, 0.0, 0.0, 4.0, 0.0, 0.0];
        let in_tans = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
        let mut out_len = MaybeUninit::<usize>::uninit();
        let mut out_pts = [MaybeUninit::<f64>::uninit(); 6];
        let rc_l_short = unsafe {
            narwhal_pure_core_offset_loose_points_v1(
                in_pts.as_ptr(),
                in_tans.as_ptr(),
                2,
                normal.as_ptr(),
                1.0,
                0,
                std::ptr::null_mut(),
                0,
                out_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc_l_short, ERR_SHORT);
        assert_eq!(unsafe { out_len.assume_init() }, 6);

        let rc_l_ok = unsafe {
            narwhal_pure_core_offset_loose_points_v1(
                in_pts.as_ptr(),
                in_tans.as_ptr(),
                2,
                normal.as_ptr(),
                1.0,
                0,
                out_pts.as_mut_ptr().cast::<f64>(),
                out_pts.len(),
                out_len.as_mut_ptr(),
            )
        };
        assert_eq!(rc_l_ok, OK);
        assert!((unsafe { out_pts[1].assume_init() } - 1.0).abs() < 1e-12);

        let mut alias = [0.0, 0.0, 0.0, 4.0, 0.0, 0.0];
        let mut len_guard = 123usize;
        let rc_l_overlap = unsafe {
            narwhal_pure_core_offset_loose_points_v1(
                alias.as_ptr(),
                in_tans.as_ptr(),
                2,
                normal.as_ptr(),
                1.0,
                0,
                alias.as_mut_ptr(),
                alias.len(),
                &mut len_guard,
            )
        };
        assert_eq!(rc_l_overlap, ERR_INVALID);
        assert_eq!(len_guard, 123);
    }
}
