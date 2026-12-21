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
use crate::detmath::DetMath;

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

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PolycurveSegment {
    Line { start: Vec3, end: Vec3 },
    Arc { start: Vec3, mid: Vec3, end: Vec3 },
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
/// OURS: Issue #500 end-tangent length rule — inner control points `P1, P2` lie
/// on the incoming and outgoing offset tangent lines at
/// `h = (4/3) * tan(theta / 4) * |distance|` from `e0` and `s1` respectively,
/// matching the circular arc's cubic Bezier tangent length for turn angle
/// `theta in (0, pi]`. Guards collinear (`theta <= EPS_TURN`) and degenerate
/// (`chord <= EPS_LEN`, `|distance| <= 1e-15`) inputs by returning `None`, and
/// handles 180-degree hairpins cleanly (`theta = pi => h = (4/3) * |distance|`).
pub fn build_smooth_corner(
    e0: Vec3,
    t0: Vec3,
    s1: Vec3,
    t1: Vec3,
    distance: f64,
) -> Option<OffsetSegment> {
    if !e0.is_finite() || !s1.is_finite() || !t0.is_finite() || !t1.is_finite() {
        return None;
    }
    let radius = distance.abs();
    if !radius.is_finite() || radius <= 1e-15 {
        return None;
    }
    let t0 = t0.unit()?;
    let t1 = t1.unit()?;
    let chord = e0.dist(s1);
    if !chord.is_finite() || chord <= EPS_LEN {
        return None;
    }
    let cos_ang = t0.dot(t1).clamp(-1.0, 1.0);
    let sin_ang = t0.cross(t1).norm();
    let theta = sin_ang.datan2(cos_ang).clamp(0.0, std::f64::consts::PI);
    if !theta.is_finite() || theta <= EPS_TURN {
        return None;
    }
    let quarter_theta = (0.25 * theta).clamp(0.0, std::f64::consts::FRAC_PI_4);
    let handle = (4.0 / 3.0) * quarter_theta.dtan() * radius;
    if !handle.is_finite() || handle <= EPS_LEN {
        return None;
    }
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
                    fills[i] = Some(build_smooth_corner(e0, t0, s1, t1, distance)?);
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

/// Reconstruct an exact planar circular arc from three distinct coplanar points
/// `(start, mid, end)` in a plane with unit normal `n`.
///
/// Returns `(center, radius, ccw, sweep)` where `ccw` is `true` when the arc
/// advances counter-clockwise around `+n` and `sweep` is in `(0, 2*pi)`.
fn arc_from_three_points(
    start: Vec3,
    mid: Vec3,
    end: Vec3,
    n: Vec3,
) -> Option<(Vec3, f64, bool, f64)> {
    if !start.is_finite() || !mid.is_finite() || !end.is_finite() {
        return None;
    }
    let u = mid.sub(start);
    let v = end.sub(start);
    let scale = u.norm().max(v.norm());
    if !scale.is_finite() || scale <= EPS_LEN {
        return None;
    }
    let us = u.scale(1.0 / scale);
    let vs = v.scale(1.0 / scale);
    let ws = us.cross(vs);
    let ws_sq = ws.dot(ws);
    if !ws_sq.is_finite() || ws_sq <= 1e-20 {
        return None;
    }
    let w_unit = ws.scale(1.0 / ws_sq.sqrt());
    if !w_unit.is_finite() || w_unit.dot(n).abs() <= 1.0 - 1e-6 {
        return None;
    }
    let us_sq = us.dot(us);
    let vs_sq = vs.dot(vs);
    let num_s = ws.cross(us).scale(vs_sq).add(vs.cross(ws).scale(us_sq));
    let center = start.add(num_s.scale(0.5 * scale / ws_sq));
    if !center.is_finite() {
        return None;
    }
    let radius = start.dist(center);
    if !radius.is_finite() || radius <= EPS_LEN {
        return None;
    }
    let tol = 1e-6 * radius.max(1.0);
    if (mid.dist(center) - radius).abs() > tol || (end.dist(center) - radius).abs() > tol {
        return None;
    }
    let ccw = w_unit.dot(n) > 0.0;
    let r0 = start.sub(center).unit()?;
    let r1 = end.sub(center).unit()?;
    let rm = mid.sub(center).unit()?;
    let e2 = if ccw { n.cross(r0) } else { r0.cross(n) };
    let mut sweep = r1.dot(e2).datan2(r1.dot(r0));
    if sweep <= 0.0 {
        sweep += std::f64::consts::TAU;
    }
    if !sweep.is_finite() || sweep <= 1e-9 || sweep >= std::f64::consts::TAU - 1e-9 {
        return None;
    }
    let mut ang_m = rm.dot(e2).datan2(rm.dot(r0));
    if ang_m <= 0.0 {
        ang_m += std::f64::consts::TAU;
    }
    if !(1e-9 < ang_m && ang_m < sweep - 1e-9) {
        return None;
    }
    Some((center, radius, ccw, sweep))
}

#[derive(Debug, Clone, Copy)]
enum WorkingSeg {
    Line {
        start: Vec3,
        end: Vec3,
        dir: Vec3,
    },
    Arc {
        center: Vec3,
        radius: f64,
        ccw: bool,
        start: Vec3,
        end: Vec3,
        sweep: f64,
    },
}

impl WorkingSeg {
    fn start_point(&self) -> Vec3 {
        match *self {
            WorkingSeg::Line { start, .. } | WorkingSeg::Arc { start, .. } => start,
        }
    }

    fn end_point(&self) -> Vec3 {
        match *self {
            WorkingSeg::Line { end, .. } | WorkingSeg::Arc { end, .. } => end,
        }
    }

    fn trim_end(&mut self, p: Vec3, n: Vec3) -> Option<()> {
        match self {
            WorkingSeg::Line { start, end, dir } => {
                if p.sub(*start).dot(*dir) <= EPS_LEN {
                    return None;
                }
                *end = p;
                Some(())
            }
            WorkingSeg::Arc {
                center,
                radius,
                ccw,
                start,
                end,
                sweep,
            } => {
                let ang = arc_angle_from_start(*center, *start, p, n, *ccw)?;
                let min_ang = (EPS_LEN / *radius).max(1e-9);
                if ang <= min_ang || ang > *sweep + 1e-9 {
                    return None;
                }
                *end = p;
                *sweep = ang.min(*sweep);
                Some(())
            }
        }
    }

    fn trim_start(&mut self, p: Vec3, n: Vec3) -> Option<()> {
        match self {
            WorkingSeg::Line { start, end, dir } => {
                if end.sub(p).dot(*dir) <= EPS_LEN {
                    return None;
                }
                *start = p;
                Some(())
            }
            WorkingSeg::Arc {
                center,
                radius,
                ccw,
                start,
                end: _,
                sweep,
            } => {
                let ang = arc_angle_from_start(*center, *start, p, n, *ccw)?;
                let min_ang = (EPS_LEN / *radius).max(1e-9);
                let remaining = *sweep - ang;
                if ang < -1e-9 || remaining <= min_ang {
                    return None;
                }
                *start = p;
                *sweep = remaining;
                Some(())
            }
        }
    }

    fn to_offset_segment(self, n: Vec3) -> Option<OffsetSegment> {
        match self {
            WorkingSeg::Line { start, end, .. } => Some(OffsetSegment::Line(start, end)),
            WorkingSeg::Arc {
                center,
                radius,
                ccw,
                start,
                end,
                sweep,
            } => {
                let r0 = start.sub(center).unit()?;
                let e2 = if ccw { n.cross(r0) } else { r0.cross(n) };
                let half = 0.5 * sweep;
                let rmid = r0.scale(half.dcos()).add(e2.scale(half.dsin()));
                let mid = center.add(rmid.scale(radius));
                if !mid.is_finite() {
                    return None;
                }
                Some(OffsetSegment::Arc { start, mid, end })
            }
        }
    }
}

fn arc_angle_from_start(center: Vec3, start: Vec3, p: Vec3, n: Vec3, ccw: bool) -> Option<f64> {
    let r0 = start.sub(center).unit()?;
    let rp = p.sub(center).unit()?;
    let e2 = if ccw { n.cross(r0) } else { r0.cross(n) };
    let mut ang = rp.dot(e2).datan2(rp.dot(r0));
    if ang < -1e-9 {
        ang += std::f64::consts::TAU;
    }
    if ang < 0.0 {
        ang = 0.0;
    }
    ang.is_finite().then_some(ang)
}

fn point_on_line_seg(p: Vec3, start: Vec3, end: Vec3, dir: Vec3) -> bool {
    let len = start.dist(end);
    let u = p.sub(start).dot(dir);
    u >= -1e-9 && u <= len + 1e-9
}

fn point_on_arc_seg(
    p: Vec3,
    center: Vec3,
    radius: f64,
    ccw: bool,
    start: Vec3,
    sweep: f64,
    n: Vec3,
) -> bool {
    if (p.dist(center) - radius).abs() > 1e-6 * radius.max(1.0) {
        return false;
    }
    let Some(ang) = arc_angle_from_start(center, start, p, n, ccw) else {
        return false;
    };
    ang <= sweep + 1e-9
}

#[allow(clippy::too_many_arguments)]
fn intersect_line_arc_in_plane(
    l_start: Vec3,
    l_end: Vec3,
    l_dir: Vec3,
    center: Vec3,
    radius: f64,
    ccw: bool,
    a_start: Vec3,
    sweep: f64,
    n: Vec3,
    e0: Vec3,
    s1: Vec3,
) -> Option<Vec3> {
    let oc = l_start.sub(center);
    let u_proj = -oc.dot(l_dir);
    let q = l_start.add(l_dir.scale(u_proj));
    let h_sq = q.sub(center).dot(q.sub(center));
    let r_sq = radius * radius;
    let diff = r_sq - h_sq;
    let rad_tol = 1e-12 * (r_sq + h_sq).max(1e-24);
    if !diff.is_finite() || diff < -rad_tol {
        return None;
    }
    let half_chord = diff.max(0.0).sqrt();
    let candidates = [
        q.sub(l_dir.scale(half_chord)),
        q.add(l_dir.scale(half_chord)),
    ];
    let mut best: Option<(f64, Vec3)> = None;
    for cand in candidates {
        if !cand.is_finite() {
            continue;
        }
        if !point_on_line_seg(cand, l_start, l_end, l_dir)
            || !point_on_arc_seg(cand, center, radius, ccw, a_start, sweep, n)
        {
            continue;
        }
        let score = cand.dist(e0) + cand.dist(s1);
        if best.is_none_or(|(b_score, _)| score < b_score) {
            best = Some((score, cand));
        }
    }
    best.map(|(_, p)| p)
}

#[allow(clippy::too_many_arguments)]
fn intersect_arc_arc_in_plane(
    c0: Vec3,
    r0: f64,
    ccw0: bool,
    s0: Vec3,
    sweep0: f64,
    c1: Vec3,
    r1: f64,
    ccw1: bool,
    s1_arc: Vec3,
    sweep1: f64,
    n: Vec3,
    e0: Vec3,
    s1: Vec3,
) -> Option<Vec3> {
    let d_vec = c1.sub(c0);
    let d = d_vec.norm();
    if !d.is_finite() || d <= EPS_LEN {
        return None;
    }
    let sep_tol = 1e-12 * (r0 + r1).max(d).max(1e-12);
    if d > r0 + r1 + sep_tol || d < (r0 - r1).abs() - sep_tol {
        return None;
    }
    let a = (r0 * r0 - r1 * r1 + d * d) / (2.0 * d);
    let h_sq = r0 * r0 - a * a;
    let h_tol = 1e-12 * (r0 * r0 + a * a).max(1e-24);
    if !h_sq.is_finite() || h_sq < -h_tol {
        return None;
    }
    let h = h_sq.max(0.0).sqrt();
    let ex = d_vec.scale(1.0 / d);
    let ey = n.cross(ex);
    let base = c0.add(ex.scale(a));
    let candidates = [base.add(ey.scale(h)), base.sub(ey.scale(h))];
    let mut best: Option<(f64, Vec3)> = None;
    for cand in candidates {
        if !cand.is_finite() {
            continue;
        }
        if !point_on_arc_seg(cand, c0, r0, ccw0, s0, sweep0, n)
            || !point_on_arc_seg(cand, c1, r1, ccw1, s1_arc, sweep1, n)
        {
            continue;
        }
        let score = cand.dist(e0) + cand.dist(s1);
        if best.is_none_or(|(b_score, _)| score < b_score) {
            best = Some((score, cand));
        }
    }
    best.map(|(_, p)| p)
}

fn intersect_working_segs(
    seg_a: WorkingSeg,
    seg_b: WorkingSeg,
    n: Vec3,
    e0: Vec3,
    s1: Vec3,
) -> Option<Vec3> {
    match (seg_a, seg_b) {
        (
            WorkingSeg::Line {
                start: sa, dir: da, ..
            },
            WorkingSeg::Line {
                start: sb, dir: db, ..
            },
        ) => intersect_lines_in_plane(sa, da, sb, db, n),
        (
            WorkingSeg::Line {
                start: ls,
                end: le,
                dir: ld,
            },
            WorkingSeg::Arc {
                center,
                radius,
                ccw,
                start,
                sweep,
                ..
            },
        )
        | (
            WorkingSeg::Arc {
                center,
                radius,
                ccw,
                start,
                sweep,
                ..
            },
            WorkingSeg::Line {
                start: ls,
                end: le,
                dir: ld,
            },
        ) => intersect_line_arc_in_plane(ls, le, ld, center, radius, ccw, start, sweep, n, e0, s1),
        (
            WorkingSeg::Arc {
                center: c0,
                radius: r0,
                ccw: ccw0,
                start: s0,
                sweep: sweep0,
                ..
            },
            WorkingSeg::Arc {
                center: c1,
                radius: r1,
                ccw: ccw1,
                start: s1_arc,
                sweep: sweep1,
                ..
            },
        ) => intersect_arc_arc_in_plane(
            c0, r0, ccw0, s0, sweep0, c1, r1, ccw1, s1_arc, sweep1, n, e0, s1,
        ),
    }
}

/// Offset a planar joined line/arc polycurve with `Corner=Round` (`CORNER_ROUND`)
/// or `Corner=Smooth` (`CORNER_SMOOTH`) and exact inner-corner trimming
/// (`trim == true`).
///
/// - Convex corners:
///   - `CORNER_ROUND`: exact circular arc centered on the original corner vertex
///     with radius `|distance|`, meeting both adjacent offset segments with G1
///     continuity.
///   - `CORNER_SMOOTH`: exact degree-3 non-rational tangent Bezier segment via
///     `build_smooth_corner` (`OURS` handle length `(4/3) * tan(theta / 4) * |d|`).
/// - Concave corners are trimmed at the exact line-line, line-arc, or arc-arc
///   intersection (Sharp treatment).
/// - Smooth G1 tangent joins need no corner fill.
pub fn offset_polycurve(
    raw_segs: &[PolycurveSegment],
    normal: Vec3,
    distance: f64,
    corner_style: u32,
    trim: bool,
    closed: bool,
) -> Option<Vec<OffsetSegment>> {
    let ns = raw_segs.len();
    if ns == 0 || ns > MAX_VERTS || !distance.is_finite() || distance.abs() <= 1e-15 {
        return None;
    }
    if (corner_style != CORNER_ROUND && corner_style != CORNER_SMOOTH) || !trim {
        return None;
    }
    if closed && ns < 2 {
        return None;
    }
    if !normal.is_finite() {
        return None;
    }
    let n = normal.unit()?;

    let mut orig_start = Vec::with_capacity(ns);
    let mut orig_end = Vec::with_capacity(ns);
    let mut orig_start_tan = Vec::with_capacity(ns);
    let mut orig_end_tan = Vec::with_capacity(ns);
    let mut working = Vec::with_capacity(ns);

    for seg in raw_segs {
        match *seg {
            PolycurveSegment::Line { start, end } => {
                if !start.is_finite() || !end.is_finite() {
                    return None;
                }
                let dir = end.sub(start).unit()?;
                if dir.dot(n).abs() > 1e-6 {
                    return None;
                }
                let off_n = n.cross(dir).unit()?;
                let shift = off_n.scale(distance);
                let s = start.add(shift);
                let e = end.add(shift);
                if !s.is_finite() || !e.is_finite() {
                    return None;
                }
                orig_start.push(start);
                orig_end.push(end);
                orig_start_tan.push(dir);
                orig_end_tan.push(dir);
                working.push(WorkingSeg::Line {
                    start: s,
                    end: e,
                    dir,
                });
            }
            PolycurveSegment::Arc { start, mid, end } => {
                let (center, radius, ccw, sweep) = arc_from_three_points(start, mid, end, n)?;
                let r_start = start.sub(center).unit()?;
                let r_end = end.sub(center).unit()?;
                let t_start = if ccw {
                    n.cross(r_start)
                } else {
                    r_start.cross(n)
                };
                let t_end = if ccw { n.cross(r_end) } else { r_end.cross(n) };
                let new_r = if ccw {
                    radius - distance
                } else {
                    radius + distance
                };
                if !new_r.is_finite() || new_r <= 1e-9 {
                    return None;
                }
                let s = center.add(r_start.scale(new_r));
                let e = center.add(r_end.scale(new_r));
                if !s.is_finite() || !e.is_finite() {
                    return None;
                }
                orig_start.push(start);
                orig_end.push(end);
                orig_start_tan.push(t_start);
                orig_end_tan.push(t_end);
                working.push(WorkingSeg::Arc {
                    center,
                    radius: new_r,
                    ccw,
                    start: s,
                    end: e,
                    sweep,
                });
            }
        }
    }

    let corner_count = if closed { ns } else { ns.saturating_sub(1) };
    let mut fills: Vec<Option<OffsetSegment>> = vec![None; ns];

    for i in 0..corner_count {
        let j = (i + 1) % ns;
        let vertex = *orig_end.get(i)?;
        let next_start = *orig_start.get(j)?;
        if vertex.dist(next_start) > 1e-6 {
            return None;
        }
        let t0 = *orig_end_tan.get(i)?;
        let t1 = *orig_start_tan.get(j)?;
        let seg_i = *working.get(i)?;
        let seg_j = *working.get(j)?;
        let e0 = seg_i.end_point();
        let s1 = seg_j.start_point();

        let turn = t0.cross(t1).dot(n);
        let cos_ang = t0.dot(t1);

        // Smooth G1 continuation: offset endpoints already meet tangentially.
        if cos_ang > 1.0 - 1e-12 && e0.dist(s1) < 1e-9 {
            continue;
        }

        // Concave (inner) corner: trim both adjacent offset segments at their exact intersection.
        if turn * distance > EPS_TURN {
            let p = intersect_working_segs(seg_i, seg_j, n, e0, s1)?;
            working.get_mut(i)?.trim_end(p, n)?;
            working.get_mut(j)?.trim_start(p, n)?;
            continue;
        }

        // Convex (outer) corner: exact circular arc (Round) or degree-3 tangent
        // Bezier segment (Smooth).
        if e0.dist(s1) > EPS_LEN {
            let fill = match corner_style {
                CORNER_ROUND => {
                    let r0 = e0.sub(vertex).unit()?;
                    let r1 = s1.sub(vertex).unit()?;
                    let sum = r0.add(r1);
                    let rmid = if sum.norm() > 1e-9 { sum.unit()? } else { t0 };
                    let mid = vertex.add(rmid.scale(distance.abs()));
                    if !mid.is_finite() {
                        return None;
                    }
                    OffsetSegment::Arc {
                        start: e0,
                        mid,
                        end: s1,
                    }
                }
                CORNER_SMOOTH => build_smooth_corner(e0, t0, s1, t1, distance)?,
                _ => return None,
            };
            if let Some(slot) = fills.get_mut(i) {
                *slot = Some(fill);
            }
        }
    }

    let mut out = Vec::with_capacity(ns * 2);
    for i in 0..ns {
        let seg = *working.get(i)?;
        out.push(seg.to_offset_segment(n)?);
        if let Some(fill) = fills.get_mut(i).and_then(Option::take) {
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

fn unpack_polycurve_segments(kinds: &[u32], points: &[f64]) -> Option<Vec<PolycurveSegment>> {
    let mut out = Vec::with_capacity(kinds.len());
    let mut offset = 0usize;
    for &kind in kinds {
        match kind {
            SEG_LINE => {
                let slice = points.get(offset..offset.checked_add(6)?)?;
                let a = Vec3(*slice.first()?, *slice.get(1)?, *slice.get(2)?);
                let b = Vec3(*slice.get(3)?, *slice.get(4)?, *slice.get(5)?);
                if !a.is_finite() || !b.is_finite() {
                    return None;
                }
                out.push(PolycurveSegment::Line { start: a, end: b });
                offset += 6;
            }
            SEG_ARC => {
                let slice = points.get(offset..offset.checked_add(9)?)?;
                let a = Vec3(*slice.first()?, *slice.get(1)?, *slice.get(2)?);
                let m = Vec3(*slice.get(3)?, *slice.get(4)?, *slice.get(5)?);
                let b = Vec3(*slice.get(6)?, *slice.get(7)?, *slice.get(8)?);
                if !a.is_finite() || !m.is_finite() || !b.is_finite() {
                    return None;
                }
                out.push(PolycurveSegment::Arc {
                    start: a,
                    mid: m,
                    end: b,
                });
                offset += 9;
            }
            _ => return None,
        }
    }
    if offset != points.len() {
        return None;
    }
    Some(out)
}

/// C ABI: offset a planar joined line/arc polycurve with `Corner=Round` or
/// `Corner=Smooth`.
///
/// # Safety
/// Caller must pass valid, disjoint buffers for all non-empty spans.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_offset_polycurve_v1(
    in_kinds: *const u32,
    in_seg_count: usize,
    in_points: *const f64,
    in_point_doubles: usize,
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
    if in_seg_count == 0 || in_seg_count > MAX_VERTS || trim > 1 || closed > 1 {
        return ERR_INVALID;
    }
    if out_seg_count.is_null()
        || out_point_doubles.is_null()
        || !raw_span_is_valid(out_seg_count.cast_const(), 1)
        || !raw_span_is_valid(out_point_doubles.cast_const(), 1)
        || !raw_span_is_valid(out_kinds.cast_const(), kind_cap)
        || !raw_span_is_valid(out_points.cast_const(), point_double_cap)
    {
        return ERR_INVALID;
    }
    let Some(in_kinds_slice) = (unsafe { checked_slice(in_kinds, in_seg_count) }) else {
        return ERR_INVALID;
    };
    let Some(in_points_slice) = (unsafe { checked_slice(in_points, in_point_doubles) }) else {
        return ERR_INVALID;
    };
    let Some(normal_slice) = (unsafe { checked_slice(normal, 3) }) else {
        return ERR_INVALID;
    };

    // Check all input-vs-output and output-vs-output overlaps before any writes.
    if ranges_overlap(in_kinds, in_seg_count, out_kinds.cast_const(), kind_cap)
        || ranges_overlap(in_kinds, in_seg_count, out_seg_count.cast_const(), 1)
        || ranges_overlap(
            in_kinds,
            in_seg_count,
            out_points.cast_const(),
            point_double_cap,
        )
        || ranges_overlap(in_kinds, in_seg_count, out_point_doubles.cast_const(), 1)
        || ranges_overlap(
            in_points,
            in_point_doubles,
            out_kinds.cast_const(),
            kind_cap,
        )
        || ranges_overlap(in_points, in_point_doubles, out_seg_count.cast_const(), 1)
        || ranges_overlap(
            in_points,
            in_point_doubles,
            out_points.cast_const(),
            point_double_cap,
        )
        || ranges_overlap(
            in_points,
            in_point_doubles,
            out_point_doubles.cast_const(),
            1,
        )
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

    let Some(parsed) = unpack_polycurve_segments(in_kinds_slice, in_points_slice) else {
        return ERR_INVALID;
    };
    let (Some(&nx), Some(&ny), Some(&nz)) = (
        normal_slice.first(),
        normal_slice.get(1),
        normal_slice.get(2),
    ) else {
        return ERR_INVALID;
    };
    let n = Vec3(nx, ny, nz);
    let Some(segs) = offset_polycurve(&parsed, n, distance, corner_style, trim != 0, closed != 0)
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
                // G1 tangent at start: P1 - P0 strictly along +X with length (4/3)*tan(pi/8)*|d|
                let expected_handle = (4.0 / 3.0) * std::f64::consts::FRAC_PI_8.dtan() * 1.0;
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
            let r = 3.0 + 0.4 * (3.0 * ang).dcos();
            periodic.push(Vec3(r * ang.dcos(), r * ang.dsin(), 0.0));
            periodic_tans.push(Vec3(-ang.dsin(), ang.dcos(), 0.0));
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

    fn exact_xy_enclosed_area(segs: &[OffsetSegment]) -> f64 {
        let mut area = 0.0;
        for seg in segs {
            match *seg {
                OffsetSegment::Line(a, b) => {
                    area += 0.5 * (a.0 * b.1 - a.1 * b.0);
                }
                OffsetSegment::Arc { start, mid, end } => {
                    let (_, radius, ccw, sweep) =
                        arc_from_three_points(start, mid, end, Z).expect("valid planar arc in XY");
                    let chord_tri = 0.5 * (start.0 * end.1 - start.1 * end.0);
                    let signed_sweep = if ccw { sweep } else { -sweep };
                    let cap = 0.5 * radius * radius * (signed_sweep - signed_sweep.dsin());
                    area += chord_tri + cap;
                }
                OffsetSegment::SmoothBezier(_) => panic!("unexpected bezier in area helper"),
            }
        }
        area.abs()
    }

    #[test]
    fn issue_499_l_polyline_10x10_round_outside_and_inside_exact() {
        // Issue #499 acceptance: L polyline (0,0)->(10,0)->(10,10), distance 1 outside.
        let verts = [
            Vec3(0.0, 0.0, 0.0),
            Vec3(10.0, 0.0, 0.0),
            Vec3(10.0, 10.0, 0.0),
        ];
        let segs = offset_polyline(&verts, Z, -1.0, CORNER_ROUND, true, false).unwrap();
        assert_eq!(segs.len(), 3);
        let corner = Vec3(10.0, 0.0, 0.0);
        match (&segs[0], &segs[1], &segs[2]) {
            (
                OffsetSegment::Line(l0s, l0e),
                OffsetSegment::Arc { start, mid, end },
                OffsetSegment::Line(l1s, l1e),
            ) => {
                assert!(l0s.dist(Vec3(0.0, -1.0, 0.0)) < 1e-12);
                assert!(l0e.dist(*start) < 1e-12);
                assert!(end.dist(*l1s) < 1e-12);
                assert!(l1e.dist(Vec3(11.0, 10.0, 0.0)) < 1e-12);

                let (center, radius, ccw, sweep) =
                    arc_from_three_points(*start, *mid, *end, Z).unwrap();
                assert!(center.dist(corner) < 1e-12);
                assert!((radius - 1.0).abs() < 1e-12);
                assert!(ccw);
                assert!((sweep - std::f64::consts::FRAC_PI_2).abs() < 1e-12);

                // G1 continuity at both arc ends (< 1e-9 rad).
                let l0_tan = l0e.sub(*l0s).unit().unwrap();
                let l1_tan = l1e.sub(*l1s).unit().unwrap();
                let arc_t0 = Z.cross(start.sub(center).unit().unwrap());
                let arc_t1 = Z.cross(end.sub(center).unit().unwrap());
                let ang0 = l0_tan.cross(arc_t0).norm().datan2(l0_tan.dot(arc_t0));
                let ang1 = l1_tan.cross(arc_t1).norm().datan2(l1_tan.dot(arc_t1));
                assert!(ang0 < 1e-9);
                assert!(ang1 < 1e-9);
            }
            _ => panic!("expected [Line, Arc, Line] for L polyline Round outside offset"),
        }

        // Same L polyline offset to the inside (+1): concave corner matches Sharp exactly.
        let inside_round = offset_polyline(&verts, Z, 1.0, CORNER_ROUND, true, false).unwrap();
        let inside_sharp = offset_polyline(&verts, Z, 1.0, CORNER_SHARP, true, false).unwrap();
        assert_eq!(inside_round.len(), 2);
        assert_eq!(inside_round, inside_sharp);
    }

    #[test]
    fn issue_499_closed_10x10_square_round_outside_exact_area() {
        let sq = [
            Vec3(0.0, 0.0, 0.0),
            Vec3(10.0, 0.0, 0.0),
            Vec3(10.0, 10.0, 0.0),
            Vec3(0.0, 10.0, 0.0),
            Vec3(0.0, 0.0, 0.0),
        ];
        let segs = offset_polyline(&sq, Z, -1.0, CORNER_ROUND, true, true).unwrap();
        let arc_count = segs
            .iter()
            .filter(|s| matches!(s, OffsetSegment::Arc { .. }))
            .count();
        assert_eq!(arc_count, 4);
        assert_eq!(segs.len(), 8);
        let expected_area = 100.0 + 4.0 * 10.0 * 1.0 + std::f64::consts::PI;
        let actual_area = exact_xy_enclosed_area(&segs);
        assert!((actual_area - expected_area).abs() < 1e-9);
    }

    #[test]
    fn polycurve_line_arc_round_convex_corner_exact_g1_arc() {
        // Line (0,0)->(4,0) joined to CCW semicircle from (4,0) through (6,2) to (4,4)
        // (center (4,2), radius 2). At (4,0): line tangent is (1,0), arc tangent is (1,0)?
        // Wait: at (4,0) on circle centered at (4,2), r0 = (0,-1), CCW tangent Z x r0 = (1,0) -> smooth!
        // Use a non-tangent kink: CCW arc from (4,0) through (5,2) to (4,4):
        // circle passes through (4,0), (5,2), (4,4) -> center (2.5, 2.0), radius 2.5.
        // At (4,0): r0 = (1.5, -2.0)/2.5 = (0.6, -0.8), CCW tangent = (0.8, 0.6).
        // Turn at (4,0) from (1,0) to (0.8, 0.6) is +0.6 (left turn).
        // Distance = -1.0 offsets to outside (convex corner!).
        let segs = [
            PolycurveSegment::Line {
                start: Vec3(0.0, 0.0, 0.0),
                end: Vec3(4.0, 0.0, 0.0),
            },
            PolycurveSegment::Arc {
                start: Vec3(4.0, 0.0, 0.0),
                mid: Vec3(5.0, 2.0, 0.0),
                end: Vec3(4.0, 4.0, 0.0),
            },
        ];
        let out = offset_polycurve(&segs, Z, -1.0, CORNER_ROUND, true, false).unwrap();
        assert_eq!(out.len(), 3);
        let corner = Vec3(4.0, 0.0, 0.0);
        match (&out[0], &out[1], &out[2]) {
            (
                OffsetSegment::Line(l0s, l0e),
                OffsetSegment::Arc {
                    start: cs,
                    mid: cm,
                    end: ce,
                },
                OffsetSegment::Arc {
                    start: as0,
                    mid: am0,
                    end: ae0,
                },
            ) => {
                assert!(l0s.dist(Vec3(0.0, -1.0, 0.0)) < 1e-12);
                assert!(l0e.dist(*cs) < 1e-12);
                assert!(ce.dist(*as0) < 1e-12);
                // Corner arc: center (4,0,0), radius 1.0
                let (cc, cr, ccw_c, _) = arc_from_three_points(*cs, *cm, *ce, Z).unwrap();
                assert!(cc.dist(corner) < 1e-12);
                assert!((cr - 1.0).abs() < 1e-12);
                assert!(ccw_c);
                // Offset arc: center (2.5, 2.0, 0.0), radius 2.5 - (-1.0) = 3.5
                let (ac, ar, ccw_a, _) = arc_from_three_points(*as0, *am0, *ae0, Z).unwrap();
                assert!(ac.dist(Vec3(2.5, 2.0, 0.0)) < 1e-12);
                assert!((ar - 3.5).abs() < 1e-12);
                assert!(ccw_a);
                // G1 continuity at both ends of corner arc (< 1e-9 rad)
                let t_line = l0e.sub(*l0s).unit().unwrap();
                let t_c_start = Z.cross(cs.sub(cc).unit().unwrap());
                let t_c_end = Z.cross(ce.sub(cc).unit().unwrap());
                let t_a_start = Z.cross(as0.sub(ac).unit().unwrap());
                let ang_start = t_line.cross(t_c_start).norm().datan2(t_line.dot(t_c_start));
                let ang_end = t_c_end
                    .cross(t_a_start)
                    .norm()
                    .datan2(t_c_end.dot(t_a_start));
                assert!(ang_start < 1e-9);
                assert!(ang_end < 1e-9);
            }
            _ => panic!("expected [Line, CornerArc, OffsetArc]"),
        }
    }

    #[test]
    fn polycurve_line_arc_round_concave_corner_trims_sharp() {
        // Same line + arc with distance = +0.5 (inside, concave corner at (4,0)).
        // Offset line: y = 0.5. Offset arc: center (2.5, 2.0), radius 2.5 - 0.5 = 2.0.
        // Exact intersection: (x - 2.5)^2 + (0.5 - 2.0)^2 = 4.0 => (x - 2.5)^2 = 1.75
        // => x = 2.5 + sqrt(1.75) (right branch near (4,0)).
        let segs = [
            PolycurveSegment::Line {
                start: Vec3(0.0, 0.0, 0.0),
                end: Vec3(4.0, 0.0, 0.0),
            },
            PolycurveSegment::Arc {
                start: Vec3(4.0, 0.0, 0.0),
                mid: Vec3(5.0, 2.0, 0.0),
                end: Vec3(4.0, 4.0, 0.0),
            },
        ];
        let out = offset_polycurve(&segs, Z, 0.5, CORNER_ROUND, true, false).unwrap();
        assert_eq!(out.len(), 2);
        let expected_ix = Vec3(2.5 + 1.75_f64.sqrt(), 0.5, 0.0);
        match (&out[0], &out[1]) {
            (OffsetSegment::Line(_, le), OffsetSegment::Arc { start, mid, end }) => {
                assert!(le.dist(expected_ix) < 1e-12);
                assert!(start.dist(expected_ix) < 1e-12);
                let (ac, ar, ccw_a, _) = arc_from_three_points(*start, *mid, *end, Z).unwrap();
                assert!(ac.dist(Vec3(2.5, 2.0, 0.0)) < 1e-12);
                assert!((ar - 2.0).abs() < 1e-12);
                assert!(ccw_a);
            }
            _ => panic!("expected [Line, Arc] with Sharp concave trim"),
        }
    }

    #[test]
    fn polycurve_closed_d_shape_round_outside_exact_area_and_smooth_stadium() {
        // Closed D-shape: line (0,4)->(0,0) + CCW semicircle (0,0)->(2,2)->(0,4)
        // (center (0,2), radius 2). Two 90-degree convex corners at (0,0) and (0,4).
        let d_shape = [
            PolycurveSegment::Line {
                start: Vec3(0.0, 4.0, 0.0),
                end: Vec3(0.0, 0.0, 0.0),
            },
            PolycurveSegment::Arc {
                start: Vec3(0.0, 0.0, 0.0),
                mid: Vec3(2.0, 2.0, 0.0),
                end: Vec3(0.0, 4.0, 0.0),
            },
        ];
        let out = offset_polycurve(&d_shape, Z, -1.0, CORNER_ROUND, true, true).unwrap();
        // Expect: [Line, CornerArc@(0,0), OffsetArc(r=3), CornerArc@(0,4)]
        assert_eq!(out.len(), 4);
        let arc_count = out
            .iter()
            .filter(|s| matches!(s, OffsetSegment::Arc { .. }))
            .count();
        assert_eq!(arc_count, 3);
        let expected_area = 4.0 + 5.0 * std::f64::consts::PI;
        assert!((exact_xy_enclosed_area(&out) - expected_area).abs() < 1e-9);

        // Smooth G1 closed stadium: no extra corner arcs inserted.
        let stadium = [
            PolycurveSegment::Line {
                start: Vec3(0.0, 0.0, 0.0),
                end: Vec3(4.0, 0.0, 0.0),
            },
            PolycurveSegment::Arc {
                start: Vec3(4.0, 0.0, 0.0),
                mid: Vec3(5.0, 1.0, 0.0),
                end: Vec3(4.0, 2.0, 0.0),
            },
            PolycurveSegment::Line {
                start: Vec3(4.0, 2.0, 0.0),
                end: Vec3(0.0, 2.0, 0.0),
            },
            PolycurveSegment::Arc {
                start: Vec3(0.0, 2.0, 0.0),
                mid: Vec3(-1.0, 1.0, 0.0),
                end: Vec3(0.0, 0.0, 0.0),
            },
        ];
        let stadium_out = offset_polycurve(&stadium, Z, -1.0, CORNER_ROUND, true, true).unwrap();
        assert_eq!(stadium_out.len(), 4);
        // Stadium area: original rect 4x2 + circle r=1 => offset rect 4x4 + circle r=2 => 16 + 4*pi.
        let expected_stadium = 16.0 + 4.0 * std::f64::consts::PI;
        assert!((exact_xy_enclosed_area(&stadium_out) - expected_stadium).abs() < 1e-9);
    }

    #[test]
    fn polycurve_arc_arc_convex_and_concave_and_refusals() {
        // Two CCW arcs meeting at a kink at (0,0):
        // Arc 0: center (0,2), r=2, from (-2,2) through (-sqrt(2), 2-sqrt(2)) to (0,0) -> end tan (1,0)
        // Arc 1: center (0,2) shifted? Use center (2,0), r=2, from (0,0) through (2-sqrt(2), -sqrt(2)) to (2,-2) -> start tan (0,-1).
        // At (0,0): t0 = (1,0), t1 = (0,-1) => turn = -1 (right turn).
        // Distance = +0.5 => turn * d = -0.5 < 0 (convex!).
        // Distance = -0.5 => turn * d = +0.5 > 0 (concave!).
        let s2 = std::f64::consts::SQRT_2;
        let segs = [
            PolycurveSegment::Arc {
                start: Vec3(-2.0, 2.0, 0.0),
                mid: Vec3(-s2, 2.0 - s2, 0.0),
                end: Vec3(0.0, 0.0, 0.0),
            },
            PolycurveSegment::Arc {
                start: Vec3(0.0, 0.0, 0.0),
                mid: Vec3(2.0 - s2, -s2, 0.0),
                end: Vec3(2.0, -2.0, 0.0),
            },
        ];
        // Convex corner: 3 arcs (offset arc 0, corner arc at (0,0) r=0.5, offset arc 1)
        let convex = offset_polycurve(&segs, Z, 0.5, CORNER_ROUND, true, false).unwrap();
        assert_eq!(convex.len(), 3);
        match convex[1] {
            OffsetSegment::Arc { start, mid, end } => {
                let (c, r, _, sweep) = arc_from_three_points(start, mid, end, Z).unwrap();
                assert!(c.dist(Vec3(0.0, 0.0, 0.0)) < 1e-12);
                assert!((r - 0.5).abs() < 1e-12);
                assert!((sweep - std::f64::consts::FRAC_PI_2).abs() < 1e-12);
            }
            _ => panic!("expected exact corner arc between two arcs"),
        }

        // Concave corner: 2 trimmed arcs meeting at circle-circle intersection
        // Circle 0: center (0,2), r = 2 - (-0.5) = 2.5
        // Circle 1: center (2,0), r = 2 - (-0.5) = 2.5
        // Intersection lies on y = x: x^2 + (x-2)^2 = 6.25 => 2x^2 - 4x - 2.25 = 0
        // => x = 1 - sqrt(2.125) (near (0,0))
        let concave = offset_polycurve(&segs, Z, -0.5, CORNER_ROUND, true, false).unwrap();
        assert_eq!(concave.len(), 2);
        let x_ix = 1.0 - 2.125_f64.sqrt();
        let expected_ix = Vec3(x_ix, x_ix, 0.0);
        match (&concave[0], &concave[1]) {
            (OffsetSegment::Arc { end, .. }, OffsetSegment::Arc { start, .. }) => {
                assert!(end.dist(expected_ix) < 1e-12);
                assert!(start.dist(expected_ix) < 1e-12);
            }
            _ => panic!("expected two trimmed arcs at concave arc-arc corner"),
        }

        // Refusals: degenerate inward arc offset (d >= r), unsupported Chamfer/Sharp styles, trim=false.
        assert!(offset_polycurve(&segs, Z, 2.0, CORNER_ROUND, true, false).is_none());
        assert!(offset_polycurve(&segs, Z, 0.5, CORNER_CHAMFER, true, false).is_none());
        assert!(offset_polycurve(&segs, Z, 0.5, CORNER_SHARP, true, false).is_none());
        assert!(offset_polycurve(&segs, Z, 0.5, CORNER_ROUND, false, false).is_none());
        assert!(offset_polycurve(&segs, Z, 0.5, CORNER_SMOOTH, false, false).is_none());

        // CORNER_SMOOTH on arc-arc convex corner produces [OffsetArc, SmoothBezier, OffsetArc].
        let smooth_convex = offset_polycurve(&segs, Z, 0.5, CORNER_SMOOTH, true, false).unwrap();
        assert_eq!(smooth_convex.len(), 3);
        assert!(matches!(smooth_convex[1], OffsetSegment::SmoothBezier(_)));
        // Concave CORNER_SMOOTH matches CORNER_ROUND Sharp trim.
        assert_eq!(
            offset_polycurve(&segs, Z, -0.5, CORNER_SMOOTH, true, false).unwrap(),
            concave
        );

        // Scale-invariant micro-arc (r=1e-6) joined to tangent line with outward offset 2.5e-7.
        let r_small = 1e-6_f64;
        let ang45 = std::f64::consts::FRAC_PI_4;
        let micro_segs = [
            PolycurveSegment::Line {
                start: Vec3(-r_small, 0.0, 0.0),
                end: Vec3(0.0, 0.0, 0.0),
            },
            PolycurveSegment::Arc {
                start: Vec3(0.0, 0.0, 0.0),
                mid: Vec3(r_small * ang45.dsin(), r_small * (1.0 - ang45.dcos()), 0.0),
                end: Vec3(r_small, r_small, 0.0),
            },
        ];
        let micro_out =
            offset_polycurve(&micro_segs, Z, -2.5e-7, CORNER_ROUND, true, false).unwrap();
        assert_eq!(micro_out.len(), 2);

        // Disjoint offset line/arc must be rejected (incoming line y=0, CCW arc r=0.001 centered
        // at (0, 0.0005), inward offset 0.0007504 -> offset r=0.0002496 < line dist 0.0002504).
        let x0 = (0.001_f64 * 0.001 - 0.0005 * 0.0005).sqrt();
        let miss_segs = [
            PolycurveSegment::Line {
                start: Vec3(-0.002, 0.0, 0.0),
                end: Vec3(x0, 0.0, 0.0),
            },
            PolycurveSegment::Arc {
                start: Vec3(x0, 0.0, 0.0),
                mid: Vec3(0.001, 0.0005, 0.0),
                end: Vec3(x0, 0.001, 0.0),
            },
        ];
        assert!(offset_polycurve(&miss_segs, Z, 0.0007504, CORNER_ROUND, true, false).is_none());
    }

    #[test]
    fn ffi_polycurve_maybeuninit_short_ok_and_overlap_checks() {
        let in_kinds = [SEG_LINE, SEG_ARC];
        let in_points = [
            0.0, 0.0, 0.0, 4.0, 0.0, 0.0, // line
            4.0, 0.0, 0.0, 5.0, 2.0, 0.0, 4.0, 4.0, 0.0, // arc
        ];
        let normal = [0.0, 0.0, 1.0];
        let mut seg_count = MaybeUninit::<usize>::uninit();
        let mut point_doubles = MaybeUninit::<usize>::uninit();

        let rc_short = unsafe {
            narwhal_pure_core_offset_polycurve_v1(
                in_kinds.as_ptr(),
                in_kinds.len(),
                in_points.as_ptr(),
                in_points.len(),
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
        assert_eq!(unsafe { seg_count.assume_init() }, 3);
        assert_eq!(unsafe { point_doubles.assume_init() }, 6 + 9 + 9);

        let mut kinds = [MaybeUninit::<u32>::uninit(); 3];
        let mut points = [MaybeUninit::<f64>::uninit(); 24];
        let rc_ok = unsafe {
            narwhal_pure_core_offset_polycurve_v1(
                in_kinds.as_ptr(),
                in_kinds.len(),
                in_points.as_ptr(),
                in_points.len(),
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
        assert_eq!([k0, k1, k2], [SEG_LINE, SEG_ARC, SEG_ARC]);

        // Overlap rejection: aliasing in_points with out_points
        let mut aliased = in_points;
        let mut kinds_ok = [0u32; 3];
        let mut sc = 777usize;
        let mut pd = 666usize;
        let rc_overlap = unsafe {
            narwhal_pure_core_offset_polycurve_v1(
                in_kinds.as_ptr(),
                in_kinds.len(),
                aliased.as_ptr(),
                aliased.len(),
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
        assert_eq!(sc, 777);
        assert_eq!(pd, 666);
    }
}
