//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Two-curve `Fillet` / `Chamfer` corner solver (2-D curve tools, not solid edges).
//!
//! Moves the computational slice of `narwhal3d/fillet.py` to Rust:
//! * Line/line corner intersection (reusing `curvex::line_line`), exact bisector fillet
//!   centre `r / sin(theta / 2)`, tangent points, arc midpoint, and two-distance chamfer.
//! * Closed-form primitive/primitive fillet (line/arc, line/circle, arc/arc, circle/circle):
//!   common plane, 2-D offset loci, analytic locus intersections, perpendicular-foot tangent
//!   points, extent checks, and smallest-sweep selection.
//! * General NURBS curve/curve fillet: coarse closest-approach seeding (reusing
//!   `nearest::Nurbs` and `nearest::search`), four-quadrant 2-D Newton refinement of
//!   `dist(C, A) = dist(C, B) = r` with documented convergence tolerance and explicit
//!   non-convergence refusal.
//! * General NURBS curve/curve chamfer: closest-approach hit selection and exact
//!   Gauss-Legendre arc-length walk-back with bisection-guarded Newton inversion.
//! * Joined-curve pick-to-segment and adjacent-corner selection (`segment_near`,
//!   `corner_for_picks`, `fillet_adjacent_segments`).
//!
//! All FFI outputs validate pointer spans with `raw_span_is_valid` and check input/output
//! byte-range disjointness before any reads or writes; outputs are written via `ptr::write`
//! / `ptr::copy_nonoverlapping` without ever forming `&mut [T]` over uninitialized buffers.
use crate::detmath::DetMath;

use std::ptr;

use crate::curvex::line_line;
use crate::nearest::{region, search, separate, Nurbs};
use crate::{checked_slice, raw_span_is_valid};

pub const OK: i32 = 0;
pub const ERR_NULL: i32 = -1;
pub const ERR_INPUT: i32 = -2;
pub const ERR_NONPOSITIVE_RADIUS: i32 = -3;
pub const ERR_PARALLEL: i32 = -4;
pub const ERR_RADIUS_TOO_LARGE: i32 = -5;
pub const ERR_NEGATIVE_DIST: i32 = -6;
pub const ERR_DIST_TOO_LARGE: i32 = -7;
pub const ERR_CONCENTRIC: i32 = -8;
pub const ERR_NO_FIT: i32 = -9;
pub const ERR_COINCIDENT_TANGENTS: i32 = -10;
pub const ERR_NO_CONVERGENCE: i32 = -11;
pub const ERR_NO_HITS: i32 = -12;
pub const ERR_SAME_SEGMENT: i32 = -13;
pub const ERR_NOT_ADJACENT: i32 = -14;
pub const ERR_WRONG_CORNER: i32 = -15;
pub const ERR_SHORT: i32 = -16;

pub const PRIM_LINE: u32 = 0;
pub const PRIM_CIRCLE: u32 = 1;
pub const PRIM_ARC: u32 = 2;

pub const EXT_NONE: u8 = 0;
pub const EXT_START: u8 = 1;
pub const EXT_END: u8 = 2;
pub const EXT_TRIM_FROM_START: u8 = 3;
pub const EXT_TRIM_FROM_END: u8 = 4;

const CUBIC_BEZIER_KNOTS: [f64; 6] = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
const SMOOTH_EXT_SCALES: [f64; 5] = [1.0, 2.0, 4.0, 8.0, 16.0];
const SMOOTH_HIT_SAMPLES: usize = 64;
const SMOOTH_HIT_TOL: f64 = 1e-6;
pub const EXTEND_ARCS_ARC: u32 = 0;
pub const EXTEND_ARCS_LINE: u32 = 1;

pub const EXT_MODE_NONE: u32 = 0;
pub const EXT_MODE_ARC_START_LINE: u32 = 1;
pub const EXT_MODE_ARC_END_LINE: u32 = 2;
/// `ExtendArcsBy=Arc`: the arc is extended along its own circle (radius kept) past its
/// START (resp. END) angle. `ext_anchor` then carries the exact on-circle MIDPOINT of the
/// whole extended arc, so the host rebuilds it as a single exact 3-point arc.
pub const EXT_MODE_ARC_START_ARC: u32 = 3;
pub const EXT_MODE_ARC_END_ARC: u32 = 4;

const MAX_NEWTON_ITERS: usize = 80;
const NEWTON_STEP_TOL: f64 = 1e-12;
/// Documented Newton residual tolerance: `|dist(C, A) - r| <= 1e-6` and `|dist(C, B) - r| <= 1e-6`.
pub const NEWTON_RESIDUAL_TOL: f64 = 1e-6;
const CLOSEST_APPROACH_SAMPLES: usize = 36;
const ARCLEN_NEWTON_STEPS: usize = 60;
const ARCLEN_TOL: f64 = 1e-9;
const MAX_CVS: usize = 1 << 20;
const CV_STRIDE: usize = 4;

// 8-point Gauss-Legendre nodes and weights on [-1, 1] (the rule of `arclength.rs`, at order 8).
#[allow(clippy::excessive_precision)]
const GL8_NODES: [f64; 8] = [
    -0.96028985649753623168,
    -0.79666647741362673959,
    -0.52553240991632898582,
    -0.18343464249564980494,
    0.18343464249564980494,
    0.52553240991632898582,
    0.79666647741362673959,
    0.96028985649753623168,
];
#[allow(clippy::excessive_precision)]
const GL8_WEIGHTS: [f64; 8] = [
    0.10122853629037625915,
    0.22238103445337447054,
    0.31370664587788728734,
    0.36268378337836198297,
    0.36268378337836198297,
    0.31370664587788728734,
    0.22238103445337447054,
    0.10122853629037625915,
];

type P2 = [f64; 2];
type P3 = [f64; 3];

// ---------------------------------------------------------------------------
// Vector primitives
// ---------------------------------------------------------------------------

pub(crate) fn finite3(p: P3) -> bool {
    p[0].is_finite() && p[1].is_finite() && p[2].is_finite()
}

fn add3(a: P3, b: P3) -> P3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

pub(crate) fn sub3(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn scale3(a: P3, s: f64) -> P3 {
    [a[0] * s, a[1] * s, a[2] * s]
}

fn lerp3(a: P3, b: P3, u: f64) -> P3 {
    let w = 1.0 - u;
    [
        w * a[0] + u * b[0],
        w * a[1] + u * b[1],
        w * a[2] + u * b[2],
    ]
}

pub(crate) fn dot3(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub(crate) fn cross3(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

pub(crate) fn dist3(a: P3, b: P3) -> f64 {
    let d = sub3(a, b);
    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}

pub(crate) fn unit3(v: P3) -> P3 {
    let m = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if m < 1e-15 {
        [0.0, 0.0, 0.0]
    } else {
        [v[0] / m, v[1] / m, v[2] / m]
    }
}

pub(crate) fn is_zero3(v: P3) -> bool {
    v[0] == 0.0 && v[1] == 0.0 && v[2] == 0.0
}

fn sub2(a: P2, b: P2) -> P2 {
    [a[0] - b[0], a[1] - b[1]]
}

fn unit2(v: P2) -> P2 {
    let m = v[0].dhypot(v[1]);
    if m < 1e-15 {
        [0.0, 0.0]
    } else {
        [v[0] / m, v[1] / m]
    }
}

pub(crate) fn dist2(a: P2, b: P2) -> f64 {
    (a[0] - b[0]).dhypot(a[1] - b[1])
}

pub(crate) fn rot90(v: P2) -> P2 {
    [-v[1], v[0]]
}

pub(crate) fn proj_pt(p: P3, origin: P3, e1: P3, e2: P3) -> P2 {
    let d = sub3(p, origin);
    [dot3(d, e1), dot3(d, e2)]
}

pub(crate) fn proj_dir(v: P3, e1: P3, e2: P3) -> P2 {
    [dot3(v, e1), dot3(v, e2)]
}

fn proj_dir_unit(v: P3, e1: P3, e2: P3) -> Option<P2> {
    let p = proj_dir(v, e1, e2);
    let m = p[0].dhypot(p[1]);
    if m < 1e-12 {
        None
    } else {
        Some([p[0] / m, p[1] / m])
    }
}

pub(crate) fn from_plane(xy: P2, origin: P3, e1: P3, e2: P3) -> P3 {
    [
        origin[0] + xy[0] * e1[0] + xy[1] * e2[0],
        origin[1] + xy[0] * e1[1] + xy[1] * e2[1],
        origin[2] + xy[0] * e1[2] + xy[1] * e2[2],
    ]
}

fn sweep_angle(center: P3, a: P3, b: P3) -> f64 {
    let va = unit3(sub3(a, center));
    let vb = unit3(sub3(b, center));
    dot3(va, vb).clamp(-1.0, 1.0).dacos()
}

fn arc_midpoint(center: P3, ta: P3, tb: P3, radius: f64) -> Option<P3> {
    if dist3(ta, tb) < 1e-12 {
        return None;
    }
    let bisector = unit3(add3(sub3(ta, center), sub3(tb, center)));
    if is_zero3(bisector) {
        return None;
    }
    Some(add3(center, scale3(bisector, radius)))
}

// ---------------------------------------------------------------------------
// Line/line corner, fillet, and chamfer
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub struct LineCorner {
    pub point: P3,
    pub dir_a: P3,
    pub dir_b: P3,
    pub arm_a: f64,
    pub arm_b: f64,
    pub far_a: P3,
    pub far_b: P3,
}

#[derive(Debug, Clone, Copy)]
pub struct LineFilletSolution {
    pub centre: P3,
    pub t1: P3,
    pub mid: P3,
    pub t2: P3,
    pub far_a: P3,
    pub far_b: P3,
    pub tan_len: f64,
    pub arm_a: f64,
    pub arm_b: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct LineChamferSolution {
    pub t1: P3,
    pub t2: P3,
    pub far_a: P3,
    pub far_b: P3,
    pub arm_a: f64,
    pub arm_b: f64,
}

/// Intersection corner of two 3-D lines using `curvex::line_line` (`ON_Intersect`).
pub fn line_line_corner(a0: P3, a1: P3, b0: P3, b1: P3) -> Result<LineCorner, i32> {
    if !(finite3(a0) && finite3(a1) && finite3(b0) && finite3(b1)) {
        return Err(ERR_INPUT);
    }
    let (ok, u, _v) = line_line(a0, a1, b0, b1);
    if !ok || !u.is_finite() {
        return Err(ERR_PARALLEL);
    }
    let p = add3(a0, scale3(sub3(a1, a0), u));
    if !finite3(p) {
        return Err(ERR_PARALLEL);
    }
    let far_a = if dist3(p, a1) >= dist3(p, a0) { a1 } else { a0 };
    let far_b = if dist3(p, b1) >= dist3(p, b0) { b1 } else { b0 };
    let arm_a = dist3(p, far_a);
    let arm_b = dist3(p, far_b);
    let dir_a = unit3(sub3(far_a, p));
    let dir_b = unit3(sub3(far_b, p));
    Ok(LineCorner {
        point: p,
        dir_a,
        dir_b,
        arm_a,
        arm_b,
        far_a,
        far_b,
    })
}

/// Exact fillet arc of `radius` between two lines.
pub fn fillet_lines(
    a0: P3,
    a1: P3,
    b0: P3,
    b1: P3,
    radius: f64,
) -> Result<LineFilletSolution, (i32, f64, f64, f64)> {
    if !radius.is_finite() {
        return Err((ERR_INPUT, 0.0, 0.0, 0.0));
    }
    if radius <= 0.0 {
        return Err((ERR_NONPOSITIVE_RADIUS, 0.0, 0.0, 0.0));
    }
    let c = line_line_corner(a0, a1, b0, b1).map_err(|code| (code, 0.0, 0.0, 0.0))?;
    let half = dot3(c.dir_a, c.dir_b).clamp(-1.0, 1.0).dacos() / 2.0;
    if half.dsin() < 1e-9 || half < 1e-9 {
        return Err((ERR_PARALLEL, 0.0, c.arm_a, c.arm_b));
    }
    let tan_len = radius / half.dtan();
    if tan_len > c.arm_a + 1e-12 || tan_len > c.arm_b + 1e-12 {
        return Err((ERR_RADIUS_TOO_LARGE, tan_len, c.arm_a, c.arm_b));
    }
    let t1 = add3(c.point, scale3(c.dir_a, tan_len));
    let t2 = add3(c.point, scale3(c.dir_b, tan_len));
    let bisector = unit3(add3(c.dir_a, c.dir_b));
    let centre = add3(c.point, scale3(bisector, radius / half.dsin()));
    let mid = arc_midpoint(centre, t1, t2, radius).ok_or((
        ERR_COINCIDENT_TANGENTS,
        tan_len,
        c.arm_a,
        c.arm_b,
    ))?;
    Ok(LineFilletSolution {
        centre,
        t1,
        mid,
        t2,
        far_a: c.far_a,
        far_b: c.far_b,
        tan_len,
        arm_a: c.arm_a,
        arm_b: c.arm_b,
    })
}

/// Exact straight chamfer at two distances between two lines.
pub fn chamfer_lines(
    a0: P3,
    a1: P3,
    b0: P3,
    b1: P3,
    dist_a: f64,
    dist_b: f64,
) -> Result<LineChamferSolution, (i32, f64, f64)> {
    if !dist_a.is_finite() || !dist_b.is_finite() {
        return Err((ERR_INPUT, 0.0, 0.0));
    }
    if dist_a < 0.0 || dist_b < 0.0 {
        return Err((ERR_NEGATIVE_DIST, 0.0, 0.0));
    }
    let c = line_line_corner(a0, a1, b0, b1).map_err(|code| (code, 0.0, 0.0))?;
    if dist_a > c.arm_a + 1e-12 || dist_b > c.arm_b + 1e-12 {
        return Err((ERR_DIST_TOO_LARGE, c.arm_a, c.arm_b));
    }
    let t1 = add3(c.point, scale3(c.dir_a, dist_a));
    let t2 = add3(c.point, scale3(c.dir_b, dist_b));
    Ok(LineChamferSolution {
        t1,
        t2,
        far_a: c.far_a,
        far_b: c.far_b,
        arm_a: c.arm_a,
        arm_b: c.arm_b,
    })
}

// ---------------------------------------------------------------------------
// Primitive/primitive closed-form fillet (line/arc, line/circle, arc/arc)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub struct Plane3 {
    pub origin: P3,
    pub x_axis: P3,
    pub y_axis: P3,
    pub z_axis: P3,
}

#[derive(Debug, Clone, Copy)]
pub enum Primitive3 {
    Line {
        p0: P3,
        p1: P3,
    },
    Circle {
        center: P3,
        radius: f64,
        plane: Plane3,
    },
    Arc {
        center: P3,
        radius: f64,
        plane: Plane3,
        start_angle: f64,
        end_angle: f64,
    },
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum Primitive2 {
    Line { p0: P2, p1: P2 },
    Circle { center: P2, radius: f64 },
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum OffsetLocus2 {
    Line { point: P2, dir: P2 },
    Circle { center: P2, radius: f64 },
}

#[derive(Debug, Clone, Copy)]
pub struct PrimitiveCandidate {
    pub centre: P3,
    pub ta3: P3,
    pub tb3: P3,
    pub normal: P3,
    pub sweep: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct PrimitiveFilletSolution {
    pub centre: P3,
    pub ta3: P3,
    pub mid: P3,
    pub tb3: P3,
    pub normal: P3,
    pub sweep: f64,
}

pub(crate) fn decode_primitive(kind: u32, data: &[f64]) -> Result<Primitive3, i32> {
    if data.len() < 18 || data.iter().any(|v| !v.is_finite()) {
        return Err(ERR_INPUT);
    }
    match kind {
        PRIM_LINE => Ok(Primitive3::Line {
            p0: [data[0], data[1], data[2]],
            p1: [data[3], data[4], data[5]],
        }),
        PRIM_CIRCLE | PRIM_ARC => {
            let radius = data[3];
            if radius <= 0.0 {
                return Err(ERR_INPUT);
            }
            let plane = Plane3 {
                origin: [data[4], data[5], data[6]],
                x_axis: [data[7], data[8], data[9]],
                y_axis: [data[10], data[11], data[12]],
                z_axis: [data[13], data[14], data[15]],
            };
            if kind == PRIM_CIRCLE {
                Ok(Primitive3::Circle {
                    center: [data[0], data[1], data[2]],
                    radius,
                    plane,
                })
            } else {
                Ok(Primitive3::Arc {
                    center: [data[0], data[1], data[2]],
                    radius,
                    plane,
                    start_angle: data[16],
                    end_angle: data[17],
                })
            }
        }
        _ => Err(ERR_INPUT),
    }
}

pub(crate) fn common_plane(pa: Primitive3, pb: Primitive3) -> Plane3 {
    for p in [pa, pb] {
        match p {
            Primitive3::Circle { plane, .. } | Primitive3::Arc { plane, .. } => return plane,
            Primitive3::Line { .. } => {}
        }
    }
    if let (Primitive3::Line { p0: a0, p1: a1 }, Primitive3::Line { p0: b0, p1: b1 }) = (pa, pb) {
        let da = unit3(sub3(a1, a0));
        let db = unit3(sub3(b1, b0));
        let mut n = unit3(cross3(da, db));
        if is_zero3(n) {
            n = [0.0, 0.0, 1.0];
        }
        let e1 = if is_zero3(da) { [1.0, 0.0, 0.0] } else { da };
        let e2 = unit3(cross3(n, e1));
        Plane3 {
            origin: a0,
            x_axis: e1,
            y_axis: e2,
            z_axis: n,
        }
    } else {
        unreachable!()
    }
}

pub(crate) fn to_plane(prim: Primitive3, pl: Plane3) -> Primitive2 {
    match prim {
        Primitive3::Line { p0, p1 } => Primitive2::Line {
            p0: proj_pt(p0, pl.origin, pl.x_axis, pl.y_axis),
            p1: proj_pt(p1, pl.origin, pl.x_axis, pl.y_axis),
        },
        Primitive3::Circle { center, radius, .. } | Primitive3::Arc { center, radius, .. } => {
            Primitive2::Circle {
                center: proj_pt(center, pl.origin, pl.x_axis, pl.y_axis),
                radius,
            }
        }
    }
}

pub(crate) fn offset_loci(prim: Primitive2, r: f64) -> ([Option<OffsetLocus2>; 2], usize) {
    match prim {
        Primitive2::Line { p0, p1 } => {
            let d = unit2(sub2(p1, p0));
            let nrm = [-d[1], d[0]];
            let l0 = OffsetLocus2::Line {
                point: [p0[0] + nrm[0] * r, p0[1] + nrm[1] * r],
                dir: d,
            };
            let l1 = OffsetLocus2::Line {
                point: [p0[0] - nrm[0] * r, p0[1] - nrm[1] * r],
                dir: d,
            };
            ([Some(l0), Some(l1)], 2)
        }
        Primitive2::Circle { center, radius } => {
            let outer = OffsetLocus2::Circle {
                center,
                radius: radius + r,
            };
            if radius - r > 1e-9 {
                let inner = OffsetLocus2::Circle {
                    center,
                    radius: radius - r,
                };
                ([Some(outer), Some(inner)], 2)
            } else {
                ([Some(outer), None], 1)
            }
        }
    }
}

fn line_line_2d(ap: P2, ad: P2, bp: P2, bd: P2) -> Option<P2> {
    let det = ad[0] * (-bd[1]) - ad[1] * (-bd[0]);
    if det.abs() < 1e-12 {
        return None;
    }
    let rx = bp[0] - ap[0];
    let ry = bp[1] - ap[1];
    let t = (rx * (-bd[1]) - ry * (-bd[0])) / det;
    Some([ap[0] + ad[0] * t, ap[1] + ad[1] * t])
}

fn line_circle_2d(lp: P2, ld: P2, center: P2, r: f64) -> ([Option<P2>; 2], usize) {
    let fx = lp[0] - center[0];
    let fy = lp[1] - center[1];
    let b = 2.0 * (fx * ld[0] + fy * ld[1]);
    let c = fx * fx + fy * fy - r * r;
    let disc = b * b - 4.0 * c;
    if disc < -1e-9 {
        return ([None, None], 0);
    }
    let root = disc.max(0.0).sqrt();
    let s0 = (-b + root) / 2.0;
    let s1 = (-b - root) / 2.0;
    (
        [
            Some([lp[0] + ld[0] * s0, lp[1] + ld[1] * s0]),
            Some([lp[0] + ld[0] * s1, lp[1] + ld[1] * s1]),
        ],
        2,
    )
}

fn circle_circle_2d(c0: P2, r0: f64, c1: P2, r1: f64) -> ([Option<P2>; 2], usize) {
    let dx = c1[0] - c0[0];
    let dy = c1[1] - c0[1];
    let d = dx.dhypot(dy);
    if d < 1e-12 || d > r0 + r1 + 1e-9 || d < (r0 - r1).abs() - 1e-9 {
        return ([None, None], 0);
    }
    let a = (r0 * r0 - r1 * r1 + d * d) / (2.0 * d);
    let h = (r0 * r0 - a * a).max(0.0).sqrt();
    let mx = c0[0] + a * dx / d;
    let my = c0[1] + a * dy / d;
    let ox = -dy / d * h;
    let oy = dx / d * h;
    ([Some([mx + ox, my + oy]), Some([mx - ox, my - oy])], 2)
}

pub(crate) fn locus_intersections(ca: OffsetLocus2, cb: OffsetLocus2) -> ([Option<P2>; 2], usize) {
    match (ca, cb) {
        (OffsetLocus2::Line { point: ap, dir: ad }, OffsetLocus2::Line { point: bp, dir: bd }) => {
            if let Some(pt) = line_line_2d(ap, ad, bp, bd) {
                ([Some(pt), None], 1)
            } else {
                ([None, None], 0)
            }
        }
        (OffsetLocus2::Line { point: lp, dir: ld }, OffsetLocus2::Circle { center, radius })
        | (OffsetLocus2::Circle { center, radius }, OffsetLocus2::Line { point: lp, dir: ld }) => {
            line_circle_2d(lp, ld, center, radius)
        }
        (
            OffsetLocus2::Circle {
                center: c0,
                radius: r0,
            },
            OffsetLocus2::Circle {
                center: c1,
                radius: r1,
            },
        ) => circle_circle_2d(c0, r0, c1, r1),
    }
}

/// Foot of the perpendicular from 2-D centre `c` onto `prim`.
pub(crate) fn tangent_point(prim: Primitive2, c: P2) -> Option<P2> {
    match prim {
        Primitive2::Line { p0, p1 } => {
            let d = unit2(sub2(p1, p0));
            let s = (c[0] - p0[0]) * d[0] + (c[1] - p0[1]) * d[1];
            Some([p0[0] + d[0] * s, p0[1] + d[1] * s])
        }
        Primitive2::Circle { center, radius } => {
            let v = sub2(c, center);
            let m = v[0].dhypot(v[1]);
            if m < 1e-12 {
                return None;
            }
            Some([center[0] + v[0] / m * radius, center[1] + v[1] / m * radius])
        }
    }
}

fn arc_angle(plane: Plane3, center: P3, pt3: P3) -> f64 {
    let v = sub3(pt3, center);
    dot3(v, plane.y_axis).datan2(dot3(v, plane.x_axis))
}

fn angle_in_span(phi: f64, sa: f64, ea: f64) -> bool {
    let tau = 2.0 * std::f64::consts::PI;
    let rel = (phi - sa).rem_euclid(tau);
    rel <= (ea - sa) + 1e-9
}

pub(crate) fn on_input(prim: Primitive3, pt3: P3) -> bool {
    match prim {
        Primitive3::Line { p0, p1 } => {
            let d = sub3(p1, p0);
            let dd = dot3(d, d);
            if dd < 1e-18 {
                return false;
            }
            let s = dot3(sub3(pt3, p0), d) / dd;
            (-1e-9..=1.0 + 1e-9).contains(&s)
        }
        Primitive3::Circle { .. } => true,
        Primitive3::Arc {
            center,
            plane,
            start_angle,
            end_angle,
            ..
        } => angle_in_span(arc_angle(plane, center, pt3), start_angle, end_angle),
    }
}

/// All valid on-input fillet candidates between two coplanar primitives.
pub fn primitive_candidates(
    pa: Primitive3,
    pb: Primitive3,
    radius: f64,
    tol: f64,
) -> Result<Vec<PrimitiveCandidate>, i32> {
    primitive_candidates_within(pa, pb, radius, tol, true)
}

/// As `primitive_candidates`; `bounded = false` also keeps tangent points past an input's
/// extent (the caller extends that input exactly).
fn primitive_candidates_within(
    pa: Primitive3,
    pb: Primitive3,
    radius: f64,
    tol: f64,
    bounded: bool,
) -> Result<Vec<PrimitiveCandidate>, i32> {
    if !radius.is_finite() || !tol.is_finite() || tol < 0.0 {
        return Err(ERR_INPUT);
    }
    if radius <= 0.0 {
        return Err(ERR_NONPOSITIVE_RADIUS);
    }
    let pl = common_plane(pa, pb);
    let la = to_plane(pa, pl);
    let lb = to_plane(pb, pl);
    if let (Primitive2::Circle { center: ca, .. }, Primitive2::Circle { center: cb, .. }) = (la, lb)
    {
        if dist2(ca, cb) < tol {
            return Err(ERR_CONCENTRIC);
        }
    }

    let (loci_a, na) = offset_loci(la, radius);
    let (loci_b, nb) = offset_loci(lb, radius);
    let mut out = Vec::new();
    for ca in loci_a.into_iter().take(na).flatten() {
        for cb in loci_b.into_iter().take(nb).flatten() {
            let (pts, np) = locus_intersections(ca, cb);
            for c in pts.into_iter().take(np).flatten() {
                let (Some(tan_a), Some(tan_b)) = (tangent_point(la, c), tangent_point(lb, c))
                else {
                    continue;
                };
                if (dist2(c, tan_a) - radius).abs() > 1e-6
                    || (dist2(c, tan_b) - radius).abs() > 1e-6
                {
                    continue;
                }
                let ta3 = from_plane(tan_a, pl.origin, pl.x_axis, pl.y_axis);
                let tb3 = from_plane(tan_b, pl.origin, pl.x_axis, pl.y_axis);
                if bounded && (!on_input(pa, ta3) || !on_input(pb, tb3)) {
                    continue;
                }
                let c3 = from_plane(c, pl.origin, pl.x_axis, pl.y_axis);
                let sweep = sweep_angle(c3, ta3, tb3);
                out.push(PrimitiveCandidate {
                    centre: c3,
                    ta3,
                    tb3,
                    normal: pl.z_axis,
                    sweep,
                });
            }
        }
    }
    Ok(out)
}

/// Closed-form fillet between two primitives (smallest-sweep valid candidate).
pub fn fillet_primitives(
    pa: Primitive3,
    pb: Primitive3,
    radius: f64,
    tol: f64,
) -> Result<PrimitiveFilletSolution, i32> {
    let cands = primitive_candidates(pa, pb, radius, tol)?;
    let mut best: Option<PrimitiveCandidate> = None;
    for cand in cands {
        if best.is_none_or(|b| cand.sweep < b.sweep) {
            best = Some(cand);
        }
    }
    let chosen = best.ok_or(ERR_NO_FIT)?;
    let mid = arc_midpoint(chosen.centre, chosen.ta3, chosen.tb3, radius)
        .ok_or(ERR_COINCIDENT_TANGENTS)?;
    Ok(PrimitiveFilletSolution {
        centre: chosen.centre,
        ta3: chosen.ta3,
        mid,
        tb3: chosen.tb3,
        normal: chosen.normal,
        sweep: chosen.sweep,
    })
}

// ---------------------------------------------------------------------------
// ExtendArcsBy=Line primitive fillet & chamfer (tangent-line arc extension)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub struct PrimitiveFilletExtSolution {
    pub centre: P3,
    pub ta3: P3,
    pub mid: P3,
    pub tb3: P3,
    pub normal: P3,
    pub sweep: f64,
    pub ext_mode_a: u32,
    pub ext_anchor_a: P3,
    pub ext_mode_b: u32,
    pub ext_anchor_b: P3,
}

#[derive(Debug, Clone, Copy)]
pub struct PrimitiveChamferExtSolution {
    pub pa3: P3,
    pub pb3: P3,
    pub arm_a: f64,
    pub arm_b: f64,
    pub ext_mode_a: u32,
    pub ext_anchor_a: P3,
    pub ext_mode_b: u32,
    pub ext_anchor_b: P3,
}

fn arc_point_3d(center: P3, radius: f64, plane: Plane3, angle: f64) -> P3 {
    let (s, c) = angle.dsin_cos();
    [
        center[0] + radius * (c * plane.x_axis[0] + s * plane.y_axis[0]),
        center[1] + radius * (c * plane.x_axis[1] + s * plane.y_axis[1]),
        center[2] + radius * (c * plane.x_axis[2] + s * plane.y_axis[2]),
    ]
}

fn arc_tangent_rays(prim: Primitive3) -> Option<[(u32, P3, P3); 2]> {
    let Primitive3::Arc {
        center,
        radius,
        plane,
        start_angle,
        end_angle,
    } = prim
    else {
        return None;
    };
    let (ss, cs) = start_angle.dsin_cos();
    let p_start = arc_point_3d(center, radius, plane, start_angle);
    // Outward tangent at start_angle (opposite to increasing-angle tangent -sin*X + cos*Y).
    let d_start = unit3([
        ss * plane.x_axis[0] - cs * plane.y_axis[0],
        ss * plane.x_axis[1] - cs * plane.y_axis[1],
        ss * plane.x_axis[2] - cs * plane.y_axis[2],
    ]);
    let (se, ce) = end_angle.dsin_cos();
    let p_end = arc_point_3d(center, radius, plane, end_angle);
    // Outward tangent at end_angle (along increasing-angle tangent -sin*X + cos*Y).
    let d_end = unit3([
        -se * plane.x_axis[0] + ce * plane.y_axis[0],
        -se * plane.x_axis[1] + ce * plane.y_axis[1],
        -se * plane.x_axis[2] + ce * plane.y_axis[2],
    ]);
    if !(finite3(p_start) && finite3(p_end)) || is_zero3(d_start) || is_zero3(d_end) {
        return None;
    }
    Some([
        (EXT_MODE_ARC_START_LINE, p_start, d_start),
        (EXT_MODE_ARC_END_LINE, p_end, d_end),
    ])
}

fn intersect_ray_line_3d(
    ray_origin: P3,
    ray_dir: P3,
    b0: P3,
    b1: P3,
    tol: f64,
) -> Option<(P3, f64)> {
    let (ok, u, v) = line_line(ray_origin, add3(ray_origin, ray_dir), b0, b1);
    if !ok || !u.is_finite() || !v.is_finite() || u <= 1e-9 {
        return None;
    }
    let qa = add3(ray_origin, scale3(ray_dir, u));
    let qb = add3(b0, scale3(sub3(b1, b0), v));
    if !(finite3(qa) && finite3(qb)) || dist3(qa, qb) > tol.max(1e-6) {
        return None;
    }
    Some((qa, u))
}

fn intersect_ray_ray_3d(oa: P3, da: P3, ob: P3, db: P3, tol: f64) -> Option<(P3, f64, f64)> {
    let (ok, u, v) = line_line(oa, add3(oa, da), ob, add3(ob, db));
    if !ok || !u.is_finite() || !v.is_finite() || u <= 1e-9 || v <= 1e-9 {
        return None;
    }
    let qa = add3(oa, scale3(da, u));
    let qb = add3(ob, scale3(db, v));
    if !(finite3(qa) && finite3(qb)) || dist3(qa, qb) > tol.max(1e-6) {
        return None;
    }
    Some((qa, u, v))
}

fn corner_fillet_from_dirs(
    q: P3,
    dir_a: P3,
    arm_a: f64,
    dir_b: P3,
    arm_b: f64,
    radius: f64,
    normal_hint: P3,
) -> Option<(P3, P3, P3, P3, P3, f64, f64)> {
    let half = dot3(dir_a, dir_b).clamp(-1.0, 1.0).dacos() / 2.0;
    if half.dsin() < 1e-9 || half < 1e-9 {
        return None;
    }
    let tan_len = radius / half.dtan();
    if tan_len > arm_a + 1e-9 || tan_len > arm_b + 1e-9 {
        return None;
    }
    let ta3 = add3(q, scale3(dir_a, tan_len));
    let tb3 = add3(q, scale3(dir_b, tan_len));
    let bisector = unit3(add3(dir_a, dir_b));
    if is_zero3(bisector) {
        return None;
    }
    let centre = add3(q, scale3(bisector, radius / half.dsin()));
    let mid = arc_midpoint(centre, ta3, tb3, radius)?;
    let sweep = sweep_angle(centre, ta3, tb3);
    let n = unit3(cross3(dir_a, dir_b));
    let normal = if is_zero3(n) { normal_hint } else { n };
    Some((centre, ta3, mid, tb3, normal, sweep, tan_len))
}

fn fillet_ray_against_circle_or_arc(
    ray: (u32, P3, P3),
    other: Primitive3,
    radius: f64,
    tol: f64,
    ray_is_a: bool,
    out: &mut Vec<(f64, PrimitiveFilletExtSolution)>,
) {
    let (ray_mode, ray_origin, ray_dir) = ray;
    let plane = match other {
        Primitive3::Circle { plane, .. } | Primitive3::Arc { plane, .. } => plane,
        Primitive3::Line { .. } => return,
    };
    if dot3(sub3(ray_origin, plane.origin), plane.z_axis).abs() > tol.max(1e-6)
        || dot3(ray_dir, plane.z_axis).abs() > 1e-6
    {
        return;
    }
    let la = Primitive2::Line {
        p0: proj_pt(ray_origin, plane.origin, plane.x_axis, plane.y_axis),
        p1: proj_pt(
            add3(ray_origin, ray_dir),
            plane.origin,
            plane.x_axis,
            plane.y_axis,
        ),
    };
    let lb = to_plane(other, plane);
    let (loci_a, na) = offset_loci(la, radius);
    let (loci_b, nb) = offset_loci(lb, radius);
    for ca in loci_a.into_iter().take(na).flatten() {
        for cb in loci_b.into_iter().take(nb).flatten() {
            let (pts, np) = locus_intersections(ca, cb);
            for c in pts.into_iter().take(np).flatten() {
                let (Some(tan_r), Some(tan_o)) = (tangent_point(la, c), tangent_point(lb, c))
                else {
                    continue;
                };
                if (dist2(c, tan_r) - radius).abs() > 1e-6
                    || (dist2(c, tan_o) - radius).abs() > 1e-6
                {
                    continue;
                }
                let tr3 = from_plane(tan_r, plane.origin, plane.x_axis, plane.y_axis);
                let to3 = from_plane(tan_o, plane.origin, plane.x_axis, plane.y_axis);
                let s_r = dot3(sub3(tr3, ray_origin), ray_dir);
                if s_r < -1e-9 || !on_input(other, to3) {
                    continue;
                }
                let c3 = from_plane(c, plane.origin, plane.x_axis, plane.y_axis);
                let (ta3, tb3) = if ray_is_a { (tr3, to3) } else { (to3, tr3) };
                let Some(mid) = arc_midpoint(c3, ta3, tb3, radius) else {
                    continue;
                };
                let sweep = sweep_angle(c3, ta3, tb3);
                let (ext_mode_a, ext_anchor_a, ext_mode_b, ext_anchor_b) = if ray_is_a {
                    (ray_mode, ray_origin, EXT_MODE_NONE, [0.0; 3])
                } else {
                    (EXT_MODE_NONE, [0.0; 3], ray_mode, ray_origin)
                };
                out.push((
                    s_r.max(0.0),
                    PrimitiveFilletExtSolution {
                        centre: c3,
                        ta3,
                        mid,
                        tb3,
                        normal: plane.z_axis,
                        sweep,
                        ext_mode_a,
                        ext_anchor_a,
                        ext_mode_b,
                        ext_anchor_b,
                    },
                ));
            }
        }
    }
}

/// The same circle as an arc primitive (an arc's `ExtendArcsBy=Arc` locus).
fn arc_as_circle(prim: Primitive3) -> Primitive3 {
    match prim {
        Primitive3::Arc {
            center,
            radius,
            plane,
            ..
        } => Primitive3::Circle {
            center,
            radius,
            plane,
        },
        other => other,
    }
}

/// `ExtendArcsBy=Arc` extension needed for `prim` to reach the on-circle point `pt3`.
/// `None` when `pt3` already lies within the span (or `prim` is not an arc); otherwise
/// `(mode, midpoint of the extended arc, extension length r * gap)`, extending the
/// nearer end by the smaller angular gap.
fn arc_circle_extension(prim: Primitive3, pt3: P3) -> Option<(u32, P3, f64)> {
    let Primitive3::Arc {
        center,
        radius,
        plane,
        start_angle,
        end_angle,
    } = prim
    else {
        return None;
    };
    let phi = arc_angle(plane, center, pt3);
    if angle_in_span(phi, start_angle, end_angle) {
        return None;
    }
    let tau = 2.0 * std::f64::consts::PI;
    let gap_end = (phi - end_angle).rem_euclid(tau);
    let gap_start = (start_angle - phi).rem_euclid(tau);
    if gap_end <= gap_start {
        let mid = arc_point_3d(
            center,
            radius,
            plane,
            0.5 * (start_angle + end_angle + gap_end),
        );
        Some((EXT_MODE_ARC_END_ARC, mid, radius * gap_end))
    } else {
        let mid = arc_point_3d(
            center,
            radius,
            plane,
            0.5 * (start_angle - gap_start + end_angle),
        );
        Some((EXT_MODE_ARC_START_ARC, mid, radius * gap_start))
    }
}

/// Straight extension a line needs to reach its foot `pt3`: `Some(0)` within the segment,
/// `Some(len)` past one end; non-lines give `Some(0)`, a degenerate line `None`.
fn line_extension(prim: Primitive3, pt3: P3) -> Option<f64> {
    let Primitive3::Line { p0, p1 } = prim else {
        return Some(0.0);
    };
    let d = sub3(p1, p0);
    let len = dot3(d, d).sqrt();
    if len < 1e-12 {
        return None;
    }
    let s = dot3(sub3(pt3, p0), d) / len;
    Some((-s).max(0.0) + (s - len).max(0.0))
}

/// `ExtendArcsBy=Arc` primitive fillet: arcs act as their full circles, and an arc whose
/// tangent point falls outside its span is extended along that circle (radius kept).
/// Picks the candidate with the least total extension, then the smallest sweep.
///
/// The extended curves must meet. MEASURED (BH-09): a line and an arc whose full circle
/// misses that line are refused by the reference application's default Fillet, while
/// `ExtendArcsBy=Line` succeeds on the same pair. DERIVED: the test is "do the extended
/// curves meet", the same corner the chamfer needs.
fn fillet_primitives_arc_ext(
    pa: Primitive3,
    pb: Primitive3,
    radius: f64,
    tol: f64,
) -> Result<PrimitiveFilletExtSolution, i32> {
    if !matches!(pa, Primitive3::Arc { .. }) && !matches!(pb, Primitive3::Arc { .. }) {
        return Err(ERR_NO_FIT);
    }
    if extended_meeting_points(pa, pb).is_empty() {
        return Err(ERR_NO_FIT);
    }
    let cands =
        primitive_candidates_within(arc_as_circle(pa), arc_as_circle(pb), radius, tol, false)?;
    let mut best: Option<(f64, PrimitiveFilletExtSolution)> = None;
    for cand in cands {
        let ea = arc_circle_extension(pa, cand.ta3);
        let eb = arc_circle_extension(pb, cand.tb3);
        // Lines extend straight (exact), as line/line fillets already do.
        let (Some(la), Some(lb)) = (line_extension(pa, cand.ta3), line_extension(pb, cand.tb3))
        else {
            continue;
        };
        let ext_len = ea.map_or(0.0, |e| e.2) + eb.map_or(0.0, |e| e.2) + la + lb;
        let Some(mid) = arc_midpoint(cand.centre, cand.ta3, cand.tb3, radius) else {
            continue;
        };
        let sol = PrimitiveFilletExtSolution {
            centre: cand.centre,
            ta3: cand.ta3,
            mid,
            tb3: cand.tb3,
            normal: cand.normal,
            sweep: cand.sweep,
            ext_mode_a: ea.map_or(EXT_MODE_NONE, |e| e.0),
            ext_anchor_a: ea.map_or([0.0; 3], |e| e.1),
            ext_mode_b: eb.map_or(EXT_MODE_NONE, |e| e.0),
            ext_anchor_b: eb.map_or([0.0; 3], |e| e.1),
        };
        if best.is_none_or(|(b_len, b)| {
            ext_len < b_len - 1e-12 || (ext_len <= b_len + 1e-12 && sol.sweep < b.sweep)
        }) {
            best = Some((ext_len, sol));
        }
    }
    best.map(|(_, s)| s).ok_or(ERR_NO_FIT)
}

/// Walk `dist` back along an arc's circle from the corner `q` (outside the span) toward the
/// arc body. Returns `(point, arm, mode, anchor)`; `mode`/`anchor` describe an extension
/// still needed when the chamfer point stays outside the original span.
fn walk_back_arc_circle_ext(
    prim: Primitive3,
    q: P3,
    dist: f64,
) -> Result<(P3, f64, u32, P3, f64), f64> {
    let Primitive3::Arc {
        center,
        radius,
        plane,
        start_angle,
        end_angle,
    } = prim
    else {
        return Err(0.0);
    };
    let Some((mode, _, gap_len)) = arc_circle_extension(prim, q) else {
        return Err(0.0);
    };
    let arm = gap_len + radius * (end_angle - start_angle).abs();
    if dist > arm + 1e-12 {
        return Err(arm);
    }
    let phi = if mode == EXT_MODE_ARC_END_ARC {
        end_angle + (gap_len - dist) / radius
    } else {
        start_angle - (gap_len - dist) / radius
    };
    let pt = arc_point_3d(center, radius, plane, phi);
    match arc_circle_extension(prim, pt) {
        Some((m, mid, _)) if dist < gap_len - 1e-12 => Ok((pt, arm, m, mid, gap_len)),
        _ => Ok((pt, arm, EXT_MODE_NONE, [0.0; 3], gap_len)),
    }
}

/// Points where the two primitives meet once every arc is taken as its full circle and
/// every line runs on past its ends.
fn extended_meeting_points(pa: Primitive3, pb: Primitive3) -> Vec<P3> {
    let pl = common_plane(pa, pb);
    let la = to_plane(arc_as_circle(pa), pl);
    let lb = to_plane(arc_as_circle(pb), pl);
    let (pts, n) = match (la, lb) {
        (Primitive2::Line { p0, p1 }, Primitive2::Circle { center, radius })
        | (Primitive2::Circle { center, radius }, Primitive2::Line { p0, p1 }) => {
            line_circle_2d(p0, unit2(sub2(p1, p0)), center, radius)
        }
        (
            Primitive2::Circle {
                center: c0,
                radius: r0,
            },
            Primitive2::Circle {
                center: c1,
                radius: r1,
            },
        ) => circle_circle_2d(c0, r0, c1, r1),
        _ => ([None, None], 0),
    };
    pts.into_iter()
        .take(n)
        .flatten()
        .map(|p| from_plane(p, pl.origin, pl.x_axis, pl.y_axis))
        .collect()
}

/// [`extended_meeting_points`] with lines kept as bounded segments.
fn relaxed_meeting_points(pa: Primitive3, pb: Primitive3) -> Vec<P3> {
    let in_line = |p: Primitive3, q: P3| !matches!(p, Primitive3::Line { .. }) || on_input(p, q);
    extended_meeting_points(pa, pb)
        .into_iter()
        .filter(|&q| in_line(pa, q) && in_line(pb, q))
        .collect()
}

/// Walk `dist` from corner `q` along a primitive that `q` lies ON (line or within-span arc).
fn walk_back_on_primitive(prim: Primitive3, q: P3, dist: f64) -> Result<(P3, f64), f64> {
    match prim {
        Primitive3::Line { p0, p1 } => {
            let far = if dist3(q, p1) >= dist3(q, p0) { p1 } else { p0 };
            let arm = dist3(q, far);
            if dist > arm + 1e-12 {
                return Err(arm);
            }
            Ok((add3(q, scale3(unit3(sub3(far, q)), dist)), arm))
        }
        _ => walk_back_arc_or_circle(prim, q, dist),
    }
}

/// `ExtendArcsBy=Arc` primitive chamfer: an arc is extended along its circle until it meets
/// the other curve, then the chamfer distances are measured back from that corner.
fn chamfer_primitives_arc_ext(
    pa: Primitive3,
    pb: Primitive3,
    dist_a: f64,
    dist_b: f64,
) -> Result<PrimitiveChamferExtSolution, (i32, f64, f64)> {
    let mut best: Option<(f64, PrimitiveChamferExtSolution)> = None;
    let mut too_large: Option<(f64, f64)> = None;
    let side = |prim: Primitive3, q: P3, dist: f64| -> Result<(P3, f64, u32, P3, f64), f64> {
        if arc_circle_extension(prim, q).is_some() {
            walk_back_arc_circle_ext(prim, q, dist)
        } else {
            walk_back_on_primitive(prim, q, dist)
                .map(|(p, arm)| (p, arm, EXT_MODE_NONE, [0.0; 3], 0.0))
        }
    };
    for q in relaxed_meeting_points(pa, pb) {
        match (side(pa, q, dist_a), side(pb, q, dist_b)) {
            (Ok((pa3, arm_a, em_a, anc_a, ga)), Ok((pb3, arm_b, em_b, anc_b, gb))) => {
                let sol = PrimitiveChamferExtSolution {
                    pa3,
                    pb3,
                    arm_a,
                    arm_b,
                    ext_mode_a: em_a,
                    ext_anchor_a: anc_a,
                    ext_mode_b: em_b,
                    ext_anchor_b: anc_b,
                };
                if best.is_none_or(|(b_len, _)| ga + gb < b_len) {
                    best = Some((ga + gb, sol));
                }
            }
            (Err(arm_a), Ok((_, arm_b, ..)))
            | (Ok((_, arm_a, ..)), Err(arm_b))
            | (Err(arm_a), Err(arm_b)) => {
                too_large = Some((arm_a, arm_b));
            }
        }
    }
    if let Some((_, sol)) = best {
        return Ok(sol);
    }
    if let Some((arm_a, arm_b)) = too_large {
        return Err((ERR_DIST_TOO_LARGE, arm_a, arm_b));
    }
    Err((ERR_NO_HITS, 0.0, 0.0))
}

/// Closed-form primitive/primitive fillet supporting `ExtendArcsBy=Arc` (extend a short arc
/// along its own circle, radius kept) and `ExtendArcsBy=Line` (extend a short arc by a
/// tangent line at its end).
pub fn fillet_primitives_ext(
    pa: Primitive3,
    pb: Primitive3,
    radius: f64,
    tol: f64,
    extend_arcs_by: u32,
) -> Result<PrimitiveFilletExtSolution, i32> {
    if !radius.is_finite() || !tol.is_finite() || tol < 0.0 {
        return Err(ERR_INPUT);
    }
    if radius <= 0.0 {
        return Err(ERR_NONPOSITIVE_RADIUS);
    }
    if extend_arcs_by != EXTEND_ARCS_ARC && extend_arcs_by != EXTEND_ARCS_LINE {
        return Err(ERR_INPUT);
    }
    match fillet_primitives(pa, pb, radius, tol) {
        Ok(sol) => {
            return Ok(PrimitiveFilletExtSolution {
                centre: sol.centre,
                ta3: sol.ta3,
                mid: sol.mid,
                tb3: sol.tb3,
                normal: sol.normal,
                sweep: sol.sweep,
                ext_mode_a: EXT_MODE_NONE,
                ext_anchor_a: [0.0; 3],
                ext_mode_b: EXT_MODE_NONE,
                ext_anchor_b: [0.0; 3],
            });
        }
        Err(ERR_NO_FIT) if extend_arcs_by == EXTEND_ARCS_ARC => {
            return fillet_primitives_arc_ext(pa, pb, radius, tol);
        }
        Err(code) if extend_arcs_by == EXTEND_ARCS_ARC => return Err(code),
        Err(ERR_CONCENTRIC) => return Err(ERR_CONCENTRIC),
        Err(ERR_INPUT) => return Err(ERR_INPUT),
        Err(ERR_NONPOSITIVE_RADIUS) => return Err(ERR_NONPOSITIVE_RADIUS),
        Err(_) => {}
    }

    let rays_a = arc_tangent_rays(pa);
    let rays_b = arc_tangent_rays(pb);
    if rays_a.is_none() && rays_b.is_none() {
        return Err(ERR_NO_FIT);
    }

    let pl = common_plane(pa, pb);
    let mut cands: Vec<(f64, PrimitiveFilletExtSolution)> = Vec::new();

    // Ray of A + Line B
    if let (Some(ra_list), Primitive3::Line { p0: b0, p1: b1 }) = (rays_a, pb) {
        for (mode_a, orig_a, dir_ray_a) in ra_list {
            let Some((q, u)) = intersect_ray_line_3d(orig_a, dir_ray_a, b0, b1, tol) else {
                continue;
            };
            let far_b = if dist3(q, b1) >= dist3(q, b0) { b1 } else { b0 };
            let arm_b = dist3(q, far_b);
            let dir_b = unit3(sub3(far_b, q));
            let dir_a = scale3(dir_ray_a, -1.0);
            if let Some((centre, ta3, mid, tb3, normal, sweep, tan_len)) =
                corner_fillet_from_dirs(q, dir_a, u, dir_b, arm_b, radius, pl.z_axis)
            {
                cands.push((
                    (u - tan_len).max(0.0),
                    PrimitiveFilletExtSolution {
                        centre,
                        ta3,
                        mid,
                        tb3,
                        normal,
                        sweep,
                        ext_mode_a: mode_a,
                        ext_anchor_a: orig_a,
                        ext_mode_b: EXT_MODE_NONE,
                        ext_anchor_b: [0.0; 3],
                    },
                ));
            }
        }
    }

    // Line A + Ray of B
    if let (Primitive3::Line { p0: a0, p1: a1 }, Some(rb_list)) = (pa, rays_b) {
        for (mode_b, orig_b, dir_ray_b) in rb_list {
            let Some((q, u)) = intersect_ray_line_3d(orig_b, dir_ray_b, a0, a1, tol) else {
                continue;
            };
            let far_a = if dist3(q, a1) >= dist3(q, a0) { a1 } else { a0 };
            let arm_a = dist3(q, far_a);
            let dir_a = unit3(sub3(far_a, q));
            let dir_b = scale3(dir_ray_b, -1.0);
            if let Some((centre, ta3, mid, tb3, normal, sweep, tan_len)) =
                corner_fillet_from_dirs(q, dir_a, arm_a, dir_b, u, radius, pl.z_axis)
            {
                cands.push((
                    (u - tan_len).max(0.0),
                    PrimitiveFilletExtSolution {
                        centre,
                        ta3,
                        mid,
                        tb3,
                        normal,
                        sweep,
                        ext_mode_a: EXT_MODE_NONE,
                        ext_anchor_a: [0.0; 3],
                        ext_mode_b: mode_b,
                        ext_anchor_b: orig_b,
                    },
                ));
            }
        }
    }

    // Ray of A + Ray of B (both arcs)
    if let (Some(ra_list), Some(rb_list)) = (rays_a, rays_b) {
        for (mode_a, orig_a, dir_ray_a) in ra_list {
            for (mode_b, orig_b, dir_ray_b) in rb_list {
                let Some((q, ua, ub)) =
                    intersect_ray_ray_3d(orig_a, dir_ray_a, orig_b, dir_ray_b, tol)
                else {
                    continue;
                };
                let dir_a = scale3(dir_ray_a, -1.0);
                let dir_b = scale3(dir_ray_b, -1.0);
                if let Some((centre, ta3, mid, tb3, normal, sweep, tan_len)) =
                    corner_fillet_from_dirs(q, dir_a, ua, dir_b, ub, radius, pl.z_axis)
                {
                    let ext_len = (ua - tan_len).max(0.0) + (ub - tan_len).max(0.0);
                    cands.push((
                        ext_len,
                        PrimitiveFilletExtSolution {
                            centre,
                            ta3,
                            mid,
                            tb3,
                            normal,
                            sweep,
                            ext_mode_a: mode_a,
                            ext_anchor_a: orig_a,
                            ext_mode_b: mode_b,
                            ext_anchor_b: orig_b,
                        },
                    ));
                }
            }
        }
    }

    // Ray of A + Arc/Circle B
    if let Some(ra_list) = rays_a {
        if matches!(pb, Primitive3::Circle { .. } | Primitive3::Arc { .. }) {
            for ray_a in ra_list {
                fillet_ray_against_circle_or_arc(ray_a, pb, radius, tol, true, &mut cands);
            }
        }
    }

    // Arc/Circle A + Ray of B
    if let Some(rb_list) = rays_b {
        if matches!(pa, Primitive3::Circle { .. } | Primitive3::Arc { .. }) {
            for ray_b in rb_list {
                fillet_ray_against_circle_or_arc(ray_b, pa, radius, tol, false, &mut cands);
            }
        }
    }

    cands
        .into_iter()
        .min_by(|(ea, sa), (eb, sb)| ea.total_cmp(eb).then_with(|| sa.sweep.total_cmp(&sb.sweep)))
        .map(|(_, s)| s)
        .ok_or(ERR_NO_FIT)
}

fn walk_back_extended_arc(
    arc: Primitive3,
    ext_mode: u32,
    ray_origin: P3,
    ray_dir: P3,
    q: P3,
    u: f64,
    dist: f64,
) -> Result<(P3, f64, u32, P3), f64> {
    let Primitive3::Arc {
        center,
        radius,
        plane,
        start_angle,
        end_angle,
    } = arc
    else {
        return Err(0.0);
    };
    let arc_len = radius * (end_angle - start_angle).abs();
    let total_arm = u + arc_len;
    if dist > total_arm + 1e-12 {
        return Err(total_arm);
    }
    if dist <= u + 1e-12 {
        let pt = add3(q, scale3(scale3(ray_dir, -1.0), dist));
        return Ok((pt, total_arm, ext_mode, ray_origin));
    }
    let rem = dist - u;
    let phi = if ext_mode == EXT_MODE_ARC_END_LINE {
        end_angle - rem / radius
    } else {
        start_angle + rem / radius
    };
    let pt = arc_point_3d(center, radius, plane, phi);
    Ok((pt, total_arm, EXT_MODE_NONE, [0.0; 3]))
}

fn walk_back_arc_or_circle(prim: Primitive3, q: P3, dist: f64) -> Result<(P3, f64), f64> {
    match prim {
        Primitive3::Arc {
            center,
            radius,
            plane,
            start_angle,
            end_angle,
        } => {
            let tau = 2.0 * std::f64::consts::PI;
            let span = (end_angle - start_angle).abs();
            let rel = (arc_angle(plane, center, q) - start_angle)
                .rem_euclid(tau)
                .clamp(0.0, span);
            let len_to_start = radius * rel;
            let len_to_end = radius * (span - rel);
            if len_to_end >= len_to_start {
                if dist > len_to_end + 1e-12 {
                    return Err(len_to_end);
                }
                let phi = start_angle + rel + dist / radius;
                Ok((arc_point_3d(center, radius, plane, phi), len_to_end))
            } else {
                if dist > len_to_start + 1e-12 {
                    return Err(len_to_start);
                }
                let phi = start_angle + rel - dist / radius;
                Ok((arc_point_3d(center, radius, plane, phi), len_to_start))
            }
        }
        Primitive3::Circle {
            center,
            radius,
            plane,
        } => {
            let circ = 2.0 * std::f64::consts::PI * radius;
            if dist > circ + 1e-12 {
                return Err(circ);
            }
            let phi = arc_angle(plane, center, q) + dist / radius;
            Ok((arc_point_3d(center, radius, plane, phi), circ))
        }
        Primitive3::Line { .. } => Err(0.0),
    }
}

/// Primitive/primitive chamfer with `ExtendArcsBy=Line` (extend a short arc by a tangent line
/// at its end to meet the other curve, then measure chamfer distances back from the intersection).
pub fn chamfer_primitives_ext(
    pa: Primitive3,
    pb: Primitive3,
    dist_a: f64,
    dist_b: f64,
    tol: f64,
    extend_arcs_by: u32,
) -> Result<PrimitiveChamferExtSolution, (i32, f64, f64)> {
    if !dist_a.is_finite() || !dist_b.is_finite() || !tol.is_finite() || tol < 0.0 {
        return Err((ERR_INPUT, 0.0, 0.0));
    }
    if dist_a < 0.0 || dist_b < 0.0 {
        return Err((ERR_NEGATIVE_DIST, 0.0, 0.0));
    }
    if extend_arcs_by != EXTEND_ARCS_ARC && extend_arcs_by != EXTEND_ARCS_LINE {
        return Err((ERR_INPUT, 0.0, 0.0));
    }
    if extend_arcs_by == EXTEND_ARCS_ARC {
        return chamfer_primitives_arc_ext(pa, pb, dist_a, dist_b);
    }

    let rays_a = arc_tangent_rays(pa);
    let rays_b = arc_tangent_rays(pb);
    if rays_a.is_none() && rays_b.is_none() {
        return Err((ERR_NO_HITS, 0.0, 0.0));
    }

    let mut cands: Vec<(f64, PrimitiveChamferExtSolution)> = Vec::new();
    let mut too_large: Option<(f64, f64)> = None;

    // Ray of A + Line B
    if let (Some(ra_list), Primitive3::Line { p0: b0, p1: b1 }) = (rays_a, pb) {
        for (mode_a, orig_a, dir_ray_a) in ra_list {
            let Some((q, u)) = intersect_ray_line_3d(orig_a, dir_ray_a, b0, b1, tol) else {
                continue;
            };
            let far_b = if dist3(q, b1) >= dist3(q, b0) { b1 } else { b0 };
            let arm_b = dist3(q, far_b);
            let dir_b = unit3(sub3(far_b, q));
            match walk_back_extended_arc(pa, mode_a, orig_a, dir_ray_a, q, u, dist_a) {
                Ok((pa3, arm_a, em_a, anc_a)) => {
                    if dist_b > arm_b + 1e-12 {
                        too_large = Some((arm_a, arm_b));
                        continue;
                    }
                    let pb3 = add3(q, scale3(dir_b, dist_b));
                    cands.push((
                        u,
                        PrimitiveChamferExtSolution {
                            pa3,
                            pb3,
                            arm_a,
                            arm_b,
                            ext_mode_a: em_a,
                            ext_anchor_a: anc_a,
                            ext_mode_b: EXT_MODE_NONE,
                            ext_anchor_b: [0.0; 3],
                        },
                    ));
                }
                Err(arm_a) => {
                    too_large = Some((arm_a, arm_b));
                }
            }
        }
    }

    // Line A + Ray of B
    if let (Primitive3::Line { p0: a0, p1: a1 }, Some(rb_list)) = (pa, rays_b) {
        for (mode_b, orig_b, dir_ray_b) in rb_list {
            let Some((q, u)) = intersect_ray_line_3d(orig_b, dir_ray_b, a0, a1, tol) else {
                continue;
            };
            let far_a = if dist3(q, a1) >= dist3(q, a0) { a1 } else { a0 };
            let arm_a = dist3(q, far_a);
            let dir_a = unit3(sub3(far_a, q));
            match walk_back_extended_arc(pb, mode_b, orig_b, dir_ray_b, q, u, dist_b) {
                Ok((pb3, arm_b, em_b, anc_b)) => {
                    if dist_a > arm_a + 1e-12 {
                        too_large = Some((arm_a, arm_b));
                        continue;
                    }
                    let pa3 = add3(q, scale3(dir_a, dist_a));
                    cands.push((
                        u,
                        PrimitiveChamferExtSolution {
                            pa3,
                            pb3,
                            arm_a,
                            arm_b,
                            ext_mode_a: EXT_MODE_NONE,
                            ext_anchor_a: [0.0; 3],
                            ext_mode_b: em_b,
                            ext_anchor_b: anc_b,
                        },
                    ));
                }
                Err(arm_b) => {
                    too_large = Some((arm_a, arm_b));
                }
            }
        }
    }

    // Ray of A + Ray of B (both arcs)
    if let (Some(ra_list), Some(rb_list)) = (rays_a, rays_b) {
        for (mode_a, orig_a, dir_ray_a) in ra_list {
            for (mode_b, orig_b, dir_ray_b) in rb_list {
                let Some((q, ua, ub)) =
                    intersect_ray_ray_3d(orig_a, dir_ray_a, orig_b, dir_ray_b, tol)
                else {
                    continue;
                };
                match (
                    walk_back_extended_arc(pa, mode_a, orig_a, dir_ray_a, q, ua, dist_a),
                    walk_back_extended_arc(pb, mode_b, orig_b, dir_ray_b, q, ub, dist_b),
                ) {
                    (Ok((pa3, arm_a, em_a, anc_a)), Ok((pb3, arm_b, em_b, anc_b))) => {
                        cands.push((
                            ua + ub,
                            PrimitiveChamferExtSolution {
                                pa3,
                                pb3,
                                arm_a,
                                arm_b,
                                ext_mode_a: em_a,
                                ext_anchor_a: anc_a,
                                ext_mode_b: em_b,
                                ext_anchor_b: anc_b,
                            },
                        ));
                    }
                    (Err(arm_a), Ok((_, arm_b, _, _)))
                    | (Ok((_, arm_a, _, _)), Err(arm_b))
                    | (Err(arm_a), Err(arm_b)) => {
                        too_large = Some((arm_a, arm_b));
                    }
                }
            }
        }
    }

    // Ray of A + Arc/Circle B
    if let Some(ra_list) = rays_a {
        if let Primitive3::Circle {
            center,
            radius,
            plane,
        }
        | Primitive3::Arc {
            center,
            radius,
            plane,
            ..
        } = pb
        {
            for (mode_a, orig_a, dir_ray_a) in ra_list {
                if dot3(sub3(orig_a, plane.origin), plane.z_axis).abs() > tol.max(1e-6)
                    || dot3(dir_ray_a, plane.z_axis).abs() > 1e-6
                {
                    continue;
                }
                let lp = proj_pt(orig_a, plane.origin, plane.x_axis, plane.y_axis);
                let ld = unit2(proj_dir(dir_ray_a, plane.x_axis, plane.y_axis));
                let c2 = proj_pt(center, plane.origin, plane.x_axis, plane.y_axis);
                let (pts, np) = line_circle_2d(lp, ld, c2, radius);
                for q2 in pts.into_iter().take(np).flatten() {
                    let q3 = from_plane(q2, plane.origin, plane.x_axis, plane.y_axis);
                    let u = dot3(sub3(q3, orig_a), dir_ray_a);
                    if u <= 1e-9 || !on_input(pb, q3) {
                        continue;
                    }
                    match (
                        walk_back_extended_arc(pa, mode_a, orig_a, dir_ray_a, q3, u, dist_a),
                        walk_back_arc_or_circle(pb, q3, dist_b),
                    ) {
                        (Ok((pa3, arm_a, em_a, anc_a)), Ok((pb3, arm_b))) => {
                            cands.push((
                                u,
                                PrimitiveChamferExtSolution {
                                    pa3,
                                    pb3,
                                    arm_a,
                                    arm_b,
                                    ext_mode_a: em_a,
                                    ext_anchor_a: anc_a,
                                    ext_mode_b: EXT_MODE_NONE,
                                    ext_anchor_b: [0.0; 3],
                                },
                            ));
                        }
                        (Err(arm_a), Ok((_, arm_b)))
                        | (Ok((_, arm_a, _, _)), Err(arm_b))
                        | (Err(arm_a), Err(arm_b)) => {
                            too_large = Some((arm_a, arm_b));
                        }
                    }
                }
            }
        }
    }

    // Arc/Circle A + Ray of B
    if let Some(rb_list) = rays_b {
        if let Primitive3::Circle {
            center,
            radius,
            plane,
        }
        | Primitive3::Arc {
            center,
            radius,
            plane,
            ..
        } = pa
        {
            for (mode_b, orig_b, dir_ray_b) in rb_list {
                if dot3(sub3(orig_b, plane.origin), plane.z_axis).abs() > tol.max(1e-6)
                    || dot3(dir_ray_b, plane.z_axis).abs() > 1e-6
                {
                    continue;
                }
                let lp = proj_pt(orig_b, plane.origin, plane.x_axis, plane.y_axis);
                let ld = unit2(proj_dir(dir_ray_b, plane.x_axis, plane.y_axis));
                let c2 = proj_pt(center, plane.origin, plane.x_axis, plane.y_axis);
                let (pts, np) = line_circle_2d(lp, ld, c2, radius);
                for q2 in pts.into_iter().take(np).flatten() {
                    let q3 = from_plane(q2, plane.origin, plane.x_axis, plane.y_axis);
                    let u = dot3(sub3(q3, orig_b), dir_ray_b);
                    if u <= 1e-9 || !on_input(pa, q3) {
                        continue;
                    }
                    match (
                        walk_back_arc_or_circle(pa, q3, dist_a),
                        walk_back_extended_arc(pb, mode_b, orig_b, dir_ray_b, q3, u, dist_b),
                    ) {
                        (Ok((pa3, arm_a)), Ok((pb3, arm_b, em_b, anc_b))) => {
                            cands.push((
                                u,
                                PrimitiveChamferExtSolution {
                                    pa3,
                                    pb3,
                                    arm_a,
                                    arm_b,
                                    ext_mode_a: EXT_MODE_NONE,
                                    ext_anchor_a: [0.0; 3],
                                    ext_mode_b: em_b,
                                    ext_anchor_b: anc_b,
                                },
                            ));
                        }
                        (Err(arm_a), Ok((_, arm_b, _, _)))
                        | (Ok((_, arm_a)), Err(arm_b))
                        | (Err(arm_a), Err(arm_b)) => {
                            too_large = Some((arm_a, arm_b));
                        }
                    }
                }
            }
        }
    }

    if let Some((_, best)) = cands
        .into_iter()
        .min_by(|(ua, _), (ub, _)| ua.total_cmp(ub))
    {
        return Ok(best);
    }
    if let Some((arm_a, arm_b)) = too_large {
        return Err((ERR_DIST_TOO_LARGE, arm_a, arm_b));
    }
    Err((ERR_NO_HITS, 0.0, 0.0))
}

// ---------------------------------------------------------------------------
// General NURBS curve/curve fillet (Newton refinement)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub struct NewtonFilletSolution {
    pub centre: P3,
    pub fa3: P3,
    pub fb3: P3,
    pub ta: f64,
    pub tb: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct GeneralFilletSolution {
    pub centre: P3,
    pub fa3: P3,
    pub mid: P3,
    pub fb3: P3,
    pub ta: f64,
    pub tb: f64,
    pub sweep: f64,
}

fn closest_approach_nurbs(
    a: &Nurbs,
    _closed_a: bool,
    b: &Nurbs,
    closed_b: bool,
    n: usize,
) -> (f64, f64, P3, P3, P3) {
    let (t0, t1) = a.domain();
    let mut best: Option<(f64, f64, f64, P3, P3)> = None;
    for i in 0..=n {
        let ta = t0 + (t1 - t0) * (i as f64) / (n as f64);
        let pa = a.point(ta);
        let rb = search(b, pa, closed_b);
        if best.is_none_or(|cur| rb.distance < cur.0) {
            best = Some((rb.distance, ta, rb.t, pa, rb.point));
        }
    }
    let (_, ta, tb, pa3, pb3) = best.expect("n >= 0 produces at least one sample");
    let corner = [
        0.5 * (pa3[0] + pb3[0]),
        0.5 * (pa3[1] + pb3[1]),
        0.5 * (pa3[2] + pb3[2]),
    ];
    let tan_a = unit3(a.point_and_tangent(ta)[1]);
    let tan_b = unit3(b.point_and_tangent(tb)[1]);
    (ta, tb, corner, tan_a, tan_b)
}

/// 2-D Newton refinement for `dist(C, A) = dist(C, B) = radius` on two exact NURBS curves.
///
/// Convergence tolerance: `|dist(C, A) - radius| <= NEWTON_RESIDUAL_TOL` (1e-6) and
/// `|dist(C, B) - radius| <= NEWTON_RESIDUAL_TOL`, with step convergence at 1e-12.
/// Refuses non-convergence, parallel gradients, or feet landing on curve endpoints with
/// `ERR_NO_CONVERGENCE`.
#[allow(clippy::too_many_arguments)]
pub fn fillet_newton_nurbs(
    a: &Nurbs,
    closed_a: bool,
    b: &Nurbs,
    closed_b: bool,
    radius: f64,
    origin: P3,
    e1: P3,
    e2: P3,
    seed: P2,
    max_iters: usize,
) -> Result<NewtonFilletSolution, i32> {
    if !radius.is_finite()
        || !finite3(origin)
        || !finite3(e1)
        || !finite3(e2)
        || !seed[0].is_finite()
        || !seed[1].is_finite()
    {
        return Err(ERR_INPUT);
    }
    if radius <= 0.0 {
        return Err(ERR_NONPOSITIVE_RADIUS);
    }
    let mut c2 = seed;
    let iters = max_iters.clamp(1, 200);
    for _ in 0..iters {
        let c3 = from_plane(c2, origin, e1, e2);
        let ra = search(a, c3, closed_a);
        let rb = search(b, c3, closed_b);
        let (Some(ga), Some(gb)) = (
            proj_dir_unit(sub3(c3, ra.point), e1, e2),
            proj_dir_unit(sub3(c3, rb.point), e1, e2),
        ) else {
            return Err(ERR_NO_CONVERGENCE);
        };
        let f0 = ra.distance - radius;
        let f1 = rb.distance - radius;
        let det = ga[0] * gb[1] - ga[1] * gb[0];
        if det.abs() < 1e-9 {
            return Err(ERR_NO_CONVERGENCE);
        }
        let dx = (f0 * gb[1] - f1 * ga[1]) / det;
        let dy = (ga[0] * f1 - gb[0] * f0) / det;
        c2 = [c2[0] - dx, c2[1] - dy];
        if !c2[0].is_finite() || !c2[1].is_finite() {
            return Err(ERR_NO_CONVERGENCE);
        }
        if dx.dhypot(dy) < NEWTON_STEP_TOL {
            break;
        }
    }
    let c3 = from_plane(c2, origin, e1, e2);
    let ra = search(a, c3, closed_a);
    let rb = search(b, c3, closed_b);
    if (ra.distance - radius).abs() > NEWTON_RESIDUAL_TOL
        || (rb.distance - radius).abs() > NEWTON_RESIDUAL_TOL
    {
        return Err(ERR_NO_CONVERGENCE);
    }
    if ra.at_end || rb.at_end {
        return Err(ERR_NO_CONVERGENCE);
    }
    Ok(NewtonFilletSolution {
        centre: c3,
        fa3: ra.point,
        fb3: rb.point,
        ta: ra.t,
        tb: rb.t,
    })
}

/// General NURBS curve/curve fillet via four-quadrant Newton refinement.
pub fn fillet_general_nurbs(
    a: &Nurbs,
    closed_a: bool,
    b: &Nurbs,
    closed_b: bool,
    radius: f64,
    tol: f64,
) -> Result<GeneralFilletSolution, i32> {
    if !radius.is_finite() || !tol.is_finite() || tol < 0.0 {
        return Err(ERR_INPUT);
    }
    if radius <= 0.0 {
        return Err(ERR_NONPOSITIVE_RADIUS);
    }
    let (_ta0, _tb0, corner, tan_a, tan_b) =
        closest_approach_nurbs(a, closed_a, b, closed_b, CLOSEST_APPROACH_SAMPLES);
    let n = unit3(cross3(tan_a, tan_b));
    if is_zero3(n) {
        return Err(ERR_PARALLEL);
    }
    let e1 = unit3(tan_a);
    let e2 = unit3(cross3(n, e1));
    let na2 = rot90(proj_dir(tan_a, e1, e2));
    let nb2 = rot90(proj_dir(tan_b, e1, e2));

    let mut best: Option<(f64, NewtonFilletSolution)> = None;
    for sa in [1.0, -1.0] {
        for sb in [1.0, -1.0] {
            let seed = [
                radius * (sa * na2[0] + sb * nb2[0]),
                radius * (sa * na2[1] + sb * nb2[1]),
            ];
            if let Ok(sol) = fillet_newton_nurbs(
                a,
                closed_a,
                b,
                closed_b,
                radius,
                corner,
                e1,
                e2,
                seed,
                MAX_NEWTON_ITERS,
            ) {
                let sw = sweep_angle(sol.centre, sol.fa3, sol.fb3);
                if best.is_none_or(|b_cur| sw < b_cur.0) {
                    best = Some((sw, sol));
                }
            }
        }
    }
    let (sw, sol) = best.ok_or(ERR_NO_CONVERGENCE)?;
    let mid = arc_midpoint(sol.centre, sol.fa3, sol.fb3, radius).ok_or(ERR_COINCIDENT_TANGENTS)?;
    Ok(GeneralFilletSolution {
        centre: sol.centre,
        fa3: sol.fa3,
        mid,
        fb3: sol.fb3,
        ta: sol.ta,
        tb: sol.tb,
        sweep: sw,
    })
}

// ---------------------------------------------------------------------------
// General NURBS curve/curve chamfer (exact Gauss-Legendre arc-length walk-back)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub struct GeneralChamferSolution {
    pub pa3: P3,
    pub ta: f64,
    pub pb3: P3,
    pub tb: f64,
    pub arm_a: f64,
    pub arm_b: f64,
}

fn nurbs_speed(curve: &Nurbs, t: f64) -> Option<f64> {
    let [_, d] = curve.point_and_tangent(t);
    let s = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    s.is_finite().then_some(s)
}

fn gauss_span_length(curve: &Nurbs, lo: f64, hi: f64) -> Option<f64> {
    if (hi - lo).abs() < 1e-15 {
        return Some(0.0);
    }
    let half = 0.5 * (hi - lo);
    let mid = 0.5 * (hi + lo);
    let mut acc = 0.0;
    for (&x, &w) in GL8_NODES.iter().zip(GL8_WEIGHTS.iter()) {
        acc += w * nurbs_speed(curve, mid + half * x)?;
    }
    Some(half * acc)
}

fn nurbs_span_cuts(curve: &Nurbs, lo: f64, hi: f64) -> Vec<f64> {
    let (_, knots) = curve.degree_and_knots();
    let grain = (hi - lo).abs() * 1e-12;
    let mut cuts = vec![lo];
    for &k in knots {
        if k > lo + grain && k < hi - grain && cuts.last().is_none_or(|&prev| k - prev > grain) {
            cuts.push(k);
        }
    }
    cuts.push(hi);
    cuts
}

fn nurbs_arc_length(curve: &Nurbs, lo: f64, hi: f64) -> Option<f64> {
    if hi <= lo {
        return Some(0.0);
    }
    let cuts = nurbs_span_cuts(curve, lo, hi);
    let mut total = 0.0;
    for pair in cuts.windows(2) {
        total += gauss_span_length(curve, pair[0], pair[1])?;
    }
    Some(total)
}

fn nurbs_parameter_at_length(curve: &Nurbs, target_s: f64) -> Option<f64> {
    let (t0, t1) = curve.domain();
    let cuts = nurbs_span_cuts(curve, t0, t1);
    let mut cum = Vec::with_capacity(cuts.len());
    cum.push(0.0);
    let mut acc = 0.0;
    for pair in cuts.windows(2) {
        acc += gauss_span_length(curve, pair[0], pair[1])?;
        cum.push(acc);
    }
    let total = acc;
    if target_s < -ARCLEN_TOL || target_s > total + ARCLEN_TOL {
        return None;
    }
    let s = target_s.clamp(0.0, total);
    if s <= ARCLEN_TOL {
        return Some(t0);
    }
    if s >= total - ARCLEN_TOL {
        return Some(t1);
    }
    // Locate the span containing s
    let span = cum
        .partition_point(|&v| v < s)
        .saturating_sub(1)
        .min(cuts.len() - 2);
    let span_base_s = cum[span];
    let span_lo = cuts[span];
    let span_hi = cuts[span + 1];
    let span_len = cum[span + 1] - span_base_s;
    let mut lo = span_lo;
    let mut hi = span_hi;
    let mut t = if span_len > 1e-15 {
        span_lo + (span_hi - span_lo) * ((s - span_base_s) / span_len)
    } else {
        0.5 * (span_lo + span_hi)
    };
    for _ in 0..ARCLEN_NEWTON_STEPS {
        let cur_s = span_base_s + gauss_span_length(curve, span_lo, t)?;
        let f = cur_s - s;
        if f.abs() <= ARCLEN_TOL * 1e-3 {
            break;
        }
        if f > 0.0 {
            hi = t;
        } else {
            lo = t;
        }
        let spd = nurbs_speed(curve, t)?;
        let next = if spd > 1e-12 {
            t - f / spd
        } else {
            0.5 * (lo + hi)
        };
        t = if lo < next && next < hi {
            next
        } else {
            0.5 * (lo + hi)
        };
    }
    Some(t)
}

/// Walk `dist` of arc length along `curve` from `t_corner` toward the farther end.
pub fn walk_back_nurbs(
    curve: &Nurbs,
    t_corner: f64,
    dist: f64,
) -> Result<(P3, f64, f64), (i32, f64)> {
    if !t_corner.is_finite() || !dist.is_finite() {
        return Err((ERR_INPUT, 0.0));
    }
    if dist < 0.0 {
        return Err((ERR_NEGATIVE_DIST, 0.0));
    }
    let (t0, t1) = curve.domain();
    let tc = t_corner.clamp(t0, t1);
    let s_corner = nurbs_arc_length(curve, t0, tc).ok_or((ERR_INPUT, 0.0))?;
    let total = nurbs_arc_length(curve, t0, t1).ok_or((ERR_INPUT, 0.0))?;
    let toward_t1 = (total - s_corner) >= s_corner;
    let arm = if toward_t1 {
        total - s_corner
    } else {
        s_corner
    };
    if dist > arm + 1e-9 {
        return Err((ERR_DIST_TOO_LARGE, arm));
    }
    let s = if toward_t1 {
        s_corner + dist
    } else {
        s_corner - dist
    };
    let t = nurbs_parameter_at_length(curve, s).ok_or((ERR_DIST_TOO_LARGE, arm))?;
    let pt = curve.point(t);
    if !finite3(pt) {
        return Err((ERR_INPUT, arm));
    }
    Ok((pt, t, arm))
}

/// Select the corner crossing nearest closest-approach midpoint and walk both NURBS curves back.
pub fn chamfer_general_nurbs(
    a: &Nurbs,
    closed_a: bool,
    b: &Nurbs,
    closed_b: bool,
    hits: &[(P3, f64, f64)],
    dist_a: f64,
    dist_b: f64,
) -> Result<GeneralChamferSolution, (i32, f64, f64)> {
    if !dist_a.is_finite() || !dist_b.is_finite() {
        return Err((ERR_INPUT, 0.0, 0.0));
    }
    if dist_a < 0.0 || dist_b < 0.0 {
        return Err((ERR_NEGATIVE_DIST, 0.0, 0.0));
    }
    if hits.is_empty() {
        return Err((ERR_NO_HITS, 0.0, 0.0));
    }
    let (_ta, _tb, approx, _, _) =
        closest_approach_nurbs(a, closed_a, b, closed_b, CLOSEST_APPROACH_SAMPLES);
    let mut best_hit = hits[0];
    let mut best_d = dist3(best_hit.0, approx);
    for &h in &hits[1..] {
        let d = dist3(h.0, approx);
        if d < best_d {
            best_d = d;
            best_hit = h;
        }
    }
    let (ta_domain_lo, ta_domain_hi) = a.domain();
    let mut hit_ta = best_hit.1;
    if !hit_ta.is_finite()
        || hit_ta < ta_domain_lo
        || hit_ta > ta_domain_hi
        || dist3(a.point(hit_ta), best_hit.0) > 1e-7
    {
        hit_ta = search(a, best_hit.0, closed_a).t;
    }
    let (tb_domain_lo, tb_domain_hi) = b.domain();
    let mut hit_tb = best_hit.2;
    if !hit_tb.is_finite()
        || hit_tb < tb_domain_lo
        || hit_tb > tb_domain_hi
        || dist3(b.point(hit_tb), best_hit.0) > 1e-7
    {
        hit_tb = search(b, best_hit.0, closed_b).t;
    }
    let (pa3, ta, arm_a) =
        walk_back_nurbs(a, hit_ta, dist_a).map_err(|(code, arm)| (code, arm, 0.0))?;
    let (pb3, tb, arm_b) =
        walk_back_nurbs(b, hit_tb, dist_b).map_err(|(code, arm)| (code, arm_a, arm))?;
    Ok(GeneralChamferSolution {
        pa3,
        ta,
        pb3,
        tb,
        arm_a,
        arm_b,
    })
}

// ---------------------------------------------------------------------------
// Smooth (G2) NURBS extension for Fillet and Chamfer (ExtendOtherCurvesBy=Smooth)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub struct SmoothExtension {
    pub end: u8,
    pub cvs: [P3; 4],
}

#[derive(Debug, Clone, Copy)]
pub struct SmoothGeneralFilletSolution {
    pub fillet: GeneralFilletSolution,
    pub ext_a: Option<SmoothExtension>,
    pub ext_b: Option<SmoothExtension>,
}

#[derive(Debug, Clone, Copy)]
pub struct SmoothGeneralChamferSolution {
    pub chamfer: GeneralChamferSolution,
    pub ext_a: Option<SmoothExtension>,
    pub ext_b: Option<SmoothExtension>,
}

fn cubic_cvs4(q: &[P3; 4]) -> [f64; 16] {
    [
        q[0][0], q[0][1], q[0][2], 1.0, q[1][0], q[1][1], q[1][2], 1.0, q[2][0], q[2][1], q[2][2],
        1.0, q[3][0], q[3][1], q[3][2], 1.0,
    ]
}

fn subdivide_cubic_left(q: [P3; 4], u: f64) -> [P3; 4] {
    let a0 = lerp3(q[0], q[1], u);
    let a1 = lerp3(q[1], q[2], u);
    let a2 = lerp3(q[2], q[3], u);
    let b0 = lerp3(a0, a1, u);
    let b1 = lerp3(a1, a2, u);
    let c0 = lerp3(b0, b1, u);
    [q[0], a0, b0, c0]
}

fn reverse_cubic(q: [P3; 4]) -> [P3; 4] {
    [q[3], q[2], q[1], q[0]]
}

/// Build a single-span cubic Bezier (`u in [0, 1]`) extending `curve` outward from
/// `at_start` (`t0`, outward `-C'(t0)`) or end (`t1`, outward `+C'(t1)`) with exact
/// G2 (position, tangent, curvature) continuity at `u = 0`.
///
/// Proof of G2 continuity at `u = 0`:
/// Let `P0 = C(t_end)`, `T = v1 / ||v1||` (outward unit tangent), and
/// `kappa = (C''(t_end) - (C''(t_end) . T) T) / ||v1||^2` (intrinsic curvature vector,
/// invariant under parameter reversal). Setting
/// - `Q0 = P0`
/// - `Q1 = P0 + (L/3) T`
/// - `Q2 = P0 + (2L/3) T + (L^2/6) kappa`
/// - `Q3 = P0 + L T + (L^2/3) kappa`
///
/// This gives `B(0) = P0`, `B'(0) = 3(Q1 - Q0) = L T`, and
/// `B''(0) = 6(Q2 - 2 Q1 + Q0) = L^2 kappa` (orthogonal to `T`). Therefore the unit
/// tangent is `T` and the curvature vector is `B''(0)_perp / ||B'(0)||^2 = kappa`.
/// Furthermore `B'(u) . T = L > 0` and `B''(u) = L^2 (1 - u) kappa` for all `u in [0, 1]`,
/// so curvature tapers smoothly to 0 at `u = 1` without cusps or backward folding.
/// De Casteljau subdivision on `[0, u_cut]` scales `B'(0)` by `u_cut` and `B''(0)` by
/// `u_cut^2`, leaving position, unit tangent, and curvature invariant at the joint.
pub fn build_smooth_extension_bezier(
    curve: &Nurbs,
    at_start: bool,
    length: f64,
) -> Option<[P3; 4]> {
    if !length.is_finite() || length <= 0.0 {
        return None;
    }
    let (t0, t1) = curve.domain();
    let t_end = if at_start { t0 } else { t1 };
    let [p0, d1_raw, d2] = curve.derivatives(t_end);
    if !(finite3(p0) && finite3(d1_raw) && finite3(d2)) {
        return None;
    }
    let v1 = if at_start {
        scale3(d1_raw, -1.0)
    } else {
        d1_raw
    };
    let s2 = dot3(v1, v1);
    let s = s2.sqrt();
    let domain_span = (t1 - t0).abs().max(1e-30);
    if !s.is_finite() || s <= 0.0 || s * domain_span < 1e-12 {
        return None;
    }
    let t_hat = scale3(v1, 1.0 / s);
    let d2_perp = sub3(d2, scale3(t_hat, dot3(d2, t_hat)));
    let kappa = scale3(d2_perp, 1.0 / s2);

    let l = length;
    let l2 = l * l;
    let q0 = p0;
    let q1 = add3(p0, scale3(t_hat, l / 3.0));
    let q2 = add3(
        add3(p0, scale3(t_hat, 2.0 * l / 3.0)),
        scale3(kappa, l2 / 6.0),
    );
    let q3 = add3(add3(p0, scale3(t_hat, l)), scale3(kappa, l2 / 3.0));
    if !(finite3(q1) && finite3(q2) && finite3(q3)) {
        return None;
    }
    Some([q0, q1, q2, q3])
}

/// How an open freeform curve is extended to meet the other curve
/// (`ExtendOtherCurvesBy`): `Line` (the documented default) or `Smooth`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtKind {
    Line,
    Smooth,
}

/// Exact tangent-LINE extension of `curve` at `at_start`/end, as a single-span cubic
/// Bezier whose control points are collinear and equally spaced: `Q_i = P0 + (i L / 3) T`.
/// That Bezier IS the straight segment `P0 -> P0 + L T` (uniformly parametrised), so it is
/// geometrically exact, and de Casteljau subdivision keeps it collinear. Position and unit
/// tangent match the curve at the joint (G1), exactly what `ExtendOtherCurvesBy=Line`
/// documents ("the curve is extended with a tangent line").
pub fn build_line_extension_bezier(curve: &Nurbs, at_start: bool, length: f64) -> Option<[P3; 4]> {
    if !length.is_finite() || length <= 0.0 {
        return None;
    }
    let (t0, t1) = curve.domain();
    let t_end = if at_start { t0 } else { t1 };
    let [p0, d1_raw] = curve.point_and_tangent(t_end);
    if !(finite3(p0) && finite3(d1_raw)) {
        return None;
    }
    let v1 = if at_start {
        scale3(d1_raw, -1.0)
    } else {
        d1_raw
    };
    let t_hat = unit3(v1);
    if is_zero3(t_hat) {
        return None;
    }
    let q = |k: f64| add3(p0, scale3(t_hat, k * length / 3.0));
    Some([p0, q(1.0), q(2.0), q(3.0)])
}

fn build_extension_bezier(
    kind: ExtKind,
    curve: &Nurbs,
    at_start: bool,
    length: f64,
) -> Option<[P3; 4]> {
    match kind {
        ExtKind::Line => build_line_extension_bezier(curve, at_start, length),
        ExtKind::Smooth => build_smooth_extension_bezier(curve, at_start, length),
    }
}

/// Refine a seed `(u_init, tb_init)` to a transversal crossing of `ext` (`u in [0, 1]`)
/// and `target` using damped 2-variable Gauss-Newton on `||ext(u) - target(tb)||^2`.
fn refine_crossing_nurbs(
    ext: &Nurbs,
    target: &Nurbs,
    u_init: f64,
    tb_init: f64,
) -> (f64, f64, P3, f64) {
    let (tb_lo, tb_hi) = target.domain();
    let mut u = u_init.clamp(0.0, 1.0);
    let mut tb = tb_init.clamp(tb_lo, tb_hi);
    for _ in 0..32 {
        let [pe, de] = ext.point_and_tangent(u);
        let [pt, dt] = target.point_and_tangent(tb);
        if !(finite3(pe) && finite3(de) && finite3(pt) && finite3(dt)) {
            break;
        }
        let err = sub3(pe, pt);
        let err2 = dot3(err, err);
        if err2 <= 1e-24 {
            return (u, tb, pe, err2.sqrt());
        }
        let j0 = de;
        let j1 = scale3(dt, -1.0);
        let a00 = dot3(j0, j0);
        let a01 = dot3(j0, j1);
        let a11 = dot3(j1, j1);
        let g0 = dot3(j0, err);
        let g1 = dot3(j1, err);
        let det = a00 * a11 - a01 * a01;
        if !det.is_finite() || det.abs() < 1e-24 {
            break;
        }
        let du = -(a11 * g0 - a01 * g1) / det;
        let dtb = -(-a01 * g0 + a00 * g1) / det;
        if !(du.is_finite() && dtb.is_finite()) {
            break;
        }
        let mut alpha = 1.0;
        let mut accepted = false;
        for _ in 0..10 {
            let nu = (u + alpha * du).clamp(0.0, 1.0);
            let ntb = (tb + alpha * dtb).clamp(tb_lo, tb_hi);
            let npe = ext.point(nu);
            let npt = target.point(ntb);
            let nerr = sub3(npe, npt);
            let nerr2 = dot3(nerr, nerr);
            if nerr2.is_finite() && nerr2 < err2 {
                u = nu;
                tb = ntb;
                accepted = true;
                break;
            }
            alpha *= 0.5;
        }
        if !accepted || (alpha * du).dhypot(alpha * dtb) < 1e-13 {
            break;
        }
    }
    let pe = ext.point(u);
    let pt = target.point(tb);
    let d = dist3(pe, pt);
    (
        u,
        tb,
        [
            0.5 * (pe[0] + pt[0]),
            0.5 * (pe[1] + pt[1]),
            0.5 * (pe[2] + pt[2]),
        ],
        d,
    )
}

/// First intersection `u in (1e-9, 1 - 1e-9)` of `ext` with `target` within `hit_tol`.
fn first_intersection_cubic_nurbs(
    ext: &Nurbs,
    target: &Nurbs,
    closed_target: bool,
    hit_tol: f64,
) -> Option<(f64, f64, P3)> {
    let mut samples = Vec::with_capacity(SMOOTH_HIT_SAMPLES + 1);
    for k in 0..=SMOOTH_HIT_SAMPLES {
        let u = (k as f64) / (SMOOTH_HIT_SAMPLES as f64);
        let rb = search(target, ext.point(u), closed_target);
        samples.push((u, rb.t, rb.distance));
    }
    let mut seeds = Vec::new();
    let mut best_k = 1usize;
    let mut best_d = f64::INFINITY;
    for k in 1..=SMOOTH_HIT_SAMPLES {
        if let Some(&(_, _, d)) = samples.get(k) {
            if d < best_d {
                best_d = d;
                best_k = k;
            }
        }
        if k < SMOOTH_HIT_SAMPLES {
            if let (Some(&(_, _, d_prev)), Some(&(u, tb, d_cur)), Some(&(_, _, d_next))) =
                (samples.get(k - 1), samples.get(k), samples.get(k + 1))
            {
                if d_cur <= d_prev && d_cur <= d_next {
                    seeds.push((u, tb));
                }
            }
        }
    }
    if let Some(&(u, tb, _)) = samples.get(best_k) {
        seeds.push((u, tb));
    }
    let mut best_hit: Option<(f64, f64, P3)> = None;
    for (u_seed, tb_seed) in seeds {
        let (u, tb, pt, d) = refine_crossing_nurbs(ext, target, u_seed, tb_seed);
        if u > 1e-9 && u < 1.0 - 1e-9 && d <= hit_tol && best_hit.is_none_or(|cur| u < cur.0) {
            best_hit = Some((u, tb, pt));
        }
    }
    best_hit
}

fn extension_ends_ordered(curve: &Nurbs, other: &Nurbs, closed_other: bool) -> [(bool, f64); 2] {
    let (t0, t1) = curve.domain();
    let d_start = search(other, curve.point(t0), closed_other).distance;
    let d_end = search(other, curve.point(t1), closed_other).distance;
    if d_end <= d_start {
        [(false, d_end), (true, d_start)]
    } else {
        [(true, d_start), (false, d_end)]
    }
}

fn smooth_fillet_extend_one(
    kind: ExtKind,
    ext_curve: &Nurbs,
    other: &Nurbs,
    closed_other: bool,
    ext_is_a: bool,
    radius: f64,
    tol: f64,
) -> Option<(GeneralFilletSolution, SmoothExtension)> {
    for (at_start, d_gap) in extension_ends_ordered(ext_curve, other, closed_other) {
        let base_len = (2.0 * d_gap + 2.0 * radius).max(1.0);
        for &scale in &SMOOTH_EXT_SCALES {
            let Some(ext_cvs) = build_extension_bezier(kind, ext_curve, at_start, base_len * scale)
            else {
                break;
            };
            let ext_raw = cubic_cvs4(&ext_cvs);
            let Some(ext_nurbs) = Nurbs::new(4, &CUBIC_BEZIER_KNOTS, &ext_raw, false) else {
                break;
            };
            let Some((u_hit, _tb_hit, _p_hit)) =
                first_intersection_cubic_nurbs(&ext_nurbs, other, closed_other, SMOOTH_HIT_TOL)
            else {
                continue;
            };
            let to_hit_cvs = subdivide_cubic_left(ext_cvs, u_hit);
            let to_hit_raw = cubic_cvs4(&to_hit_cvs);
            let Some(to_hit_nurbs) = Nurbs::new(4, &CUBIC_BEZIER_KNOTS, &to_hit_raw, false) else {
                break;
            };
            let res = if ext_is_a {
                fillet_general_nurbs(&to_hit_nurbs, false, other, closed_other, radius, tol)
            } else {
                fillet_general_nurbs(other, closed_other, &to_hit_nurbs, false, radius, tol)
            };
            if let Ok(sol) = res {
                let u_cut = if ext_is_a { sol.ta } else { sol.tb };
                let trimmed_cvs = subdivide_cubic_left(to_hit_cvs, u_cut);
                let oriented_cvs = if at_start {
                    reverse_cubic(trimmed_cvs)
                } else {
                    trimmed_cvs
                };
                let ext = SmoothExtension {
                    end: if at_start { EXT_START } else { EXT_END },
                    cvs: oriented_cvs,
                };
                return Some((sol, ext));
            }
            break;
        }
    }
    None
}

/// General NURBS curve/curve fillet with optional G2 smooth extension (`ExtendOtherCurvesBy=Smooth`).
#[allow(clippy::too_many_arguments)]
pub fn fillet_general_nurbs_smooth(
    a: &Nurbs,
    closed_a: bool,
    b: &Nurbs,
    closed_b: bool,
    allow_extend_a: bool,
    allow_extend_b: bool,
    radius: f64,
    tol: f64,
) -> Result<SmoothGeneralFilletSolution, i32> {
    fillet_general_nurbs_extended(
        ExtKind::Smooth,
        a,
        closed_a,
        b,
        closed_b,
        allow_extend_a,
        allow_extend_b,
        radius,
        tol,
    )
}

/// General NURBS curve/curve fillet, extending an open curve by `kind`
/// (`ExtendOtherCurvesBy=Line` tangent line, or `Smooth`) when the tangent arc does not
/// land within the curves' extents.
#[allow(clippy::too_many_arguments)]
pub fn fillet_general_nurbs_extended(
    kind: ExtKind,
    a: &Nurbs,
    closed_a: bool,
    b: &Nurbs,
    closed_b: bool,
    allow_extend_a: bool,
    allow_extend_b: bool,
    radius: f64,
    tol: f64,
) -> Result<SmoothGeneralFilletSolution, i32> {
    if !radius.is_finite() || !tol.is_finite() || tol < 0.0 {
        return Err(ERR_INPUT);
    }
    if radius <= 0.0 {
        return Err(ERR_NONPOSITIVE_RADIUS);
    }
    let first_err = match fillet_general_nurbs(a, closed_a, b, closed_b, radius, tol) {
        Ok(sol) => {
            return Ok(SmoothGeneralFilletSolution {
                fillet: sol,
                ext_a: None,
                ext_b: None,
            });
        }
        Err(code) => code,
    };
    if allow_extend_a && !closed_a {
        if let Some((sol, ext_a)) =
            smooth_fillet_extend_one(kind, a, b, closed_b, true, radius, tol)
        {
            return Ok(SmoothGeneralFilletSolution {
                fillet: sol,
                ext_a: Some(ext_a),
                ext_b: None,
            });
        }
    }
    if allow_extend_b && !closed_b {
        if let Some((sol, ext_b)) =
            smooth_fillet_extend_one(kind, b, a, closed_a, false, radius, tol)
        {
            return Ok(SmoothGeneralFilletSolution {
                fillet: sol,
                ext_a: None,
                ext_b: Some(ext_b),
            });
        }
    }
    if allow_extend_a && !closed_a && allow_extend_b && !closed_b {
        for (a_start, d_a) in extension_ends_ordered(a, b, closed_b) {
            for (b_start, d_b) in extension_ends_ordered(b, a, closed_a) {
                let base_len = (2.0 * d_a.max(d_b) + 2.0 * radius).max(1.0);
                for &scale in &SMOOTH_EXT_SCALES {
                    let (Some(ea_cvs), Some(eb_cvs)) = (
                        build_extension_bezier(kind, a, a_start, base_len * scale),
                        build_extension_bezier(kind, b, b_start, base_len * scale),
                    ) else {
                        break;
                    };
                    let (ea_raw, eb_raw) = (cubic_cvs4(&ea_cvs), cubic_cvs4(&eb_cvs));
                    let (Some(ea_nurbs), Some(eb_nurbs)) = (
                        Nurbs::new(4, &CUBIC_BEZIER_KNOTS, &ea_raw, false),
                        Nurbs::new(4, &CUBIC_BEZIER_KNOTS, &eb_raw, false),
                    ) else {
                        break;
                    };
                    let Some((ua_hit, ub_hit, _)) =
                        first_intersection_cubic_nurbs(&ea_nurbs, &eb_nurbs, false, SMOOTH_HIT_TOL)
                    else {
                        continue;
                    };
                    let to_a_cvs = subdivide_cubic_left(ea_cvs, ua_hit);
                    let to_b_cvs = subdivide_cubic_left(eb_cvs, ub_hit);
                    let (to_a_raw, to_b_raw) = (cubic_cvs4(&to_a_cvs), cubic_cvs4(&to_b_cvs));
                    let (Some(to_a), Some(to_b)) = (
                        Nurbs::new(4, &CUBIC_BEZIER_KNOTS, &to_a_raw, false),
                        Nurbs::new(4, &CUBIC_BEZIER_KNOTS, &to_b_raw, false),
                    ) else {
                        break;
                    };
                    if let Ok(sol) = fillet_general_nurbs(&to_a, false, &to_b, false, radius, tol) {
                        let trim_a = subdivide_cubic_left(to_a_cvs, sol.ta);
                        let trim_b = subdivide_cubic_left(to_b_cvs, sol.tb);
                        return Ok(SmoothGeneralFilletSolution {
                            fillet: sol,
                            ext_a: Some(SmoothExtension {
                                end: if a_start { EXT_START } else { EXT_END },
                                cvs: if a_start {
                                    reverse_cubic(trim_a)
                                } else {
                                    trim_a
                                },
                            }),
                            ext_b: Some(SmoothExtension {
                                end: if b_start { EXT_START } else { EXT_END },
                                cvs: if b_start {
                                    reverse_cubic(trim_b)
                                } else {
                                    trim_b
                                },
                            }),
                        });
                    }
                    break;
                }
            }
        }
    }
    Err(first_err)
}

type WalkBackExtResult = Result<(P3, f64, f64, Option<SmoothExtension>), (i32, f64)>;

fn walk_back_extended_arm(
    orig: &Nurbs,
    at_start: bool,
    to_hit_cvs: [P3; 4],
    to_hit_nurbs: &Nurbs,
    dist: f64,
) -> WalkBackExtResult {
    let (t0, t1) = orig.domain();
    let len_ext = nurbs_arc_length(to_hit_nurbs, 0.0, 1.0).ok_or((ERR_INPUT, 0.0))?;
    let len_orig = nurbs_arc_length(orig, t0, t1).ok_or((ERR_INPUT, 0.0))?;
    let total_arm = len_ext + len_orig;
    if dist > total_arm + 1e-9 {
        return Err((ERR_DIST_TOO_LARGE, total_arm));
    }
    if dist <= len_ext - 1e-9 {
        let s = (len_ext - dist).clamp(0.0, len_ext);
        let u_cut =
            nurbs_parameter_at_length(to_hit_nurbs, s).ok_or((ERR_DIST_TOO_LARGE, total_arm))?;
        let pt = to_hit_nurbs.point(u_cut);
        if !finite3(pt) {
            return Err((ERR_INPUT, total_arm));
        }
        let trimmed_cvs = subdivide_cubic_left(to_hit_cvs, u_cut);
        let oriented_cvs = if at_start {
            reverse_cubic(trimmed_cvs)
        } else {
            trimmed_cvs
        };
        let ext = SmoothExtension {
            end: if at_start { EXT_START } else { EXT_END },
            cvs: oriented_cvs,
        };
        return Ok((pt, u_cut, total_arm, Some(ext)));
    }
    if (dist - len_ext).abs() <= 1e-9 {
        let t_end = if at_start { t0 } else { t1 };
        let pt = orig.point(t_end);
        if !finite3(pt) {
            return Err((ERR_INPUT, total_arm));
        }
        return Ok((
            pt,
            t_end,
            total_arm,
            Some(SmoothExtension {
                end: if at_start {
                    EXT_TRIM_FROM_START
                } else {
                    EXT_TRIM_FROM_END
                },
                cvs: [[0.0; 3]; 4],
            }),
        ));
    }
    let rem = dist - len_ext;
    let t_end = if at_start { t0 } else { t1 };
    let (pt, t, _) = walk_back_nurbs(orig, t_end, rem).map_err(|(code, _)| (code, total_arm))?;
    Ok((
        pt,
        t,
        total_arm,
        Some(SmoothExtension {
            end: if at_start {
                EXT_TRIM_FROM_START
            } else {
                EXT_TRIM_FROM_END
            },
            cvs: [[0.0; 3]; 4],
        }),
    ))
}

#[allow(clippy::too_many_arguments)]
fn smooth_chamfer_extend_one(
    kind: ExtKind,
    ext_curve: &Nurbs,
    other: &Nurbs,
    closed_other: bool,
    ext_is_a: bool,
    dist_ext: f64,
    dist_other: f64,
    saved_err: &mut Option<(i32, f64, f64)>,
) -> Option<SmoothGeneralChamferSolution> {
    for (at_start, d_gap) in extension_ends_ordered(ext_curve, other, closed_other) {
        let base_len = (2.0 * d_gap + 2.0 * (dist_ext + dist_other)).max(1.0);
        for &scale in &SMOOTH_EXT_SCALES {
            let Some(ext_cvs) = build_extension_bezier(kind, ext_curve, at_start, base_len * scale)
            else {
                break;
            };
            let ext_raw = cubic_cvs4(&ext_cvs);
            let Some(ext_nurbs) = Nurbs::new(4, &CUBIC_BEZIER_KNOTS, &ext_raw, false) else {
                break;
            };
            let Some((u_hit, tb_hit, _p_hit)) =
                first_intersection_cubic_nurbs(&ext_nurbs, other, closed_other, SMOOTH_HIT_TOL)
            else {
                continue;
            };
            let to_hit_cvs = subdivide_cubic_left(ext_cvs, u_hit);
            let to_hit_raw = cubic_cvs4(&to_hit_cvs);
            let Some(to_hit_nurbs) = Nurbs::new(4, &CUBIC_BEZIER_KNOTS, &to_hit_raw, false) else {
                break;
            };
            let (p_ext, t_ext, arm_ext, ext_seg) = match walk_back_extended_arm(
                ext_curve,
                at_start,
                to_hit_cvs,
                &to_hit_nurbs,
                dist_ext,
            ) {
                Ok(v) => v,
                Err((code, arm)) => {
                    if saved_err.is_none() {
                        *saved_err = Some(if ext_is_a {
                            (code, arm, 0.0)
                        } else {
                            (code, 0.0, arm)
                        });
                    }
                    break;
                }
            };
            let (p_oth, t_oth, arm_oth) = match walk_back_nurbs(other, tb_hit, dist_other) {
                Ok(v) => v,
                Err((code, arm)) => {
                    if saved_err.is_none() {
                        *saved_err = Some(if ext_is_a {
                            (code, arm_ext, arm)
                        } else {
                            (code, arm, arm_ext)
                        });
                    }
                    break;
                }
            };
            if ext_is_a {
                return Some(SmoothGeneralChamferSolution {
                    chamfer: GeneralChamferSolution {
                        pa3: p_ext,
                        ta: t_ext,
                        pb3: p_oth,
                        tb: t_oth,
                        arm_a: arm_ext,
                        arm_b: arm_oth,
                    },
                    ext_a: ext_seg,
                    ext_b: None,
                });
            }
            return Some(SmoothGeneralChamferSolution {
                chamfer: GeneralChamferSolution {
                    pa3: p_oth,
                    ta: t_oth,
                    pb3: p_ext,
                    tb: t_ext,
                    arm_a: arm_oth,
                    arm_b: arm_ext,
                },
                ext_a: None,
                ext_b: ext_seg,
            });
        }
    }
    None
}

/// General NURBS curve/curve chamfer with optional G2 smooth extension (`ExtendOtherCurvesBy=Smooth`).
#[allow(clippy::too_many_arguments)]
pub fn chamfer_general_nurbs_smooth(
    a: &Nurbs,
    closed_a: bool,
    b: &Nurbs,
    closed_b: bool,
    hits: &[(P3, f64, f64)],
    allow_extend_a: bool,
    allow_extend_b: bool,
    dist_a: f64,
    dist_b: f64,
) -> Result<SmoothGeneralChamferSolution, (i32, f64, f64)> {
    chamfer_general_nurbs_extended(
        ExtKind::Smooth,
        a,
        closed_a,
        b,
        closed_b,
        hits,
        allow_extend_a,
        allow_extend_b,
        dist_a,
        dist_b,
    )
}

/// General NURBS curve/curve chamfer, extending an open curve by `kind` when the curves
/// do not meet (`ExtendOtherCurvesBy=Line` tangent line, or `Smooth`).
#[allow(clippy::too_many_arguments)]
pub fn chamfer_general_nurbs_extended(
    kind: ExtKind,
    a: &Nurbs,
    closed_a: bool,
    b: &Nurbs,
    closed_b: bool,
    hits: &[(P3, f64, f64)],
    allow_extend_a: bool,
    allow_extend_b: bool,
    dist_a: f64,
    dist_b: f64,
) -> Result<SmoothGeneralChamferSolution, (i32, f64, f64)> {
    if !dist_a.is_finite() || !dist_b.is_finite() {
        return Err((ERR_INPUT, 0.0, 0.0));
    }
    if dist_a < 0.0 || dist_b < 0.0 {
        return Err((ERR_NEGATIVE_DIST, 0.0, 0.0));
    }
    if !hits.is_empty() {
        let sol = chamfer_general_nurbs(a, closed_a, b, closed_b, hits, dist_a, dist_b)?;
        return Ok(SmoothGeneralChamferSolution {
            chamfer: sol,
            ext_a: None,
            ext_b: None,
        });
    }
    let mut saved_err: Option<(i32, f64, f64)> = None;
    if allow_extend_a && !closed_a {
        if let Some(sol) =
            smooth_chamfer_extend_one(kind, a, b, closed_b, true, dist_a, dist_b, &mut saved_err)
        {
            return Ok(sol);
        }
    }
    if allow_extend_b && !closed_b {
        if let Some(sol) =
            smooth_chamfer_extend_one(kind, b, a, closed_a, false, dist_b, dist_a, &mut saved_err)
        {
            return Ok(sol);
        }
    }
    if allow_extend_a && !closed_a && allow_extend_b && !closed_b {
        for (a_start, d_a) in extension_ends_ordered(a, b, closed_b) {
            for (b_start, d_b) in extension_ends_ordered(b, a, closed_a) {
                let base_len = (2.0 * d_a.max(d_b) + 2.0 * (dist_a + dist_b)).max(1.0);
                for &scale in &SMOOTH_EXT_SCALES {
                    let (Some(ea_cvs), Some(eb_cvs)) = (
                        build_extension_bezier(kind, a, a_start, base_len * scale),
                        build_extension_bezier(kind, b, b_start, base_len * scale),
                    ) else {
                        break;
                    };
                    let (ea_raw, eb_raw) = (cubic_cvs4(&ea_cvs), cubic_cvs4(&eb_cvs));
                    let (Some(ea_nurbs), Some(eb_nurbs)) = (
                        Nurbs::new(4, &CUBIC_BEZIER_KNOTS, &ea_raw, false),
                        Nurbs::new(4, &CUBIC_BEZIER_KNOTS, &eb_raw, false),
                    ) else {
                        break;
                    };
                    let Some((ua_hit, ub_hit, _)) =
                        first_intersection_cubic_nurbs(&ea_nurbs, &eb_nurbs, false, SMOOTH_HIT_TOL)
                    else {
                        continue;
                    };
                    let to_a_cvs = subdivide_cubic_left(ea_cvs, ua_hit);
                    let to_b_cvs = subdivide_cubic_left(eb_cvs, ub_hit);
                    let (to_a_raw, to_b_raw) = (cubic_cvs4(&to_a_cvs), cubic_cvs4(&to_b_cvs));
                    let (Some(to_a), Some(to_b)) = (
                        Nurbs::new(4, &CUBIC_BEZIER_KNOTS, &to_a_raw, false),
                        Nurbs::new(4, &CUBIC_BEZIER_KNOTS, &to_b_raw, false),
                    ) else {
                        break;
                    };
                    let (pa3, ta, arm_a, ext_a) =
                        match walk_back_extended_arm(a, a_start, to_a_cvs, &to_a, dist_a) {
                            Ok(v) => v,
                            Err((code, arm)) => {
                                if saved_err.is_none() {
                                    saved_err = Some((code, arm, 0.0));
                                }
                                break;
                            }
                        };
                    let (pb3, tb, arm_b, ext_b) =
                        match walk_back_extended_arm(b, b_start, to_b_cvs, &to_b, dist_b) {
                            Ok(v) => v,
                            Err((code, arm)) => {
                                if saved_err.is_none() {
                                    saved_err = Some((code, arm_a, arm));
                                }
                                break;
                            }
                        };
                    return Ok(SmoothGeneralChamferSolution {
                        chamfer: GeneralChamferSolution {
                            pa3,
                            ta,
                            pb3,
                            tb,
                            arm_a,
                            arm_b,
                        },
                        ext_a,
                        ext_b,
                    });
                }
            }
        }
    }
    Err(saved_err.unwrap_or((ERR_NO_HITS, 0.0, 0.0)))
}

// ---------------------------------------------------------------------------
// Joined-curve pick selection & adjacent-segment corner validation
// ---------------------------------------------------------------------------

pub fn pick_corner_segments(
    distances_p0: &[f64],
    distances_p1: &[f64],
    closed: bool,
    seg_starts: &[P3],
    seg_ends: &[P3],
    p0: P3,
    p1: P3,
) -> Result<(usize, usize), i32> {
    let n = distances_p0.len();
    if n == 0
        || distances_p1.len() != n
        || seg_starts.len() != n
        || seg_ends.len() != n
        || !finite3(p0)
        || !finite3(p1)
    {
        return Err(ERR_INPUT);
    }
    if distances_p0.iter().any(|d| !d.is_finite()) || distances_p1.iter().any(|d| !d.is_finite()) {
        return Err(ERR_INPUT);
    }
    let mut i = 0usize;
    for (idx, &d) in distances_p0.iter().enumerate().skip(1) {
        if d < distances_p0[i] {
            i = idx;
        }
    }
    let mut j = 0usize;
    for (idx, &d) in distances_p1.iter().enumerate().skip(1) {
        if d < distances_p1[j] {
            j = idx;
        }
    }
    if i != j {
        return Ok((i, j));
    }
    let start = seg_starts[i];
    let end = seg_ends[i];
    if !finite3(start) || !finite3(end) {
        return Err(ERR_INPUT);
    }
    let side0 = dist3(p0, start) <= dist3(p0, end);
    let side1 = dist3(p1, start) <= dist3(p1, end);
    if side0 != side1 {
        return Err(ERR_SAME_SEGMENT);
    }
    let k = if side0 {
        if i > 0 {
            Some(i - 1)
        } else if closed {
            Some(n - 1)
        } else {
            None
        }
    } else if i + 1 < n {
        Some(i + 1)
    } else if closed {
        Some(0)
    } else {
        None
    };
    let other = k.ok_or(ERR_SAME_SEGMENT)?;
    Ok((i, other))
}

#[allow(clippy::too_many_arguments)]
pub fn validate_adjacent_pair(
    seg_count: usize,
    closed: bool,
    i: usize,
    j: usize,
    corner_check: Option<(P3, P3, P3, P3)>,
) -> Result<(usize, usize), i32> {
    if seg_count == 0 || i >= seg_count || j >= seg_count {
        return Err(ERR_INPUT);
    }
    if i == j {
        return Err(ERR_SAME_SEGMENT);
    }
    let pair = if i.abs_diff(j) == 1 {
        (i.min(j), i.max(j))
    } else if closed && ((i == 0 && j == seg_count - 1) || (i == seg_count - 1 && j == 0)) {
        (seg_count - 1, 0)
    } else {
        return Err(ERR_NOT_ADJACENT);
    };
    if let Some((c0, c1, near_pt, arc_mid)) = corner_check {
        if !(finite3(c0) && finite3(c1) && finite3(near_pt) && finite3(arc_mid)) {
            return Err(ERR_INPUT);
        }
        if closed && seg_count == 2 {
            let (want, other) = if dist3(c0, near_pt) <= dist3(c1, near_pt) {
                (c0, c1)
            } else {
                (c1, c0)
            };
            if dist3(arc_mid, want) >= dist3(arc_mid, other) {
                return Err(ERR_WRONG_CORNER);
            }
        }
    }
    Ok(pair)
}

// ---------------------------------------------------------------------------
// FFI helpers
// ---------------------------------------------------------------------------

pub(crate) unsafe fn read_p3(ptr: *const f64) -> Option<P3> {
    let s = unsafe { checked_slice(ptr, 3) }?;
    Some([s[0], s[1], s[2]])
}

pub(crate) unsafe fn write_f64_slice(dst: *mut f64, vals: &[f64]) {
    unsafe {
        ptr::copy_nonoverlapping(vals.as_ptr(), dst, vals.len());
    }
}

type NurbsRegions = ((usize, usize), (usize, usize), usize);

/// Validate NURBS pointer spans without dereferencing memory, so callers can check
/// input/output disjointness (`separate`) strictly before any reads or writes.
pub(crate) fn nurbs_regions(
    knots_ptr: *const f64,
    knot_count: usize,
    cvs_ptr: *const f64,
    cv_count: usize,
) -> Result<NurbsRegions, i32> {
    if cv_count == 0 || cv_count > MAX_CVS {
        return Err(ERR_INPUT);
    }
    let cv_doubles = cv_count.checked_mul(CV_STRIDE).ok_or(ERR_INPUT)?;
    let r_k = region(knots_ptr, knot_count).ok_or(ERR_NULL)?;
    let r_c = region(cvs_ptr, cv_doubles).ok_or(ERR_NULL)?;
    Ok((r_k, r_c, cv_doubles))
}

#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn build_nurbs_from_checked<'a>(
    order: usize,
    knots_ptr: *const f64,
    knot_count: usize,
    cvs_ptr: *const f64,
    cv_doubles: usize,
    rational: u8,
) -> Result<Nurbs<'a>, i32> {
    let knots = unsafe { checked_slice(knots_ptr, knot_count) }.ok_or(ERR_NULL)?;
    let cvs = unsafe { checked_slice(cvs_ptr, cv_doubles) }.ok_or(ERR_NULL)?;
    if knots.iter().any(|v| !v.is_finite()) || cvs.iter().any(|v| !v.is_finite()) {
        return Err(ERR_INPUT);
    }
    Nurbs::new(order, knots, cvs, rational != 0).ok_or(ERR_INPUT)
}

// ---------------------------------------------------------------------------
// C ABI exports
// ---------------------------------------------------------------------------

/// Line/line fillet: writes 21 doubles to `out` on `OK` (and `[18..21]` on `ERR_RADIUS_TOO_LARGE`).
///
/// # Safety
/// `a0`, `a1`, `b0`, `b1` must each be readable for 3 `f64` values; `out` must be writable
/// for 21 `f64` values and disjoint from all input spans.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_curve_fillet_lines_v1(
    a0: *const f64,
    a1: *const f64,
    b0: *const f64,
    b1: *const f64,
    radius: f64,
    out: *mut f64,
) -> i32 {
    if !raw_span_is_valid(out.cast_const(), 21) {
        return ERR_NULL;
    }
    let (Some(ra0), Some(ra1), Some(rb0), Some(rb1), Some(rout)) = (
        region(a0, 3),
        region(a1, 3),
        region(b0, 3),
        region(b1, 3),
        region(out.cast_const(), 21),
    ) else {
        return ERR_NULL;
    };
    if !separate(&[ra0, ra1, rb0, rb1], &[rout]) {
        return ERR_NULL;
    }
    let (Some(pa0), Some(pa1), Some(pb0), Some(pb1)) = (
        unsafe { read_p3(a0) },
        unsafe { read_p3(a1) },
        unsafe { read_p3(b0) },
        unsafe { read_p3(b1) },
    ) else {
        return ERR_NULL;
    };
    match fillet_lines(pa0, pa1, pb0, pb1, radius) {
        Ok(sol) => {
            let vals = [
                sol.centre[0],
                sol.centre[1],
                sol.centre[2],
                sol.t1[0],
                sol.t1[1],
                sol.t1[2],
                sol.mid[0],
                sol.mid[1],
                sol.mid[2],
                sol.t2[0],
                sol.t2[1],
                sol.t2[2],
                sol.far_a[0],
                sol.far_a[1],
                sol.far_a[2],
                sol.far_b[0],
                sol.far_b[1],
                sol.far_b[2],
                sol.tan_len,
                sol.arm_a,
                sol.arm_b,
            ];
            unsafe { write_f64_slice(out, &vals) };
            OK
        }
        Err((code, tan_len, arm_a, arm_b)) => {
            if code == ERR_RADIUS_TOO_LARGE {
                let mut vals = [0.0; 21];
                vals[18] = tan_len;
                vals[19] = arm_a;
                vals[20] = arm_b;
                unsafe { write_f64_slice(out, &vals) };
            }
            code
        }
    }
}

/// Line/line chamfer: writes 14 doubles to `out` on `OK` (and `[12..14]` on `ERR_DIST_TOO_LARGE`).
///
/// # Safety
/// `a0`, `a1`, `b0`, `b1` must each be readable for 3 `f64` values; `out` must be writable
/// for 14 `f64` values and disjoint from all input spans.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_curve_chamfer_lines_v1(
    a0: *const f64,
    a1: *const f64,
    b0: *const f64,
    b1: *const f64,
    dist_a: f64,
    dist_b: f64,
    out: *mut f64,
) -> i32 {
    if !raw_span_is_valid(out.cast_const(), 14) {
        return ERR_NULL;
    }
    let (Some(ra0), Some(ra1), Some(rb0), Some(rb1), Some(rout)) = (
        region(a0, 3),
        region(a1, 3),
        region(b0, 3),
        region(b1, 3),
        region(out.cast_const(), 14),
    ) else {
        return ERR_NULL;
    };
    if !separate(&[ra0, ra1, rb0, rb1], &[rout]) {
        return ERR_NULL;
    }
    let (Some(pa0), Some(pa1), Some(pb0), Some(pb1)) = (
        unsafe { read_p3(a0) },
        unsafe { read_p3(a1) },
        unsafe { read_p3(b0) },
        unsafe { read_p3(b1) },
    ) else {
        return ERR_NULL;
    };
    match chamfer_lines(pa0, pa1, pb0, pb1, dist_a, dist_b) {
        Ok(sol) => {
            let vals = [
                sol.t1[0],
                sol.t1[1],
                sol.t1[2],
                sol.t2[0],
                sol.t2[1],
                sol.t2[2],
                sol.far_a[0],
                sol.far_a[1],
                sol.far_a[2],
                sol.far_b[0],
                sol.far_b[1],
                sol.far_b[2],
                sol.arm_a,
                sol.arm_b,
            ];
            unsafe { write_f64_slice(out, &vals) };
            OK
        }
        Err((code, arm_a, arm_b)) => {
            if code == ERR_DIST_TOO_LARGE {
                let mut vals = [0.0; 14];
                vals[12] = arm_a;
                vals[13] = arm_b;
                unsafe { write_f64_slice(out, &vals) };
            }
            code
        }
    }
}

/// Closed-form primitive/primitive fillet: writes 16 doubles to `out` on `OK`.
///
/// # Safety
/// `data_a` and `data_b` must each be readable for 18 `f64` values; `out` must be writable
/// for 16 `f64` values and disjoint from all input spans.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_curve_fillet_primitives_v1(
    kind_a: u32,
    data_a: *const f64,
    kind_b: u32,
    data_b: *const f64,
    radius: f64,
    tol: f64,
    out: *mut f64,
) -> i32 {
    if !raw_span_is_valid(out.cast_const(), 16) {
        return ERR_NULL;
    }
    let (Some(ra), Some(rb), Some(rout)) = (
        region(data_a, 18),
        region(data_b, 18),
        region(out.cast_const(), 16),
    ) else {
        return ERR_NULL;
    };
    if !separate(&[ra, rb], &[rout]) {
        return ERR_NULL;
    }
    let (Some(sa), Some(sb)) = (unsafe { checked_slice(data_a, 18) }, unsafe {
        checked_slice(data_b, 18)
    }) else {
        return ERR_NULL;
    };
    let pa = match decode_primitive(kind_a, sa) {
        Ok(p) => p,
        Err(code) => return code,
    };
    let pb = match decode_primitive(kind_b, sb) {
        Ok(p) => p,
        Err(code) => return code,
    };
    match fillet_primitives(pa, pb, radius, tol) {
        Ok(sol) => {
            let vals = [
                sol.centre[0],
                sol.centre[1],
                sol.centre[2],
                sol.ta3[0],
                sol.ta3[1],
                sol.ta3[2],
                sol.mid[0],
                sol.mid[1],
                sol.mid[2],
                sol.tb3[0],
                sol.tb3[1],
                sol.tb3[2],
                sol.normal[0],
                sol.normal[1],
                sol.normal[2],
                sol.sweep,
            ];
            unsafe { write_f64_slice(out, &vals) };
            OK
        }
        Err(code) => code,
    }
}

/// Closed-form primitive/primitive fillet with `ExtendArcsBy` support.
/// Writes 22 doubles to `out` and 2 `u32` extension modes to `out_ext_modes` on `OK`.
/// Performs zero writes to any output buffer on error.
///
/// # Safety
/// `data_a` and `data_b` must each be readable for 18 `f64` values; `out` must be writable
/// for 22 `f64` values; `out_ext_modes` must be writable for 2 `u32` values; all outputs must
/// be disjoint from all inputs and from each other.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_curve_fillet_primitives_ext_v1(
    kind_a: u32,
    data_a: *const f64,
    kind_b: u32,
    data_b: *const f64,
    radius: f64,
    tol: f64,
    extend_arcs_by: u32,
    out: *mut f64,
    out_ext_modes: *mut u32,
) -> i32 {
    if !raw_span_is_valid(out.cast_const(), 22) || !raw_span_is_valid(out_ext_modes.cast_const(), 2)
    {
        return ERR_NULL;
    }
    let (Some(ra), Some(rb), Some(rout), Some(rmodes)) = (
        region(data_a, 18),
        region(data_b, 18),
        region(out.cast_const(), 22),
        region(out_ext_modes.cast_const(), 2),
    ) else {
        return ERR_NULL;
    };
    if !separate(&[ra, rb], &[rout, rmodes]) || !separate(&[rout], &[rmodes]) {
        return ERR_NULL;
    }
    let (Some(sa), Some(sb)) = (unsafe { checked_slice(data_a, 18) }, unsafe {
        checked_slice(data_b, 18)
    }) else {
        return ERR_NULL;
    };
    let pa = match decode_primitive(kind_a, sa) {
        Ok(p) => p,
        Err(code) => return code,
    };
    let pb = match decode_primitive(kind_b, sb) {
        Ok(p) => p,
        Err(code) => return code,
    };
    match fillet_primitives_ext(pa, pb, radius, tol, extend_arcs_by) {
        Ok(sol) => {
            let vals = [
                sol.centre[0],
                sol.centre[1],
                sol.centre[2],
                sol.ta3[0],
                sol.ta3[1],
                sol.ta3[2],
                sol.mid[0],
                sol.mid[1],
                sol.mid[2],
                sol.tb3[0],
                sol.tb3[1],
                sol.tb3[2],
                sol.normal[0],
                sol.normal[1],
                sol.normal[2],
                sol.sweep,
                sol.ext_anchor_a[0],
                sol.ext_anchor_a[1],
                sol.ext_anchor_a[2],
                sol.ext_anchor_b[0],
                sol.ext_anchor_b[1],
                sol.ext_anchor_b[2],
            ];
            unsafe {
                write_f64_slice(out, &vals);
                ptr::write(out_ext_modes, sol.ext_mode_a);
                ptr::write(out_ext_modes.add(1), sol.ext_mode_b);
            }
            OK
        }
        Err(code) => code,
    }
}

/// Primitive/primitive chamfer with `ExtendArcsBy=Line` support.
/// Writes 14 doubles to `out` and 2 `u32` extension modes to `out_ext_modes` on `OK`.
/// Performs zero writes to any output buffer on error.
///
/// # Safety
/// `data_a` and `data_b` must each be readable for 18 `f64` values; `out` must be writable
/// for 14 `f64` values; `out_ext_modes` must be writable for 2 `u32` values; all outputs must
/// be disjoint from all inputs and from each other.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_curve_chamfer_primitives_ext_v1(
    kind_a: u32,
    data_a: *const f64,
    kind_b: u32,
    data_b: *const f64,
    dist_a: f64,
    dist_b: f64,
    tol: f64,
    extend_arcs_by: u32,
    out: *mut f64,
    out_ext_modes: *mut u32,
) -> i32 {
    if !raw_span_is_valid(out.cast_const(), 14) || !raw_span_is_valid(out_ext_modes.cast_const(), 2)
    {
        return ERR_NULL;
    }
    let (Some(ra), Some(rb), Some(rout), Some(rmodes)) = (
        region(data_a, 18),
        region(data_b, 18),
        region(out.cast_const(), 14),
        region(out_ext_modes.cast_const(), 2),
    ) else {
        return ERR_NULL;
    };
    if !separate(&[ra, rb], &[rout, rmodes]) || !separate(&[rout], &[rmodes]) {
        return ERR_NULL;
    }
    let (Some(sa), Some(sb)) = (unsafe { checked_slice(data_a, 18) }, unsafe {
        checked_slice(data_b, 18)
    }) else {
        return ERR_NULL;
    };
    let pa = match decode_primitive(kind_a, sa) {
        Ok(p) => p,
        Err(code) => return code,
    };
    let pb = match decode_primitive(kind_b, sb) {
        Ok(p) => p,
        Err(code) => return code,
    };
    match chamfer_primitives_ext(pa, pb, dist_a, dist_b, tol, extend_arcs_by) {
        Ok(sol) => {
            let vals = [
                sol.pa3[0],
                sol.pa3[1],
                sol.pa3[2],
                sol.pb3[0],
                sol.pb3[1],
                sol.pb3[2],
                sol.arm_a,
                sol.arm_b,
                sol.ext_anchor_a[0],
                sol.ext_anchor_a[1],
                sol.ext_anchor_a[2],
                sol.ext_anchor_b[0],
                sol.ext_anchor_b[1],
                sol.ext_anchor_b[2],
            ];
            unsafe {
                write_f64_slice(out, &vals);
                ptr::write(out_ext_modes, sol.ext_mode_a);
                ptr::write(out_ext_modes.add(1), sol.ext_mode_b);
            }
            OK
        }
        Err((code, _, _)) => code,
    }
}

/// All valid on-input fillet candidates between two primitives (12 doubles per candidate).
/// Writes candidate count to `out_count`. Returns `ERR_SHORT` if `out_cap < count * 12`.
///
/// # Safety
/// `data_a` and `data_b` must each be readable for 18 `f64` values; `out_count` must be
/// writable for 1 `usize`; `out_buf` must be writable for `out_cap` `f64` values when
/// `out_cap > 0`; all outputs must be disjoint from inputs and each other.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_curve_fillet_primitive_candidates_v1(
    kind_a: u32,
    data_a: *const f64,
    kind_b: u32,
    data_b: *const f64,
    radius: f64,
    tol: f64,
    out_buf: *mut f64,
    out_cap: usize,
    out_count: *mut usize,
) -> i32 {
    if !raw_span_is_valid(out_count.cast_const(), 1)
        || !raw_span_is_valid(out_buf.cast_const(), out_cap)
    {
        return ERR_NULL;
    }
    let (Some(ra), Some(rb), Some(rcount), Some(rbuf)) = (
        region(data_a, 18),
        region(data_b, 18),
        region(out_count.cast_const(), 1),
        region(out_buf.cast_const(), out_cap),
    ) else {
        return ERR_NULL;
    };
    if !separate(&[ra, rb], &[rcount, rbuf]) {
        return ERR_NULL;
    }
    let (Some(sa), Some(sb)) = (unsafe { checked_slice(data_a, 18) }, unsafe {
        checked_slice(data_b, 18)
    }) else {
        return ERR_NULL;
    };
    let pa = match decode_primitive(kind_a, sa) {
        Ok(p) => p,
        Err(code) => return code,
    };
    let pb = match decode_primitive(kind_b, sb) {
        Ok(p) => p,
        Err(code) => return code,
    };
    let cands = match primitive_candidates(pa, pb, radius, tol) {
        Ok(c) => c,
        Err(code) => return code,
    };
    let needed = cands.len() * 12;
    unsafe { ptr::write(out_count, cands.len()) };
    if out_cap < needed {
        return ERR_SHORT;
    }
    for (idx, c) in cands.iter().enumerate() {
        let vals = [
            c.centre[0],
            c.centre[1],
            c.centre[2],
            c.ta3[0],
            c.ta3[1],
            c.ta3[2],
            c.tb3[0],
            c.tb3[1],
            c.tb3[2],
            c.normal[0],
            c.normal[1],
            c.normal[2],
        ];
        unsafe { write_f64_slice(out_buf.add(idx * 12), &vals) };
    }
    OK
}

/// General NURBS curve/curve fillet via four-quadrant Newton refinement.
/// Writes 15 doubles to `out` on `OK`.
///
/// # Safety
/// Curve knot/CV pointers must be readable for their counts; `out` must be writable for
/// 15 `f64` values and disjoint from all input spans.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_curve_fillet_general_nurbs_v1(
    order_a: usize,
    knots_a: *const f64,
    knot_count_a: usize,
    cvs_a: *const f64,
    cv_count_a: usize,
    rational_a: u8,
    closed_a: u8,
    order_b: usize,
    knots_b: *const f64,
    knot_count_b: usize,
    cvs_b: *const f64,
    cv_count_b: usize,
    rational_b: u8,
    closed_b: u8,
    radius: f64,
    tol: f64,
    out: *mut f64,
) -> i32 {
    if !raw_span_is_valid(out.cast_const(), 15) {
        return ERR_NULL;
    }
    let Some(rout) = region(out.cast_const(), 15) else {
        return ERR_NULL;
    };
    let (rka, rca, cv_doubles_a) = match nurbs_regions(knots_a, knot_count_a, cvs_a, cv_count_a) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let (rkb, rcb, cv_doubles_b) = match nurbs_regions(knots_b, knot_count_b, cvs_b, cv_count_b) {
        Ok(v) => v,
        Err(code) => return code,
    };
    if !separate(&[rka, rca, rkb, rcb], &[rout]) {
        return ERR_NULL;
    }
    let na = match unsafe {
        build_nurbs_from_checked(
            order_a,
            knots_a,
            knot_count_a,
            cvs_a,
            cv_doubles_a,
            rational_a,
        )
    } {
        Ok(v) => v,
        Err(code) => return code,
    };
    let nb = match unsafe {
        build_nurbs_from_checked(
            order_b,
            knots_b,
            knot_count_b,
            cvs_b,
            cv_doubles_b,
            rational_b,
        )
    } {
        Ok(v) => v,
        Err(code) => return code,
    };
    match fillet_general_nurbs(&na, closed_a != 0, &nb, closed_b != 0, radius, tol) {
        Ok(sol) => {
            let vals = [
                sol.centre[0],
                sol.centre[1],
                sol.centre[2],
                sol.fa3[0],
                sol.fa3[1],
                sol.fa3[2],
                sol.mid[0],
                sol.mid[1],
                sol.mid[2],
                sol.fb3[0],
                sol.fb3[1],
                sol.fb3[2],
                sol.ta,
                sol.tb,
                sol.sweep,
            ];
            unsafe { write_f64_slice(out, &vals) };
            OK
        }
        Err(code) => code,
    }
}

/// Single-seed 2-D Newton fillet refinement on two NURBS curves.
/// Writes 11 doubles to `out` on `OK`: `[c3(3), fa3(3), fb3(3), ta, tb]`.
///
/// # Safety
/// Curve knot/CV pointers must be readable for their counts; `origin`, `e1`, `e2` must each
/// be readable for 3 `f64` values; `out` must be writable for 11 `f64` values and disjoint.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_curve_fillet_newton_nurbs_v1(
    order_a: usize,
    knots_a: *const f64,
    knot_count_a: usize,
    cvs_a: *const f64,
    cv_count_a: usize,
    rational_a: u8,
    closed_a: u8,
    order_b: usize,
    knots_b: *const f64,
    knot_count_b: usize,
    cvs_b: *const f64,
    cv_count_b: usize,
    rational_b: u8,
    closed_b: u8,
    radius: f64,
    origin: *const f64,
    e1: *const f64,
    e2: *const f64,
    seed_x: f64,
    seed_y: f64,
    max_iters: u32,
    out: *mut f64,
) -> i32 {
    if !raw_span_is_valid(out.cast_const(), 11) {
        return ERR_NULL;
    }
    let (Some(ro), Some(re1), Some(re2), Some(rout)) = (
        region(origin, 3),
        region(e1, 3),
        region(e2, 3),
        region(out.cast_const(), 11),
    ) else {
        return ERR_NULL;
    };
    let (rka, rca, cv_doubles_a) = match nurbs_regions(knots_a, knot_count_a, cvs_a, cv_count_a) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let (rkb, rcb, cv_doubles_b) = match nurbs_regions(knots_b, knot_count_b, cvs_b, cv_count_b) {
        Ok(v) => v,
        Err(code) => return code,
    };
    if !separate(&[rka, rca, rkb, rcb, ro, re1, re2], &[rout]) {
        return ERR_NULL;
    }
    let na = match unsafe {
        build_nurbs_from_checked(
            order_a,
            knots_a,
            knot_count_a,
            cvs_a,
            cv_doubles_a,
            rational_a,
        )
    } {
        Ok(v) => v,
        Err(code) => return code,
    };
    let nb = match unsafe {
        build_nurbs_from_checked(
            order_b,
            knots_b,
            knot_count_b,
            cvs_b,
            cv_doubles_b,
            rational_b,
        )
    } {
        Ok(v) => v,
        Err(code) => return code,
    };
    let (Some(po), Some(pe1), Some(pe2)) =
        (unsafe { read_p3(origin) }, unsafe { read_p3(e1) }, unsafe {
            read_p3(e2)
        })
    else {
        return ERR_NULL;
    };
    match fillet_newton_nurbs(
        &na,
        closed_a != 0,
        &nb,
        closed_b != 0,
        radius,
        po,
        pe1,
        pe2,
        [seed_x, seed_y],
        max_iters as usize,
    ) {
        Ok(sol) => {
            let vals = [
                sol.centre[0],
                sol.centre[1],
                sol.centre[2],
                sol.fa3[0],
                sol.fa3[1],
                sol.fa3[2],
                sol.fb3[0],
                sol.fb3[1],
                sol.fb3[2],
                sol.ta,
                sol.tb,
            ];
            unsafe { write_f64_slice(out, &vals) };
            OK
        }
        Err(code) => code,
    }
}

/// General NURBS curve/curve chamfer: selects corner crossing and walks back by arc length.
/// Writes 10 doubles to `out` on `OK` (and `[8..10]` on `ERR_DIST_TOO_LARGE`).
///
/// # Safety
/// Curve knot/CV pointers and hit arrays must be readable for their counts; `out` must be
/// writable for 10 `f64` values and disjoint from all input spans.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_curve_chamfer_general_nurbs_v1(
    order_a: usize,
    knots_a: *const f64,
    knot_count_a: usize,
    cvs_a: *const f64,
    cv_count_a: usize,
    rational_a: u8,
    closed_a: u8,
    order_b: usize,
    knots_b: *const f64,
    knot_count_b: usize,
    cvs_b: *const f64,
    cv_count_b: usize,
    rational_b: u8,
    closed_b: u8,
    hits_xyz: *const f64,
    hits_ta: *const f64,
    hits_tb: *const f64,
    hit_count: usize,
    dist_a: f64,
    dist_b: f64,
    out: *mut f64,
) -> i32 {
    if !raw_span_is_valid(out.cast_const(), 10) {
        return ERR_NULL;
    }
    let Some(hit_xyz_len) = hit_count.checked_mul(3) else {
        return ERR_INPUT;
    };
    let (Some(rhp), Some(rhta), Some(rhtb), Some(rout)) = (
        region(hits_xyz, hit_xyz_len),
        region(hits_ta, hit_count),
        region(hits_tb, hit_count),
        region(out.cast_const(), 10),
    ) else {
        return ERR_NULL;
    };
    let (rka, rca, cv_doubles_a) = match nurbs_regions(knots_a, knot_count_a, cvs_a, cv_count_a) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let (rkb, rcb, cv_doubles_b) = match nurbs_regions(knots_b, knot_count_b, cvs_b, cv_count_b) {
        Ok(v) => v,
        Err(code) => return code,
    };
    if !separate(&[rka, rca, rkb, rcb, rhp, rhta, rhtb], &[rout]) {
        return ERR_NULL;
    }
    let na = match unsafe {
        build_nurbs_from_checked(
            order_a,
            knots_a,
            knot_count_a,
            cvs_a,
            cv_doubles_a,
            rational_a,
        )
    } {
        Ok(v) => v,
        Err(code) => return code,
    };
    let nb = match unsafe {
        build_nurbs_from_checked(
            order_b,
            knots_b,
            knot_count_b,
            cvs_b,
            cv_doubles_b,
            rational_b,
        )
    } {
        Ok(v) => v,
        Err(code) => return code,
    };
    let (Some(s_xyz), Some(s_ta), Some(s_tb)) = (
        unsafe { checked_slice(hits_xyz, hit_xyz_len) },
        unsafe { checked_slice(hits_ta, hit_count) },
        unsafe { checked_slice(hits_tb, hit_count) },
    ) else {
        return ERR_NULL;
    };
    let mut hits = Vec::with_capacity(hit_count);
    for idx in 0..hit_count {
        let p = [s_xyz[idx * 3], s_xyz[idx * 3 + 1], s_xyz[idx * 3 + 2]];
        let ta = s_ta[idx];
        let tb = s_tb[idx];
        if !finite3(p) || !ta.is_finite() || !tb.is_finite() {
            return ERR_INPUT;
        }
        hits.push((p, ta, tb));
    }
    match chamfer_general_nurbs(
        &na,
        closed_a != 0,
        &nb,
        closed_b != 0,
        &hits,
        dist_a,
        dist_b,
    ) {
        Ok(sol) => {
            let vals = [
                sol.pa3[0], sol.pa3[1], sol.pa3[2], sol.ta, sol.pb3[0], sol.pb3[1], sol.pb3[2],
                sol.tb, sol.arm_a, sol.arm_b,
            ];
            unsafe { write_f64_slice(out, &vals) };
            OK
        }
        Err((code, arm_a, arm_b)) => {
            if code == ERR_DIST_TOO_LARGE {
                let mut vals = [0.0; 10];
                vals[8] = arm_a;
                vals[9] = arm_b;
                unsafe { write_f64_slice(out, &vals) };
            }
            code
        }
    }
}

fn pack_smooth_ext(ext: Option<SmoothExtension>, out: &mut [f64; 13]) {
    if let Some(e) = ext {
        out[0] = f64::from(e.end);
        for (i, p) in e.cvs.iter().enumerate() {
            out[1 + i * 3] = p[0];
            out[2 + i * 3] = p[1];
            out[3 + i * 3] = p[2];
        }
    }
}

/// General NURBS curve/curve fillet with optional G2 smooth extension.
/// Writes 41 doubles to `out` on `OK`:
/// `[0..15]` fillet solution, `[15..28]` ext_a `(flag, 4*xyz)`, `[28..41]` ext_b `(flag, 4*xyz)`.
///
/// # Safety
/// Curve knot/CV pointers must be readable for their counts; `out` must be writable for
/// 41 `f64` values and disjoint from all input spans.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_curve_fillet_general_nurbs_smooth_v1(
    order_a: usize,
    knots_a: *const f64,
    knot_count_a: usize,
    cvs_a: *const f64,
    cv_count_a: usize,
    rational_a: u8,
    closed_a: u8,
    order_b: usize,
    knots_b: *const f64,
    knot_count_b: usize,
    cvs_b: *const f64,
    cv_count_b: usize,
    rational_b: u8,
    closed_b: u8,
    allow_extend_a: u8,
    allow_extend_b: u8,
    radius: f64,
    tol: f64,
    out: *mut f64,
) -> i32 {
    unsafe {
        fillet_general_nurbs_ext_ffi(
            ExtKind::Smooth,
            order_a,
            knots_a,
            knot_count_a,
            cvs_a,
            cv_count_a,
            rational_a,
            closed_a,
            order_b,
            knots_b,
            knot_count_b,
            cvs_b,
            cv_count_b,
            rational_b,
            closed_b,
            allow_extend_a,
            allow_extend_b,
            radius,
            tol,
            out,
        )
    }
}

/// Same contract as `narwhal_pure_core_curve_fillet_general_nurbs_smooth_v1`, but an open
/// curve is extended by an exact tangent LINE (`ExtendOtherCurvesBy=Line`, the default).
///
/// # Safety
/// As `narwhal_pure_core_curve_fillet_general_nurbs_smooth_v1`.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_curve_fillet_general_nurbs_line_ext_v1(
    order_a: usize,
    knots_a: *const f64,
    knot_count_a: usize,
    cvs_a: *const f64,
    cv_count_a: usize,
    rational_a: u8,
    closed_a: u8,
    order_b: usize,
    knots_b: *const f64,
    knot_count_b: usize,
    cvs_b: *const f64,
    cv_count_b: usize,
    rational_b: u8,
    closed_b: u8,
    allow_extend_a: u8,
    allow_extend_b: u8,
    radius: f64,
    tol: f64,
    out: *mut f64,
) -> i32 {
    unsafe {
        fillet_general_nurbs_ext_ffi(
            ExtKind::Line,
            order_a,
            knots_a,
            knot_count_a,
            cvs_a,
            cv_count_a,
            rational_a,
            closed_a,
            order_b,
            knots_b,
            knot_count_b,
            cvs_b,
            cv_count_b,
            rational_b,
            closed_b,
            allow_extend_a,
            allow_extend_b,
            radius,
            tol,
            out,
        )
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn fillet_general_nurbs_ext_ffi(
    kind: ExtKind,
    order_a: usize,
    knots_a: *const f64,
    knot_count_a: usize,
    cvs_a: *const f64,
    cv_count_a: usize,
    rational_a: u8,
    closed_a: u8,
    order_b: usize,
    knots_b: *const f64,
    knot_count_b: usize,
    cvs_b: *const f64,
    cv_count_b: usize,
    rational_b: u8,
    closed_b: u8,
    allow_extend_a: u8,
    allow_extend_b: u8,
    radius: f64,
    tol: f64,
    out: *mut f64,
) -> i32 {
    if !raw_span_is_valid(out.cast_const(), 41) {
        return ERR_NULL;
    }
    let Some(rout) = region(out.cast_const(), 41) else {
        return ERR_NULL;
    };
    let (rka, rca, cv_doubles_a) = match nurbs_regions(knots_a, knot_count_a, cvs_a, cv_count_a) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let (rkb, rcb, cv_doubles_b) = match nurbs_regions(knots_b, knot_count_b, cvs_b, cv_count_b) {
        Ok(v) => v,
        Err(code) => return code,
    };
    if !separate(&[rka, rca, rkb, rcb], &[rout]) {
        return ERR_NULL;
    }
    let na = match unsafe {
        build_nurbs_from_checked(
            order_a,
            knots_a,
            knot_count_a,
            cvs_a,
            cv_doubles_a,
            rational_a,
        )
    } {
        Ok(v) => v,
        Err(code) => return code,
    };
    let nb = match unsafe {
        build_nurbs_from_checked(
            order_b,
            knots_b,
            knot_count_b,
            cvs_b,
            cv_doubles_b,
            rational_b,
        )
    } {
        Ok(v) => v,
        Err(code) => return code,
    };
    match fillet_general_nurbs_extended(
        kind,
        &na,
        closed_a != 0,
        &nb,
        closed_b != 0,
        allow_extend_a != 0,
        allow_extend_b != 0,
        radius,
        tol,
    ) {
        Ok(sol) => {
            let f = sol.fillet;
            let mut vals = [0.0_f64; 41];
            let head = [
                f.centre[0],
                f.centre[1],
                f.centre[2],
                f.fa3[0],
                f.fa3[1],
                f.fa3[2],
                f.mid[0],
                f.mid[1],
                f.mid[2],
                f.fb3[0],
                f.fb3[1],
                f.fb3[2],
                f.ta,
                f.tb,
                f.sweep,
            ];
            vals[..15].copy_from_slice(&head);
            let mut ea = [0.0_f64; 13];
            let mut eb = [0.0_f64; 13];
            pack_smooth_ext(sol.ext_a, &mut ea);
            pack_smooth_ext(sol.ext_b, &mut eb);
            vals[15..28].copy_from_slice(&ea);
            vals[28..41].copy_from_slice(&eb);
            unsafe { write_f64_slice(out, &vals) };
            OK
        }
        Err(code) => code,
    }
}

/// General NURBS curve/curve chamfer with optional G2 smooth extension.
/// Writes 36 doubles to `out` on `OK`:
/// `[0..10]` chamfer solution, `[10..23]` ext_a `(flag, 4*xyz)`, `[23..36]` ext_b `(flag, 4*xyz)`.
/// Writes `[8..10]` (`arm_a, arm_b`) on `ERR_DIST_TOO_LARGE`.
///
/// # Safety
/// Curve knot/CV pointers and hit arrays must be readable for their counts; `out` must be
/// writable for 36 `f64` values and disjoint from all input spans.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_curve_chamfer_general_nurbs_smooth_v1(
    order_a: usize,
    knots_a: *const f64,
    knot_count_a: usize,
    cvs_a: *const f64,
    cv_count_a: usize,
    rational_a: u8,
    closed_a: u8,
    order_b: usize,
    knots_b: *const f64,
    knot_count_b: usize,
    cvs_b: *const f64,
    cv_count_b: usize,
    rational_b: u8,
    closed_b: u8,
    hits_xyz: *const f64,
    hits_ta: *const f64,
    hits_tb: *const f64,
    hit_count: usize,
    allow_extend_a: u8,
    allow_extend_b: u8,
    dist_a: f64,
    dist_b: f64,
    out: *mut f64,
) -> i32 {
    unsafe {
        chamfer_general_nurbs_ext_ffi(
            ExtKind::Smooth,
            order_a,
            knots_a,
            knot_count_a,
            cvs_a,
            cv_count_a,
            rational_a,
            closed_a,
            order_b,
            knots_b,
            knot_count_b,
            cvs_b,
            cv_count_b,
            rational_b,
            closed_b,
            hits_xyz,
            hits_ta,
            hits_tb,
            hit_count,
            allow_extend_a,
            allow_extend_b,
            dist_a,
            dist_b,
            out,
        )
    }
}

/// Same contract as `narwhal_pure_core_curve_chamfer_general_nurbs_smooth_v1`, but an open
/// curve is extended by an exact tangent LINE (`ExtendOtherCurvesBy=Line`, the default).
///
/// # Safety
/// As `narwhal_pure_core_curve_chamfer_general_nurbs_smooth_v1`.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_curve_chamfer_general_nurbs_line_ext_v1(
    order_a: usize,
    knots_a: *const f64,
    knot_count_a: usize,
    cvs_a: *const f64,
    cv_count_a: usize,
    rational_a: u8,
    closed_a: u8,
    order_b: usize,
    knots_b: *const f64,
    knot_count_b: usize,
    cvs_b: *const f64,
    cv_count_b: usize,
    rational_b: u8,
    closed_b: u8,
    hits_xyz: *const f64,
    hits_ta: *const f64,
    hits_tb: *const f64,
    hit_count: usize,
    allow_extend_a: u8,
    allow_extend_b: u8,
    dist_a: f64,
    dist_b: f64,
    out: *mut f64,
) -> i32 {
    unsafe {
        chamfer_general_nurbs_ext_ffi(
            ExtKind::Line,
            order_a,
            knots_a,
            knot_count_a,
            cvs_a,
            cv_count_a,
            rational_a,
            closed_a,
            order_b,
            knots_b,
            knot_count_b,
            cvs_b,
            cv_count_b,
            rational_b,
            closed_b,
            hits_xyz,
            hits_ta,
            hits_tb,
            hit_count,
            allow_extend_a,
            allow_extend_b,
            dist_a,
            dist_b,
            out,
        )
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn chamfer_general_nurbs_ext_ffi(
    kind: ExtKind,
    order_a: usize,
    knots_a: *const f64,
    knot_count_a: usize,
    cvs_a: *const f64,
    cv_count_a: usize,
    rational_a: u8,
    closed_a: u8,
    order_b: usize,
    knots_b: *const f64,
    knot_count_b: usize,
    cvs_b: *const f64,
    cv_count_b: usize,
    rational_b: u8,
    closed_b: u8,
    hits_xyz: *const f64,
    hits_ta: *const f64,
    hits_tb: *const f64,
    hit_count: usize,
    allow_extend_a: u8,
    allow_extend_b: u8,
    dist_a: f64,
    dist_b: f64,
    out: *mut f64,
) -> i32 {
    if !raw_span_is_valid(out.cast_const(), 36) {
        return ERR_NULL;
    }
    let Some(hit_xyz_len) = hit_count.checked_mul(3) else {
        return ERR_INPUT;
    };
    let (Some(rhp), Some(rhta), Some(rhtb), Some(rout)) = (
        region(hits_xyz, hit_xyz_len),
        region(hits_ta, hit_count),
        region(hits_tb, hit_count),
        region(out.cast_const(), 36),
    ) else {
        return ERR_NULL;
    };
    let (rka, rca, cv_doubles_a) = match nurbs_regions(knots_a, knot_count_a, cvs_a, cv_count_a) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let (rkb, rcb, cv_doubles_b) = match nurbs_regions(knots_b, knot_count_b, cvs_b, cv_count_b) {
        Ok(v) => v,
        Err(code) => return code,
    };
    if !separate(&[rka, rca, rkb, rcb, rhp, rhta, rhtb], &[rout]) {
        return ERR_NULL;
    }
    let na = match unsafe {
        build_nurbs_from_checked(
            order_a,
            knots_a,
            knot_count_a,
            cvs_a,
            cv_doubles_a,
            rational_a,
        )
    } {
        Ok(v) => v,
        Err(code) => return code,
    };
    let nb = match unsafe {
        build_nurbs_from_checked(
            order_b,
            knots_b,
            knot_count_b,
            cvs_b,
            cv_doubles_b,
            rational_b,
        )
    } {
        Ok(v) => v,
        Err(code) => return code,
    };
    let (Some(s_xyz), Some(s_ta), Some(s_tb)) = (
        unsafe { checked_slice(hits_xyz, hit_xyz_len) },
        unsafe { checked_slice(hits_ta, hit_count) },
        unsafe { checked_slice(hits_tb, hit_count) },
    ) else {
        return ERR_NULL;
    };
    let mut hits = Vec::with_capacity(hit_count);
    for idx in 0..hit_count {
        let (Some(&x), Some(&y), Some(&z), Some(&ta), Some(&tb)) = (
            s_xyz.get(idx * 3),
            s_xyz.get(idx * 3 + 1),
            s_xyz.get(idx * 3 + 2),
            s_ta.get(idx),
            s_tb.get(idx),
        ) else {
            return ERR_INPUT;
        };
        let p = [x, y, z];
        if !finite3(p) || !ta.is_finite() || !tb.is_finite() {
            return ERR_INPUT;
        }
        hits.push((p, ta, tb));
    }
    match chamfer_general_nurbs_extended(
        kind,
        &na,
        closed_a != 0,
        &nb,
        closed_b != 0,
        &hits,
        allow_extend_a != 0,
        allow_extend_b != 0,
        dist_a,
        dist_b,
    ) {
        Ok(sol) => {
            let c = sol.chamfer;
            let mut vals = [0.0_f64; 36];
            let head = [
                c.pa3[0], c.pa3[1], c.pa3[2], c.ta, c.pb3[0], c.pb3[1], c.pb3[2], c.tb, c.arm_a,
                c.arm_b,
            ];
            vals[..10].copy_from_slice(&head);
            let mut ea = [0.0_f64; 13];
            let mut eb = [0.0_f64; 13];
            pack_smooth_ext(sol.ext_a, &mut ea);
            pack_smooth_ext(sol.ext_b, &mut eb);
            vals[10..23].copy_from_slice(&ea);
            vals[23..36].copy_from_slice(&eb);
            unsafe { write_f64_slice(out, &vals) };
            OK
        }
        Err((code, arm_a, arm_b)) => {
            if code == ERR_DIST_TOO_LARGE {
                let mut vals = [0.0; 36];
                vals[8] = arm_a;
                vals[9] = arm_b;
                unsafe { write_f64_slice(out, &vals) };
            }
            code
        }
    }
}

/// Resolve two pick points on a joined curve to a corner segment pair `(i, j)`.
/// Writes 2 `usize` values to `out_indices` on `OK`.
///
/// # Safety
/// `distances_p0`, `distances_p1` readable for `seg_count`; `seg_starts`, `seg_ends` readable
/// for `seg_count * 3`; `p0`, `p1` readable for 3; `out_indices` writable for 2 `usize` values
/// and disjoint from all input spans.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_curve_fillet_pick_corner_v1(
    distances_p0: *const f64,
    distances_p1: *const f64,
    seg_count: usize,
    closed: u8,
    seg_starts: *const f64,
    seg_ends: *const f64,
    p0: *const f64,
    p1: *const f64,
    out_indices: *mut usize,
) -> i32 {
    if !raw_span_is_valid(out_indices.cast_const(), 2) {
        return ERR_NULL;
    }
    let Some(pts_len) = seg_count.checked_mul(3) else {
        return ERR_INPUT;
    };
    let (Some(rd0), Some(rd1), Some(rs), Some(re), Some(rp0), Some(rp1), Some(rout)) = (
        region(distances_p0, seg_count),
        region(distances_p1, seg_count),
        region(seg_starts, pts_len),
        region(seg_ends, pts_len),
        region(p0, 3),
        region(p1, 3),
        region(out_indices.cast_const(), 2),
    ) else {
        return ERR_NULL;
    };
    if !separate(&[rd0, rd1, rs, re, rp0, rp1], &[rout]) {
        return ERR_NULL;
    }
    let (Some(d0), Some(d1), Some(ss), Some(se), Some(pp0), Some(pp1)) = (
        unsafe { checked_slice(distances_p0, seg_count) },
        unsafe { checked_slice(distances_p1, seg_count) },
        unsafe { checked_slice(seg_starts, pts_len) },
        unsafe { checked_slice(seg_ends, pts_len) },
        unsafe { read_p3(p0) },
        unsafe { read_p3(p1) },
    ) else {
        return ERR_NULL;
    };
    let starts: Vec<P3> = ss.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();
    let ends: Vec<P3> = se.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();
    match pick_corner_segments(d0, d1, closed != 0, &starts, &ends, pp0, pp1) {
        Ok((i, j)) => {
            unsafe {
                ptr::write(out_indices, i);
                ptr::write(out_indices.add(1), j);
            }
            OK
        }
        Err(code) => code,
    }
}

/// Validate and order an adjacent segment pair `(i, j)` for `fillet_adjacent_segments`,
/// optionally verifying that a two-segment closed-curve fillet landed at the picked corner.
/// Writes 2 `usize` values `[first, second]` to `out_pair` on `OK`.
///
/// # Safety
/// When `has_near != 0`, `corner0`, `corner1`, `near_pt`, `arc_mid` must each be readable for
/// 3 `f64` values; `out_pair` must be writable for 2 `usize` values and disjoint.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_curve_fillet_adjacent_pair_v1(
    seg_count: usize,
    closed: u8,
    i: usize,
    j: usize,
    has_near: u8,
    corner0: *const f64,
    corner1: *const f64,
    near_pt: *const f64,
    arc_mid: *const f64,
    out_pair: *mut usize,
) -> i32 {
    if !raw_span_is_valid(out_pair.cast_const(), 2) {
        return ERR_NULL;
    }
    let Some(rout) = region(out_pair.cast_const(), 2) else {
        return ERR_NULL;
    };
    let check = if has_near != 0 {
        let (Some(rc0), Some(rc1), Some(rn), Some(rm)) = (
            region(corner0, 3),
            region(corner1, 3),
            region(near_pt, 3),
            region(arc_mid, 3),
        ) else {
            return ERR_NULL;
        };
        if !separate(&[rc0, rc1, rn, rm], &[rout]) {
            return ERR_NULL;
        }
        let (Some(c0), Some(c1), Some(np), Some(am)) = (
            unsafe { read_p3(corner0) },
            unsafe { read_p3(corner1) },
            unsafe { read_p3(near_pt) },
            unsafe { read_p3(arc_mid) },
        ) else {
            return ERR_NULL;
        };
        Some((c0, c1, np, am))
    } else {
        None
    };
    match validate_adjacent_pair(seg_count, closed != 0, i, j, check) {
        Ok((first, second)) => {
            unsafe {
                ptr::write(out_pair, first);
                ptr::write(out_pair.add(1), second);
            }
            OK
        }
        Err(code) => code,
    }
}

// ---------------------------------------------------------------------------
// Tests (hand-derived closed forms, Newton convergence, refusals, MaybeUninit FFI)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::MaybeUninit;

    fn xy_plane() -> Plane3 {
        Plane3 {
            origin: [0.0, 0.0, 0.0],
            x_axis: [1.0, 0.0, 0.0],
            y_axis: [0.0, 1.0, 0.0],
            z_axis: [0.0, 0.0, 1.0],
        }
    }

    /// Counter-clockwise (XY) arc through three points, as `Primitive3::Arc`.
    fn arc_through(p0: P3, pm: P3, p1: P3) -> Primitive3 {
        let (ax, ay, bx, by, cx, cy) = (p0[0], p0[1], pm[0], pm[1], p1[0], p1[1]);
        let d = 2.0 * (ax * (by - cy) + bx * (cy - ay) + cx * (ay - by));
        let sq = |x: f64, y: f64| x * x + y * y;
        let ux = (sq(ax, ay) * (by - cy) + sq(bx, by) * (cy - ay) + sq(cx, cy) * (ay - by)) / d;
        let uy = (sq(ax, ay) * (cx - bx) + sq(bx, by) * (ax - cx) + sq(cx, cy) * (bx - ax)) / d;
        let center = [ux, uy, 0.0];
        let ang = |p: P3| (p[1] - uy).datan2(p[0] - ux);
        let tau = 2.0 * std::f64::consts::PI;
        let (a0, am, a1) = (ang(p0), ang(pm), ang(p1));
        let ccw = (am - a0).rem_euclid(tau) < (a1 - a0).rem_euclid(tau);
        let (s, e) = if ccw { (a0, a1) } else { (a1, a0) };
        Primitive3::Arc {
            center,
            radius: dist3(center, p0),
            plane: xy_plane(),
            start_angle: s,
            end_angle: s + (e - s).rem_euclid(tau),
        }
    }

    const ARC_MAIN: [P3; 3] = [[4.0, 0.0, 0.0], [4.2, 1.5, 0.0], [6.0, 2.0, 0.0]];
    const ARC_SHORT: [P3; 3] = [[4.0, 0.0, 0.0], [4.15, 0.5, 0.0], [4.5, 0.8, 0.0]];

    const Z_PAIRS: [(&str, P3, P3, [P3; 3]); 6] = [
        ("Z1", [4.0, -2.0, 0.0], [7.0, -1.5, 0.0], ARC_MAIN),
        ("Z2", [3.0, -2.5, 0.0], [8.0, -1.0, 0.0], ARC_MAIN),
        ("Z3", [5.0, -3.0, 0.0], [9.0, -2.0, 0.0], ARC_MAIN),
        ("Z4", [6.0, -1.0, 0.0], [8.5, 0.5, 0.0], ARC_MAIN),
        ("Z5", [5.0, -1.5, 0.0], [8.0, -0.5, 0.0], ARC_SHORT),
        ("Z6", [2.0, -2.0, 0.0], [6.0, -2.5, 0.0], ARC_SHORT),
    ];

    /// BH-09: the circle misses the line in every Z pair, so the default refuses. Z1 is
    /// MEASURED in the reference application, with `ExtendArcsBy=Line` succeeding on it.
    #[test]
    fn bh09_arc_extension_needs_the_extended_curves_to_meet() {
        for (tag, l0, l1, ap) in Z_PAIRS {
            let line = Primitive3::Line { p0: l0, p1: l1 };
            let arc = arc_through(ap[0], ap[1], ap[2]);
            for (pa, pb) in [(line, arc), (arc, line)] {
                assert_eq!(
                    fillet_primitives_ext(pa, pb, 1.0, 1e-7, EXTEND_ARCS_ARC).unwrap_err(),
                    ERR_NO_FIT,
                    "{tag}"
                );
            }
        }
        let (_, l0, l1, ap) = Z_PAIRS[0];
        let line = Primitive3::Line { p0: l0, p1: l1 };
        let arc = arc_through(ap[0], ap[1], ap[2]);
        let sol = fillet_primitives_ext(line, arc, 1.0, 1e-7, EXTEND_ARCS_LINE).unwrap();
        // Readback of the reference result, rounded there to three decimals.
        assert_close(dist3(sol.centre, [5.381, -0.756, 0.0]), 0.0, 1e-3, "centre");
        assert_close(dist3(sol.ta3, [5.546, -1.742, 0.0]), 0.0, 1e-3, "line end");
        assert_close(dist3(sol.tb3, [4.453, -1.129, 0.0]), 0.0, 1e-3, "arc end");
        assert_close(sol.sweep.to_degrees(), 77.5811, 1e-2, "sweep");
    }

    /// BH-0018: the documented DEFAULT `ExtendArcsBy=Arc` extends an arc along its own
    /// circle ("maintaining its radius"). Each config forces the tangent point outside the
    /// arc's span, so the no-extension solver refuses and the extension is required.
    #[test]
    fn bh0018_extend_arcs_by_arc_extends_along_the_circle() {
        // Each line crosses the arc's circle outside the arc.
        let configs: [(&str, P3, P3, [P3; 3]); 6] = [
            ("W1", [3.82, -0.94, 0.0], [6.82, -0.44, 0.0], ARC_MAIN),
            ("W2", [2.75, -1.67, 0.0], [7.75, -0.17, 0.0], ARC_MAIN),
            ("W3", [4.52, -1.08, 0.0], [8.52, -0.08, 0.0], ARC_MAIN),
            ("W4", [5.91, -0.84, 0.0], [8.41, 0.66, 0.0], ARC_MAIN),
            ("W5", [4.8, -0.89, 0.0], [7.8, 0.11, 0.0], ARC_SHORT),
            ("W6", [4.67, -0.52, 0.0], [7.67, 0.48, 0.0], ARC_SHORT),
        ];
        for (tag, l0, l1, ap) in configs {
            let line = Primitive3::Line { p0: l0, p1: l1 };
            let arc = arc_through(ap[0], ap[1], ap[2]);
            let Primitive3::Arc {
                center: ac,
                radius: ar,
                plane,
                start_angle: sa,
                end_angle: ea,
            } = arc
            else {
                unreachable!()
            };
            assert_eq!(
                fillet_primitives(line, arc, 1.0, 1e-7).unwrap_err(),
                ERR_NO_FIT,
                "{tag}: extension must be required"
            );
            for (pa, pb, arc_is_b) in [(line, arc, true), (arc, line, false)] {
                let sol = fillet_primitives_ext(pa, pb, 1.0, 1e-7, EXTEND_ARCS_ARC)
                    .unwrap_or_else(|e| panic!("{tag}: ExtendArcsBy=Arc refused ({e})"));
                let (t_line, t_arc, mode, anchor) = if arc_is_b {
                    (sol.ta3, sol.tb3, sol.ext_mode_b, sol.ext_anchor_b)
                } else {
                    (sol.tb3, sol.ta3, sol.ext_mode_a, sol.ext_anchor_a)
                };
                assert_eq!(
                    if arc_is_b {
                        sol.ext_mode_a
                    } else {
                        sol.ext_mode_b
                    },
                    EXT_MODE_NONE,
                    "{tag}: the line is not extended"
                );
                // Exact tangency: fillet arc radius 1, touching the line and the circle.
                assert_close(dist3(sol.centre, t_line), 1.0, 1e-9, "line tangent radius");
                assert_close(dist3(sol.centre, t_arc), 1.0, 1e-9, "arc tangent radius");
                assert_close(dist3(sol.centre, sol.mid), 1.0, 1e-9, "fillet mid radius");
                // On the (straight-extended) line: zero cross product with its direction.
                let ld = unit3(sub3(l1, l0));
                assert_close(
                    dist3(cross3(sub3(t_line, l0), ld), [0.0; 3]),
                    0.0,
                    1e-9,
                    "on line",
                );
                let dc = dist3(sol.centre, ac);
                assert!(
                    (dc - (ar + 1.0)).abs() < 1e-9 || (dc - (ar - 1.0)).abs() < 1e-9,
                    "{tag}: fillet circle tangent to the arc's circle (dc={dc})"
                );
                // Radius maintained: the tangent point and the extended arc's midpoint lie
                // ON the original circle, outside the original span.
                assert_close(
                    dist3(t_arc, ac),
                    ar,
                    1e-9,
                    "arc tangent point on the circle",
                );
                assert!(
                    !on_input(arc, t_arc),
                    "{tag}: tangent point is past the arc"
                );
                assert!(
                    mode == EXT_MODE_ARC_START_ARC || mode == EXT_MODE_ARC_END_ARC,
                    "{tag}: arc must be extended along its circle, got mode {mode}"
                );
                assert_close(
                    dist3(anchor, ac),
                    ar,
                    1e-9,
                    "extended-arc midpoint on circle",
                );
                // The midpoint bisects the extended arc [kept end .. tangent point].
                let kept = if mode == EXT_MODE_ARC_END_ARC { sa } else { ea };
                let kept3 = arc_point_3d(ac, ar, plane, kept);
                assert_close(
                    dist3(anchor, kept3),
                    dist3(anchor, t_arc),
                    1e-9,
                    "midpoint equidistant from both ends of the extended arc",
                );
                // The extended arc contains the original arc: the midpoint is past the
                // original mid when extending at the end (and before it at the start).
                let rel = (arc_angle(plane, ac, anchor) - sa).rem_euclid(std::f64::consts::TAU);
                if mode == EXT_MODE_ARC_END_ARC {
                    assert!(
                        rel > 0.5 * (ea - sa),
                        "{tag}: END midpoint past original mid"
                    );
                } else {
                    assert!(
                        rel > ea - sa || rel < 0.5 * (ea - sa),
                        "{tag}: START midpoint before original mid"
                    );
                }
            }
        }
    }

    /// BH-0018 chamfer side (Z1c, Z5c): the arc's circle never reaches the line, so a
    /// radius-keeping extension has no corner -- an honest refusal, not a silent fallback.
    /// A line that DOES cross the extended circle gets an exact on-circle chamfer point.
    #[test]
    fn bh0018_chamfer_extend_arcs_by_arc() {
        for (tag, l0, l1, ap) in [
            ("Z1c", [4.0, -2.0, 0.0], [7.0, -1.5, 0.0], ARC_MAIN),
            ("Z5c", [5.0, -1.5, 0.0], [8.0, -0.5, 0.0], ARC_SHORT),
        ] {
            let line = Primitive3::Line { p0: l0, p1: l1 };
            let arc = arc_through(ap[0], ap[1], ap[2]);
            assert_eq!(
                chamfer_primitives_ext(line, arc, 1.0, 1.0, 1e-7, EXTEND_ARCS_ARC)
                    .unwrap_err()
                    .0,
                ERR_NO_HITS,
                "{tag}"
            );
            assert!(chamfer_primitives_ext(line, arc, 1.0, 1.0, 1e-7, EXTEND_ARCS_LINE).is_ok());
        }
        // Arc centre origin r = 10, 0..90 deg; horizontal line y = -5 from x = 0 to 20.
        // The circle crosses it at (sqrt(75), -5), angle -30 deg: past the START by 30 deg.
        let arc = Primitive3::Arc {
            center: [0.0; 3],
            radius: 10.0,
            plane: xy_plane(),
            start_angle: 0.0,
            end_angle: std::f64::consts::FRAC_PI_2,
        };
        let line = Primitive3::Line {
            p0: [0.0, -5.0, 0.0],
            p1: [20.0, -5.0, 0.0],
        };
        let q = [75.0_f64.sqrt(), -5.0, 0.0];
        let sol = chamfer_primitives_ext(arc, line, 1.0, 2.0, 1e-7, EXTEND_ARCS_ARC)
            .expect("ExtendArcsBy=Arc chamfer");
        let phi = -std::f64::consts::FRAC_PI_6 + 0.1;
        assert_pt_close(
            sol.pa3,
            [10.0 * phi.dcos(), 10.0 * phi.dsin(), 0.0],
            1e-9,
            "arc walk",
        );
        assert_pt_close(sol.pb3, [q[0] + 2.0, -5.0, 0.0], 1e-9, "line walk");
        assert_eq!(sol.ext_mode_a, EXT_MODE_ARC_START_ARC);
        let mid_phi = 0.5 * (phi + std::f64::consts::FRAC_PI_2);
        assert_pt_close(
            sol.ext_anchor_a,
            [10.0 * mid_phi.dcos(), 10.0 * mid_phi.dsin(), 0.0],
            1e-9,
            "extended arc midpoint",
        );
        assert_eq!(sol.ext_mode_b, EXT_MODE_NONE);
        assert_close(
            sol.arm_a,
            10.0 * (std::f64::consts::FRAC_PI_6 + std::f64::consts::FRAC_PI_2),
            1e-9,
            "arm",
        );
        // Walking past the extension lands back inside the original span: no extension.
        let deep = chamfer_primitives_ext(arc, line, 7.0, 1.0, 1e-7, EXTEND_ARCS_ARC).unwrap();
        assert_eq!(deep.ext_mode_a, EXT_MODE_NONE);
        let phi2 = -std::f64::consts::FRAC_PI_6 + 0.7;
        assert_pt_close(
            deep.pa3,
            [10.0 * phi2.dcos(), 10.0 * phi2.dsin(), 0.0],
            1e-9,
            "deep",
        );
    }

    /// BH-0018 Y3: two non-meeting freeform cubics; default `ExtendOtherCurvesBy=Line`
    /// extends with an exact tangent LINE. A's end tangent (1, 0.6) passes through B's start.
    #[test]
    fn bh0018_extend_other_curves_by_line() {
        let raw = |p: [[f64; 2]; 4]| -> Vec<f64> {
            p.iter().flat_map(|q| [q[0], q[1], 0.0, 1.0]).collect()
        };
        let (ra, rb) = (
            raw([[0.0, 0.0], [1.0, 0.6], [2.0, 0.4], [3.0, 1.0]]),
            raw([[5.0, 2.2], [6.0, 1.6], [7.0, 1.9], [8.0, 1.2]]),
        );
        let a = Nurbs::new(4, &CUBIC_BEZIER_KNOTS, &ra, false).unwrap();
        let b = Nurbs::new(4, &CUBIC_BEZIER_KNOTS, &rb, false).unwrap();
        assert!(fillet_general_nurbs(&a, false, &b, false, 1.0, 1e-7).is_err());
        let sol = fillet_general_nurbs_extended(
            ExtKind::Line,
            &a,
            false,
            &b,
            false,
            true,
            true,
            1.0,
            1e-7,
        )
        .expect("ExtendOtherCurvesBy=Line fillet");
        let f = sol.fillet;
        assert_close(dist3(f.centre, f.fa3), 1.0, 1e-6, "radius at A");
        assert_close(dist3(f.centre, f.fb3), 1.0, 1e-6, "radius at B");
        let mut exts = 0;
        for ext in [sol.ext_a, sol.ext_b].into_iter().flatten() {
            exts += 1;
            let c = ext.cvs;
            let d = sub3(c[3], c[0]);
            for (i, q) in c.iter().enumerate() {
                // Collinear and equally spaced: the segment is an exact straight line.
                let want = add3(c[0], scale3(d, i as f64 / 3.0));
                assert_pt_close(*q, want, 1e-12, "line extension control point");
            }
        }
        assert!(exts >= 1, "an extension must have been needed");
        let ea = sol
            .ext_a
            .expect("A is extended (its tangent ray reaches B)");
        assert_eq!(ea.end, EXT_END);
        assert_pt_close(
            ea.cvs[0],
            [3.0, 1.0, 0.0],
            1e-12,
            "extension starts at A's end",
        );
        let d = unit3(sub3(ea.cvs[3], ea.cvs[0]));
        let t = unit3([1.0, 0.6, 0.0]);
        assert_pt_close(d, t, 1e-12, "extension is tangent to A");
        // The fillet's A-side tangent point lies on that line.
        assert_close(
            dist3(cross3(sub3(f.fa3, ea.cvs[0]), t), [0.0; 3]),
            0.0,
            1e-6,
            "on line",
        );
        // Smooth kind is untouched and differs (curvature-continuous, not a line).
        let sm = fillet_general_nurbs_smooth(&a, false, &b, false, true, true, 1.0, 1e-7).unwrap();
        assert!(dist3(sm.fillet.centre, f.centre) > 1e-6);
    }

    fn assert_close(actual: f64, expected: f64, tol: f64, label: &str) {
        assert!(
            (actual - expected).abs() <= tol,
            "{label}: actual={actual}, expected={expected}, diff={}",
            (actual - expected).abs()
        );
    }

    fn assert_pt_close(actual: P3, expected: P3, tol: f64, label: &str) {
        let d = dist3(actual, expected);
        assert!(
            d <= tol,
            "{label}: actual={actual:?}, expected={expected:?}, dist={d}"
        );
    }

    #[test]
    fn line_line_fillet_60_degree_bisector_closed_form() {
        // Two lines meeting at origin with included angle theta = 60 deg (pi/3):
        // half = pi/6, sin(half) = 0.5, tan(half) = 1/sqrt(3).
        // For r = 2: centre distance = r / sin(pi/6) = 4 along bisector (cos 30, sin 30) = (sqrt(3)/2, 0.5)
        // -> centre = (2*sqrt(3), 2, 0), tan_len = 2*sqrt(3).
        let theta = std::f64::consts::FRAC_PI_3;
        let a0 = [0.0, 0.0, 0.0];
        let a1 = [10.0, 0.0, 0.0];
        let b0 = [0.0, 0.0, 0.0];
        let b1 = [10.0 * theta.dcos(), 10.0 * theta.dsin(), 0.0];
        let r = 2.0;

        let sol = fillet_lines(a0, a1, b0, b1, r).expect("60-deg corner should fillet");
        let expected_tan = r / (theta / 2.0).dtan(); // 2*sqrt(3)
        let expected_centre = [2.0 * 3.0_f64.sqrt(), 2.0, 0.0];
        let expected_t1 = [expected_tan, 0.0, 0.0];
        let expected_t2 = [
            expected_tan * theta.dcos(),
            expected_tan * theta.dsin(),
            0.0,
        ];

        assert_close(sol.tan_len, expected_tan, 1e-12, "tan_len");
        assert_pt_close(
            sol.centre,
            expected_centre,
            1e-12,
            "centre on bisector at r/sin(theta/2)",
        );
        assert_pt_close(sol.t1, expected_t1, 1e-12, "t1");
        assert_pt_close(sol.t2, expected_t2, 1e-12, "t2");
        assert_close(dist3(sol.centre, sol.t1), r, 1e-12, "|centre - t1| == r");
        assert_close(dist3(sol.centre, sol.t2), r, 1e-12, "|centre - t2| == r");
        assert_close(dist3(sol.centre, sol.mid), r, 1e-12, "|centre - mid| == r");
    }

    #[test]
    fn line_line_fillet_refusals() {
        // Radius too large for 3-unit right-angle corner
        let err = fillet_lines(
            [0.0, 0.0, 0.0],
            [3.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
            [0.0, 3.0, 0.0],
            5.0,
        )
        .unwrap_err();
        assert_eq!(err.0, ERR_RADIUS_TOO_LARGE);

        // Parallel lines
        let err = fillet_lines(
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [0.0, 2.0, 0.0],
            [10.0, 2.0, 0.0],
            1.0,
        )
        .unwrap_err();
        assert_eq!(err.0, ERR_PARALLEL);

        // Zero / negative radius
        let err = fillet_lines(
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
            [0.0, 10.0, 0.0],
            0.0,
        )
        .unwrap_err();
        assert_eq!(err.0, ERR_NONPOSITIVE_RADIUS);
    }

    #[test]
    fn line_line_chamfer_two_distances_and_refusals() {
        let sol = chamfer_lines(
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
            [0.0, 10.0, 0.0],
            2.0,
            3.0,
        )
        .expect("chamfer should succeed");
        assert_pt_close(sol.t1, [2.0, 0.0, 0.0], 1e-12, "chamfer t1");
        assert_pt_close(sol.t2, [0.0, 3.0, 0.0], 1e-12, "chamfer t2");

        let err = chamfer_lines(
            [0.0, 0.0, 0.0],
            [3.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
            [0.0, 3.0, 0.0],
            4.0,
            1.0,
        )
        .unwrap_err();
        assert_eq!(err.0, ERR_DIST_TOO_LARGE);
    }

    #[test]
    fn line_circle_and_arc_arc_closed_form_tangent_points() {
        // Circle R=5 at origin + horizontal line y=6 from x=0..10, fillet R=1:
        // centre y = 6 - 1 = 5, |centre| = 5 + 1 = 6 => x = sqrt(36 - 25) = sqrt(11).
        // Tangent on line: (sqrt(11), 6, 0).
        // Tangent on circle: (5/6 * sqrt(11), 25/6, 0).
        let circle = Primitive3::Circle {
            center: [0.0, 0.0, 0.0],
            radius: 5.0,
            plane: xy_plane(),
        };
        let line = Primitive3::Line {
            p0: [0.0, 6.0, 0.0],
            p1: [10.0, 6.0, 0.0],
        };
        let sol = fillet_primitives(circle, line, 1.0, 1e-7).expect("line/circle fillet");
        let s11 = 11.0_f64.sqrt();
        assert_pt_close(sol.centre, [s11, 5.0, 0.0], 1e-12, "line/circle centre");
        assert_pt_close(
            sol.ta3,
            [5.0 * s11 / 6.0, 25.0 / 6.0, 0.0],
            1e-12,
            "tangent on circle",
        );
        assert_pt_close(sol.tb3, [s11, 6.0, 0.0], 1e-12, "tangent on line");

        // Two non-intersecting arcs: C0=(0,0) R=5 (angles 0..pi/2), C1=(11,0) R=5 (angles pi/2..pi).
        // Because |C1 - C0| = 11 > R0 + R1 = 10, only the external offset loci (R0+r=6, R1+r=6)
        // intersect: centre at x = 5.5, y = sqrt(6^2 - 5.5^2) = sqrt(5.75).
        // Tangent on arc 0: (5/6 * 5.5, 5/6 * sqrt(5.75)).
        // Tangent on arc 1: (11 - 5/6 * 5.5, 5/6 * sqrt(5.75)).
        let arc0 = Primitive3::Arc {
            center: [0.0, 0.0, 0.0],
            radius: 5.0,
            plane: xy_plane(),
            start_angle: 0.0,
            end_angle: std::f64::consts::FRAC_PI_2,
        };
        let arc1 = Primitive3::Arc {
            center: [11.0, 0.0, 0.0],
            radius: 5.0,
            plane: xy_plane(),
            start_angle: std::f64::consts::FRAC_PI_2,
            end_angle: std::f64::consts::PI,
        };
        let sol_aa = fillet_primitives(arc0, arc1, 1.0, 1e-7).expect("arc/arc fillet");
        let y_c = (36.0_f64 - 5.5 * 5.5).sqrt();
        assert_pt_close(sol_aa.centre, [5.5, y_c, 0.0], 1e-12, "arc/arc centre");
        assert_pt_close(
            sol_aa.ta3,
            [5.0 * 5.5 / 6.0, 5.0 * y_c / 6.0, 0.0],
            1e-12,
            "arc/arc tangent A",
        );
        assert_pt_close(
            sol_aa.tb3,
            [11.0 - 5.0 * 5.5 / 6.0, 5.0 * y_c / 6.0, 0.0],
            1e-12,
            "arc/arc tangent B",
        );

        // Concentric circles refusal
        let inner = Primitive3::Circle {
            center: [0.0, 0.0, 0.0],
            radius: 3.0,
            plane: xy_plane(),
        };
        assert_eq!(
            fillet_primitives(circle, inner, 1.0, 1e-7).unwrap_err(),
            ERR_CONCENTRIC
        );
    }

    #[test]
    fn general_nurbs_newton_converges_and_refuses_nonconvergence() {
        // Two quadratic Bezier curves meeting at (0,0,0) and curving gently outward:
        // A: CVs (0,0,0), (5,0,0), (10,-3,0)
        // B: CVs (0,0,0), (0,5,0), (-3,10,0)
        // Curved free-form corner (not lines, not arcs!).
        let knots = [0.0, 0.0, 1.0, 1.0];
        let cvs_a = [
            0.0, 0.0, 0.0, 1.0, //
            5.0, 0.0, 0.0, 1.0, //
            10.0, -3.0, 0.0, 1.0,
        ];
        let cvs_b = [
            0.0, 0.0, 0.0, 1.0, //
            0.0, 5.0, 0.0, 1.0, //
            -3.0, 10.0, 0.0, 1.0,
        ];
        let na = Nurbs::new(3, &knots, &cvs_a, false).unwrap();
        let nb = Nurbs::new(3, &knots, &cvs_b, false).unwrap();

        let r = 1.5;
        let sol = fillet_general_nurbs(&na, false, &nb, false, r, 1e-7)
            .expect("general NURBS fillet should converge");
        // Verify independently: exact distance to both curves equals r within NEWTON_RESIDUAL_TOL,
        // and radius vector (centre - foot) is orthogonal to curve tangent at both feet!
        assert_close(
            dist3(sol.centre, sol.fa3),
            r,
            NEWTON_RESIDUAL_TOL,
            "dist(C, fa3) == r",
        );
        assert_close(
            dist3(sol.centre, sol.fb3),
            r,
            NEWTON_RESIDUAL_TOL,
            "dist(C, fb3) == r",
        );
        assert_close(
            dist3(sol.centre, sol.mid),
            r,
            NEWTON_RESIDUAL_TOL,
            "dist(C, mid) == r",
        );
        let tan_a = unit3(na.point_and_tangent(sol.ta)[1]);
        let tan_b = unit3(nb.point_and_tangent(sol.tb)[1]);
        assert_close(
            dot3(unit3(sub3(sol.centre, sol.fa3)), tan_a),
            0.0,
            1e-6,
            "tangent orthogonality on A",
        );
        assert_close(
            dot3(unit3(sub3(sol.centre, sol.fb3)), tan_b),
            0.0,
            1e-6,
            "tangent orthogonality on B",
        );

        // Radius way too large -> refuses with ERR_NO_CONVERGENCE (feet run off curve ends)
        assert_eq!(
            fillet_general_nurbs(&na, false, &nb, false, 50.0, 1e-7).unwrap_err(),
            ERR_NO_CONVERGENCE
        );
    }

    #[test]
    fn general_nurbs_chamfer_walk_back_closed_form() {
        // Straight NURBS along X (0..10) and along Y (0..10) meeting at origin:
        // walk_back by dist_a=2.5, dist_b=4.0 must land at (2.5, 0, 0) and (0, 4.0, 0).
        let knots = [0.0, 1.0];
        let cvs_a = [0.0, 0.0, 0.0, 1.0, 10.0, 0.0, 0.0, 1.0];
        let cvs_b = [0.0, 0.0, 0.0, 1.0, 0.0, 10.0, 0.0, 1.0];
        let na = Nurbs::new(2, &knots, &cvs_a, false).unwrap();
        let nb = Nurbs::new(2, &knots, &cvs_b, false).unwrap();
        let hits = [([0.0, 0.0, 0.0], 0.0, 0.0)];

        let sol = chamfer_general_nurbs(&na, false, &nb, false, &hits, 2.5, 4.0)
            .expect("general chamfer should succeed");
        assert_pt_close(sol.pa3, [2.5, 0.0, 0.0], 1e-9, "walk_back A");
        assert_pt_close(sol.pb3, [0.0, 4.0, 0.0], 1e-9, "walk_back B");

        // Distance > arm length -> ERR_DIST_TOO_LARGE
        assert_eq!(
            chamfer_general_nurbs(&na, false, &nb, false, &hits, 12.0, 1.0)
                .unwrap_err()
                .0,
            ERR_DIST_TOO_LARGE
        );

        // Parameter-remapping regression (ArcCurve -> ToNurbsCurve parameterization mismatch):
        // Rational degree-2 quarter circle R=10 in XY (angle 0..pi/2) crossed by radial line at pi/6.
        // Passing the raw arc-angle parameter (pi/6) while the NURBS domain is [0, 1] must recover
        // the exact NURBS parameter from the 3-D hit point and walk back by 0.5 along the arc
        // (new angle = pi/6 + 0.5/10 = pi/6 + 0.05 toward the longer arm pi/2).
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let arc_knots = [0.0, 0.0, 1.0, 1.0];
        let arc_cvs = [
            10.0,
            0.0,
            0.0,
            1.0, //
            10.0 * w,
            10.0 * w,
            0.0,
            w, //
            0.0,
            10.0,
            0.0,
            1.0,
        ];
        let arc_nurbs = Nurbs::new(3, &arc_knots, &arc_cvs, true).unwrap();
        let phi = std::f64::consts::FRAC_PI_6;
        let hit_pt = [10.0 * phi.dcos(), 10.0 * phi.dsin(), 0.0];
        let ray_cvs = [
            0.0,
            0.0,
            0.0,
            1.0,
            12.0 * phi.dcos(),
            12.0 * phi.dsin(),
            0.0,
            1.0,
        ];
        let ray_nurbs = Nurbs::new(2, &knots, &ray_cvs, false).unwrap();
        // Deliberately pass arc-angle `phi` (~0.5236) which does NOT match the rational NURBS param
        let remap_hits = [(hit_pt, phi, 10.0 / 12.0)];
        let sol_arc =
            chamfer_general_nurbs(&arc_nurbs, false, &ray_nurbs, false, &remap_hits, 0.5, 0.5)
                .expect("remapped arc/line chamfer should succeed");
        let exp_phi = phi + 0.5 / 10.0;
        assert_pt_close(
            sol_arc.pa3,
            [10.0 * exp_phi.dcos(), 10.0 * exp_phi.dsin(), 0.0],
            1e-6,
            "remapped arc walk_back",
        );
        assert_pt_close(
            sol_arc.pb3,
            [9.5 * phi.dcos(), 9.5 * phi.dsin(), 0.0],
            1e-6,
            "ray walk_back",
        );
    }

    #[test]
    fn newton_rejects_nontangent_endpoint_distance_solution() {
        // Segment (0,0)..(1,0) and quadratic Bezier (2.8,-0.6), (0.8,0.4), (2.8,1.4) at z=0.
        // Centre (1.3, 0.4) is at distance 0.5 from both curves, but the foot on the segment is
        // the endpoint (1,0) and NOT tangent — `at_end` guard must reject it.
        let lin_knots = [0.0, 1.0];
        let seg_cvs = [0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0];
        let bez_knots = [0.0, 0.0, 1.0, 1.0];
        let bez_cvs = [
            2.8, -0.6, 0.0, 1.0, //
            0.8, 0.4, 0.0, 1.0, //
            2.8, 1.4, 0.0, 1.0,
        ];
        let seg = Nurbs::new(2, &lin_knots, &seg_cvs, false).unwrap();
        let bez = Nurbs::new(3, &bez_knots, &bez_cvs, false).unwrap();
        let res = fillet_newton_nurbs(
            &seg,
            false,
            &bez,
            false,
            0.5,
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [1.3, 0.4],
            80,
        );
        assert_eq!(res.unwrap_err(), ERR_NO_CONVERGENCE);
    }

    #[test]
    fn pick_corner_and_adjacent_pair_rules() {
        // Open 3-segment polyline: (0,0)-(10,0)-(10,10)-(0,10)
        let starts = [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [10.0, 10.0, 0.0]];
        let ends = [[10.0, 0.0, 0.0], [10.0, 10.0, 0.0], [0.0, 10.0, 0.0]];
        // Both picks near end of segment 0 (near corner (10,0)) -> resolves to (0, 1)
        let pair = pick_corner_segments(
            &[0.0, 1.0, 10.0],
            &[0.0, 0.5, 10.0],
            false,
            &starts,
            &ends,
            [9.0, 0.0, 0.0],
            [9.5, 0.0, 0.0],
        )
        .expect("same-segment near shared end resolves to corner");
        assert_eq!(pair, (0, 1));

        // Both picks near free start of segment 0 on open curve -> ERR_SAME_SEGMENT
        assert_eq!(
            pick_corner_segments(
                &[0.0, 9.0, 10.0],
                &[0.0, 8.5, 10.0],
                false,
                &starts,
                &ends,
                [1.0, 0.0, 0.0],
                [1.5, 0.0, 0.0],
            )
            .unwrap_err(),
            ERR_SAME_SEGMENT
        );

        // Non-adjacent segments (0, 2) on open curve -> ERR_NOT_ADJACENT
        assert_eq!(
            validate_adjacent_pair(3, false, 0, 2, None).unwrap_err(),
            ERR_NOT_ADJACENT
        );
        // Wrap-around on closed curve -> (2, 0)
        assert_eq!(validate_adjacent_pair(3, true, 0, 2, None).unwrap(), (2, 0));

        // Two-segment closed curve wrong-corner refusal
        assert_eq!(
            validate_adjacent_pair(
                2,
                true,
                0,
                1,
                Some((
                    [0.0, 0.0, 0.0],
                    [10.0, 0.0, 0.0],
                    [0.5, 0.0, 0.0],
                    [9.5, 0.0, 0.0]
                ))
            )
            .unwrap_err(),
            ERR_WRONG_CORNER
        );
    }

    #[test]
    fn ffi_maybe_uninit_soundness_and_err_short() {
        // 1. Line/line fillet into MaybeUninit buffer + overlap rejection
        let a0 = [0.0, 0.0, 0.0];
        let a1 = [10.0, 0.0, 0.0];
        let b0 = [0.0, 0.0, 0.0];
        let b1 = [0.0, 10.0, 0.0];
        let mut out = MaybeUninit::<[f64; 21]>::uninit();
        let rc = unsafe {
            narwhal_pure_core_curve_fillet_lines_v1(
                a0.as_ptr(),
                a1.as_ptr(),
                b0.as_ptr(),
                b1.as_ptr(),
                2.0,
                out.as_mut_ptr().cast(),
            )
        };
        assert_eq!(rc, OK);
        let vals = unsafe { out.assume_init() };
        assert_pt_close(
            [vals[0], vals[1], vals[2]],
            [2.0, 2.0, 0.0],
            1e-12,
            "FFI centre",
        );

        // Overlapping input/output rejected before any reads/writes
        let mut shared = [0.0_f64; 21];
        let rc_overlap = unsafe {
            narwhal_pure_core_curve_fillet_lines_v1(
                shared.as_ptr(),
                a1.as_ptr(),
                b0.as_ptr(),
                b1.as_ptr(),
                2.0,
                shared.as_mut_ptr(),
            )
        };
        assert_eq!(rc_overlap, ERR_NULL);

        // 2. Primitive candidates two-pass ERR_SHORT -> OK into MaybeUninit
        let mut data_a = [0.0_f64; 18];
        data_a[3] = 5.0; // circle R=5 at origin
        data_a[7] = 1.0; // XAxis
        data_a[11] = 1.0; // YAxis
        data_a[15] = 1.0; // ZAxis
        let mut data_b = [0.0_f64; 18];
        data_b[0] = 0.0;
        data_b[1] = 6.0;
        data_b[3] = 10.0;
        data_b[4] = 6.0;

        let mut count = MaybeUninit::<usize>::uninit();
        let rc_short = unsafe {
            narwhal_pure_core_curve_fillet_primitive_candidates_v1(
                PRIM_CIRCLE,
                data_a.as_ptr(),
                PRIM_LINE,
                data_b.as_ptr(),
                1.0,
                1e-7,
                ptr::null_mut(),
                0,
                count.as_mut_ptr(),
            )
        };
        assert_eq!(rc_short, ERR_SHORT);
        let n_cands = unsafe { count.assume_init() };
        assert!(n_cands >= 1);

        let mut buf: Vec<MaybeUninit<f64>> = vec![MaybeUninit::uninit(); n_cands * 12];
        let rc_ok = unsafe {
            narwhal_pure_core_curve_fillet_primitive_candidates_v1(
                PRIM_CIRCLE,
                data_a.as_ptr(),
                PRIM_LINE,
                data_b.as_ptr(),
                1.0,
                1e-7,
                buf.as_mut_ptr().cast(),
                buf.len(),
                count.as_mut_ptr(),
            )
        };
        assert_eq!(rc_ok, OK);

        // 3. NURBS FFI overlap rejection BEFORE any input reads (using uninitialized buffer)
        let knots = [0.0, 0.0, 1.0, 1.0];
        let mut uninit_overlap = MaybeUninit::<[f64; 15]>::uninit();
        let cvs_b = [
            0.0, 0.0, 0.0, 1.0, //
            0.0, 5.0, 0.0, 1.0, //
            -3.0, 10.0, 0.0, 1.0,
        ];
        // Passing `uninit_overlap` as both `cvs_a` (3 CVs = 12 doubles) and `out` (15 doubles)
        // must be rejected by `separate` BEFORE dereferencing/reading `cvs_a`.
        let rc_nurbs_overlap = unsafe {
            narwhal_pure_core_curve_fillet_general_nurbs_v1(
                3,
                knots.as_ptr(),
                knots.len(),
                uninit_overlap.as_ptr().cast(),
                3,
                0,
                0,
                3,
                knots.as_ptr(),
                knots.len(),
                cvs_b.as_ptr(),
                3,
                0,
                0,
                1.5,
                1e-7,
                uninit_overlap.as_mut_ptr().cast(),
            )
        };
        assert_eq!(rc_nurbs_overlap, ERR_NULL);
    }

    fn unit_angle(a: P3, b: P3) -> f64 {
        let c = cross3(a, b);
        dot3(c, c).sqrt().datan2(dot3(a, b))
    }

    fn curvature_vec(curve: &Nurbs, t: f64) -> ([f64; 3], [f64; 3], [f64; 3], f64) {
        let [p, d1, d2] = curve.derivatives(t);
        let s2 = dot3(d1, d1);
        let s = s2.sqrt();
        let tan = scale3(d1, 1.0 / s);
        let d2_perp = sub3(d2, scale3(tan, dot3(d2, tan)));
        let kvec = scale3(d2_perp, 1.0 / s2);
        let kmag = dot3(kvec, kvec).sqrt();
        (p, tan, kvec, kmag)
    }

    #[test]
    fn smooth_fillet_cubic_nurbs_short_of_line_g2_and_tangency() {
        // Degree-3 Bezier stopping at x=4, curving upward with exact closed-form curvature
        // at t=1: C'(1) = (4.5, 3.0, 0), C''(1) = (0, 3.0, 0),
        // kappa = |4.5 * 3.0| / (4.5^2 + 3.0^2)^(3/2) = 13.5 / 29.25^(3/2).
        let knots_a = CUBIC_BEZIER_KNOTS;
        let cvs_a = [
            0.0, 0.0, 0.0, 1.0, //
            1.0, 0.0, 0.0, 1.0, //
            2.5, 0.5, 0.0, 1.0, //
            4.0, 1.5, 0.0, 1.0,
        ];
        let knots_b = [0.0, 1.0];
        let cvs_b = [
            7.0, -2.0, 0.0, 1.0, //
            7.0, 10.0, 0.0, 1.0,
        ];
        let a = Nurbs::new(4, &knots_a, &cvs_a, false).unwrap();
        let b = Nurbs::new(2, &knots_b, &cvs_b, false).unwrap();

        // Line behaviour (no smooth extension) refuses because curve A stops short
        assert_eq!(
            fillet_general_nurbs(&a, false, &b, false, 1.0, 1e-7).unwrap_err(),
            ERR_NO_CONVERGENCE
        );

        let sol = fillet_general_nurbs_smooth(&a, false, &b, false, true, false, 1.0, 1e-7)
            .expect("smooth fillet should extend A to meet B");
        let ext = sol.ext_a.expect("curve A should have a smooth extension");
        assert_eq!(ext.end, EXT_END);
        assert!(sol.ext_b.is_none());

        let ext_raw = cubic_cvs4(&ext.cvs);
        let ext_nurbs = Nurbs::new(4, &CUBIC_BEZIER_KNOTS, &ext_raw, false).unwrap();

        // Independent G2 check at the joint: orig(1.0) vs ext(0.0)
        let (p_orig, t_orig, kv_orig, km_orig) = curvature_vec(&a, 1.0);
        let (p_ext, t_ext, kv_ext, km_ext) = curvature_vec(&ext_nurbs, 0.0);
        let expected_kappa = 13.5 / (29.25_f64).dpowf(1.5);
        assert!(
            (km_orig - expected_kappa).abs() / expected_kappa < 1e-12,
            "independent closed-form curvature check: {km_orig} vs {expected_kappa}"
        );
        assert!(
            dist3(p_orig, p_ext) < 1e-12,
            "G0 position mismatch: {}",
            dist3(p_orig, p_ext)
        );
        let tan_angle = unit_angle(t_orig, t_ext);
        assert!(tan_angle < 1e-9, "G1 tangent angle mismatch: {tan_angle}");
        let k_rel = dist3(kv_orig, kv_ext) / km_orig;
        assert!(
            k_rel < 1e-6 && (km_ext - km_orig).abs() / km_orig < 1e-6,
            "G2 curvature mismatch: rel={k_rel}, orig={km_orig}, ext={km_ext}"
        );

        // Fillet arc is tangent to the extension at fa3 and to the line at fb3
        let f = sol.fillet;
        assert!((dist3(f.centre, f.fa3) - 1.0).abs() <= 1e-6);
        assert!((dist3(f.centre, f.fb3) - 1.0).abs() <= 1e-6);
        assert!((dist3(f.centre, f.mid) - 1.0).abs() <= 1e-12);
        assert!(dist3(ext_nurbs.point(1.0), f.fa3) < 1e-9);
        assert!((f.fb3[0] - 7.0).abs() < 1e-9);

        let ext_end_tan = unit3(ext_nurbs.point_and_tangent(1.0)[1]);
        let rad_a = unit3(sub3(f.centre, f.fa3));
        assert!(
            dot3(ext_end_tan, rad_a).abs() < 1e-6,
            "fillet arc must be tangent to extension: dot={}",
            dot3(ext_end_tan, rad_a)
        );
        let rad_b = unit3(sub3(f.centre, f.fb3));
        assert!(
            dot3([0.0, 1.0, 0.0], rad_b).abs() < 1e-6,
            "fillet arc must be tangent to line: dot={}",
            dot3([0.0, 1.0, 0.0], rad_b)
        );
    }

    #[test]
    fn smooth_chamfer_cubic_nurbs_short_of_line_end_and_start_g2() {
        let knots_a = CUBIC_BEZIER_KNOTS;
        let cvs_a = [
            0.0, 0.0, 0.0, 1.0, //
            1.0, 0.0, 0.0, 1.0, //
            2.5, 0.5, 0.0, 1.0, //
            4.0, 1.5, 0.0, 1.0,
        ];
        let knots_b = [0.0, 1.0];
        let cvs_b = [
            7.0, -2.0, 0.0, 1.0, //
            7.0, 10.0, 0.0, 1.0,
        ];
        let a = Nurbs::new(4, &knots_a, &cvs_a, false).unwrap();
        let b = Nurbs::new(2, &knots_b, &cvs_b, false).unwrap();

        // Line behaviour (no hits, no smooth extend) refuses with ERR_NO_HITS
        assert_eq!(
            chamfer_general_nurbs_smooth(&a, false, &b, false, &[], false, false, 1.0, 1.0)
                .unwrap_err()
                .0,
            ERR_NO_HITS
        );

        let sol = chamfer_general_nurbs_smooth(&a, false, &b, false, &[], true, false, 1.0, 1.0)
            .expect("smooth chamfer should extend A to meet B");
        let ext = sol.ext_a.expect("curve A should have a smooth extension");
        assert_eq!(ext.end, EXT_END);
        let ext_raw = cubic_cvs4(&ext.cvs);
        let ext_nurbs = Nurbs::new(4, &CUBIC_BEZIER_KNOTS, &ext_raw, false).unwrap();

        let (p_orig, t_orig, kv_orig, km_orig) = curvature_vec(&a, 1.0);
        let (p_ext, t_ext, kv_ext, km_ext) = curvature_vec(&ext_nurbs, 0.0);
        assert!(dist3(p_orig, p_ext) < 1e-12);
        assert!(unit_angle(t_orig, t_ext) < 1e-9);
        assert!(dist3(kv_orig, kv_ext) / km_orig < 1e-6);
        assert!((km_ext - km_orig).abs() / km_orig < 1e-6);
        assert!(dist3(ext_nurbs.point(1.0), sol.chamfer.pa3) < 1e-9);
        assert!((sol.chamfer.pb3[0] - 7.0).abs() < 1e-9);

        // Reversed curve A so its Start (t=0) is the end near x=7
        let cvs_rev = [
            4.0, 1.5, 0.0, 1.0, //
            2.5, 0.5, 0.0, 1.0, //
            1.0, 0.0, 0.0, 1.0, //
            0.0, 0.0, 0.0, 1.0,
        ];
        let a_rev = Nurbs::new(4, &knots_a, &cvs_rev, false).unwrap();
        let sol_rev =
            chamfer_general_nurbs_smooth(&a_rev, false, &b, false, &[], true, false, 1.0, 1.0)
                .expect("smooth chamfer at Start should succeed");
        let ext_rev = sol_rev.ext_a.expect("start extension expected");
        assert_eq!(ext_rev.end, EXT_START);
        let ext_rev_raw = cubic_cvs4(&ext_rev.cvs);
        let ext_rev_nurbs = Nurbs::new(4, &CUBIC_BEZIER_KNOTS, &ext_rev_raw, false).unwrap();

        // Start extension runs from pa3 (u=0) to orig(0.0) (u=1)
        let (p0_o, t0_o, kv0_o, km0_o) = curvature_vec(&a_rev, 0.0);
        let (p1_e, t1_e, kv1_e, km1_e) = curvature_vec(&ext_rev_nurbs, 1.0);
        assert!(dist3(p0_o, p1_e) < 1e-12);
        assert!(unit_angle(t0_o, t1_e) < 1e-9);
        assert!(dist3(kv0_o, kv1_e) / km0_o < 1e-6);
        assert!((km1_e - km0_o).abs() / km0_o < 1e-6);
        assert!(dist3(ext_rev_nurbs.point(0.0), sol_rev.chamfer.pa3) < 1e-9);
    }

    #[test]
    fn smooth_ffi_maybe_uninit_and_overlap_soundness() {
        let knots_a = CUBIC_BEZIER_KNOTS;
        let cvs_a = [
            0.0, 0.0, 0.0, 1.0, //
            1.0, 0.0, 0.0, 1.0, //
            2.5, 0.5, 0.0, 1.0, //
            4.0, 1.5, 0.0, 1.0,
        ];
        let knots_b = [0.0, 1.0];
        let cvs_b = [
            7.0, -2.0, 0.0, 1.0, //
            7.0, 10.0, 0.0, 1.0,
        ];
        let mut out_f = MaybeUninit::<[f64; 41]>::uninit();
        let rc_f = unsafe {
            narwhal_pure_core_curve_fillet_general_nurbs_smooth_v1(
                4,
                knots_a.as_ptr(),
                knots_a.len(),
                cvs_a.as_ptr(),
                4,
                0,
                0,
                2,
                knots_b.as_ptr(),
                knots_b.len(),
                cvs_b.as_ptr(),
                2,
                0,
                0,
                1,
                0,
                1.0,
                1e-7,
                out_f.as_mut_ptr().cast(),
            )
        };
        assert_eq!(rc_f, OK);
        let vals_f = unsafe { out_f.assume_init() };
        assert_eq!(vals_f[15] as u8, EXT_END);

        let mut out_c = MaybeUninit::<[f64; 36]>::uninit();
        let rc_c = unsafe {
            narwhal_pure_core_curve_chamfer_general_nurbs_smooth_v1(
                4,
                knots_a.as_ptr(),
                knots_a.len(),
                cvs_a.as_ptr(),
                4,
                0,
                0,
                2,
                knots_b.as_ptr(),
                knots_b.len(),
                cvs_b.as_ptr(),
                2,
                0,
                0,
                ptr::null(),
                ptr::null(),
                ptr::null(),
                0,
                1,
                0,
                1.0,
                1.0,
                out_c.as_mut_ptr().cast(),
            )
        };
        assert_eq!(rc_c, OK);
        let vals_c = unsafe { out_c.assume_init() };
        assert_eq!(vals_c[10] as u8, EXT_END);

        // Overlap rejection before any input reads
        let mut alias = MaybeUninit::<[f64; 41]>::uninit();
        let rc_overlap = unsafe {
            narwhal_pure_core_curve_fillet_general_nurbs_smooth_v1(
                4,
                knots_a.as_ptr(),
                knots_a.len(),
                alias.as_ptr().cast(),
                4,
                0,
                0,
                2,
                knots_b.as_ptr(),
                knots_b.len(),
                cvs_b.as_ptr(),
                2,
                0,
                0,
                1,
                0,
                1.0,
                1e-7,
                alias.as_mut_ptr().cast(),
            )
        };
        assert_eq!(rc_overlap, ERR_NULL);
    }

    #[test]
    fn extend_arcs_by_line_fillet_and_chamfer_acceptance_criteria() {
        // Issue #503 acceptance criterion 1 & 2:
        // Arc from (10, 0) to (0, 10) (center origin, r = 10, XY plane)
        // and line x = -5 from y = 20 to y = 30.
        let arc = Primitive3::Arc {
            center: [0.0, 0.0, 0.0],
            radius: 10.0,
            plane: xy_plane(),
            start_angle: 0.0,
            end_angle: std::f64::consts::FRAC_PI_2,
        };
        let line = Primitive3::Line {
            p0: [-5.0, 20.0, 0.0],
            p1: [-5.0, 30.0, 0.0],
        };

        // ExtendArcsBy=Arc (BH-0018): the arc runs on along its circle (r = 10) and the
        // segment extends straight down: centre (-4, sqrt(105)) at distance 11 from the
        // origin, tangent to x = -5 at (-5, sqrt(105)).
        let fa = fillet_primitives_ext(arc, line, 1.0, 1e-7, EXTEND_ARCS_ARC)
            .expect("ExtendArcsBy=Arc extends the arc along its circle");
        let y = 105.0_f64.sqrt();
        assert_pt_close(fa.centre, [-4.0, y, 0.0], 1e-9, "arc-mode centre");
        assert_pt_close(fa.tb3, [-5.0, y, 0.0], 1e-9, "arc-mode tangent on x=-5");
        assert_close(dist3(fa.ta3, [0.0; 3]), 10.0, 1e-9, "arc tangent on circle");
        assert_eq!(fa.ext_mode_a, EXT_MODE_ARC_END_ARC);

        // ExtendArcsBy=Line: tangent line at (0, 10) dir (-1, 0) meets x = -5 at (-5, 10);
        // fillet radius 1 has center (-4, 11), ta3 = (-4, 10), tb3 = (-5, 11).
        let fsol = fillet_primitives_ext(arc, line, 1.0, 1e-7, EXTEND_ARCS_LINE)
            .expect("ExtendArcsBy=Line fillet must succeed");
        assert_pt_close(
            fsol.centre,
            [-4.0, 11.0, 0.0],
            1e-9,
            "fillet centre (-4, 11)",
        );
        assert_pt_close(
            fsol.ta3,
            [-4.0, 10.0, 0.0],
            1e-9,
            "fillet tangent on arc line",
        );
        assert_pt_close(fsol.tb3, [-5.0, 11.0, 0.0], 1e-9, "fillet tangent on x=-5");
        assert_close(dist3(fsol.centre, fsol.mid), 1.0, 1e-12, "mid radius == 1");
        assert_eq!(fsol.ext_mode_a, EXT_MODE_ARC_END_LINE);
        assert_pt_close(
            fsol.ext_anchor_a,
            [0.0, 10.0, 0.0],
            1e-12,
            "anchor at arc end",
        );
        assert_eq!(fsol.ext_mode_b, EXT_MODE_NONE);

        // Symmetric order (line, arc) yields the same fillet centre.
        let fsol_rev = fillet_primitives_ext(line, arc, 1.0, 1e-7, EXTEND_ARCS_LINE)
            .expect("reversed (line, arc) ExtendArcsBy=Line fillet");
        assert_pt_close(fsol_rev.centre, [-4.0, 11.0, 0.0], 1e-9, "reversed centre");
        assert_eq!(fsol_rev.ext_mode_a, EXT_MODE_NONE);
        assert_eq!(fsol_rev.ext_mode_b, EXT_MODE_ARC_END_LINE);

        // Chamfer distances 1, 1 on the same input: (-4, 10) to (-5, 11).
        let csol = chamfer_primitives_ext(arc, line, 1.0, 1.0, 1e-7, EXTEND_ARCS_LINE)
            .expect("ExtendArcsBy=Line chamfer must succeed");
        assert_pt_close(csol.pa3, [-4.0, 10.0, 0.0], 1e-9, "chamfer start (-4, 10)");
        assert_pt_close(csol.pb3, [-5.0, 11.0, 0.0], 1e-9, "chamfer end (-5, 11)");
        assert_eq!(csol.ext_mode_a, EXT_MODE_ARC_END_LINE);
        assert_pt_close(csol.ext_anchor_a, [0.0, 10.0, 0.0], 1e-12, "chamfer anchor");
        assert_eq!(csol.ext_mode_b, EXT_MODE_NONE);

        // Chamfer distance larger than tangent line length (6 > 5) walks 1 unit back onto the arc.
        let csol_deep = chamfer_primitives_ext(arc, line, 6.0, 1.0, 1e-7, EXTEND_ARCS_LINE)
            .expect("chamfer walking past arc end onto arc");
        let exp_phi = std::f64::consts::FRAC_PI_2 - 0.1;
        assert_pt_close(
            csol_deep.pa3,
            [10.0 * exp_phi.dcos(), 10.0 * exp_phi.dsin(), 0.0],
            1e-9,
            "chamfer walked back onto arc",
        );
        assert_eq!(csol_deep.ext_mode_a, EXT_MODE_NONE);

        // Two short arcs meeting via their tangent lines:
        // Arc A: center (0,0), R=10, 0..pi/2 -> end tangent at (0,10) dir (-1,0) (line y=10)
        // Arc B: center (-15,20), R=10, -pi/2..0 -> end tangent at (-5,20) dir (0,1) ...
        // Use start tangent at (-15,10)? No, use end at (-5,20) going down: sa=0, ea=pi/2 -> start at (-5,20) dir (0,-1) (line x=-5)!
        let arc_b = Primitive3::Arc {
            center: [-15.0, 20.0, 0.0],
            radius: 10.0,
            plane: xy_plane(),
            start_angle: 0.0,
            end_angle: std::f64::consts::FRAC_PI_2,
        };
        let faa = fillet_primitives_ext(arc, arc_b, 1.0, 1e-7, EXTEND_ARCS_LINE)
            .expect("arc/arc ExtendArcsBy=Line fillet");
        assert_pt_close(
            faa.centre,
            [-4.0, 11.0, 0.0],
            1e-9,
            "arc/arc tangent-line centre",
        );
        assert_eq!(faa.ext_mode_a, EXT_MODE_ARC_END_LINE);
        assert_eq!(faa.ext_mode_b, EXT_MODE_ARC_START_LINE);

        // Extending an arc at its START (sa=0 at (10,0), outward tangent (0,-1))
        // against horizontal line y = -5 (x in [20, 30]): corner Q = (10, -5).
        let line_start = Primitive3::Line {
            p0: [20.0, -5.0, 0.0],
            p1: [30.0, -5.0, 0.0],
        };
        // ExtendArcsBy=Arc: the mirror image of the END case -- the arc runs on past its
        // START along the circle; the segment extends straight back to x = sqrt(105).
        let fas = fillet_primitives_ext(arc, line_start, 1.0, 1e-7, EXTEND_ARCS_ARC)
            .expect("ExtendArcsBy=Arc at the arc start");
        let y = 105.0_f64.sqrt();
        assert_pt_close(fas.centre, [y, -4.0, 0.0], 1e-9, "arc-mode start centre");
        assert_eq!(fas.ext_mode_a, EXT_MODE_ARC_START_ARC);
        let fstart = fillet_primitives_ext(arc, line_start, 1.0, 1e-7, EXTEND_ARCS_LINE)
            .expect("ExtendArcsBy=Line fillet at arc start must succeed");
        assert_pt_close(
            fstart.centre,
            [11.0, -4.0, 0.0],
            1e-9,
            "start-ext fillet centre",
        );
        assert_pt_close(fstart.ta3, [10.0, -4.0, 0.0], 1e-9, "start-ext fillet ta3");
        assert_pt_close(fstart.tb3, [11.0, -5.0, 0.0], 1e-9, "start-ext fillet tb3");
        assert_eq!(fstart.ext_mode_a, EXT_MODE_ARC_START_LINE);
        assert_pt_close(
            fstart.ext_anchor_a,
            [10.0, 0.0, 0.0],
            1e-12,
            "start-ext anchor",
        );
        assert_eq!(fstart.ext_mode_b, EXT_MODE_NONE);

        let cstart = chamfer_primitives_ext(arc, line_start, 1.0, 1.0, 1e-7, EXTEND_ARCS_LINE)
            .expect("ExtendArcsBy=Line chamfer at arc start must succeed");
        assert_pt_close(cstart.pa3, [10.0, -4.0, 0.0], 1e-9, "start-ext chamfer pa3");
        assert_pt_close(cstart.pb3, [11.0, -5.0, 0.0], 1e-9, "start-ext chamfer pb3");
        assert_eq!(cstart.ext_mode_a, EXT_MODE_ARC_START_LINE);
        assert_pt_close(
            cstart.ext_anchor_a,
            [10.0, 0.0, 0.0],
            1e-12,
            "start-ext chamfer anchor",
        );
        assert_eq!(cstart.ext_mode_b, EXT_MODE_NONE);
    }

    #[test]
    fn ffi_extend_arcs_by_line_safety_maybe_uninit_overlap_null_nonfinite_zero_writes() {
        let mut arc_data = [0.0_f64; 18];
        arc_data[3] = 10.0; // radius
        arc_data[7] = 1.0; // XAxis
        arc_data[11] = 1.0; // YAxis
        arc_data[15] = 1.0; // ZAxis
        arc_data[16] = 0.0; // start_angle
        arc_data[17] = std::f64::consts::FRAC_PI_2; // end_angle

        let mut line_data = [0.0_f64; 18];
        line_data[0] = -5.0;
        line_data[1] = 20.0;
        line_data[3] = -5.0;
        line_data[4] = 30.0;

        // 1. Fillet into MaybeUninit buffers
        let mut fout = MaybeUninit::<[f64; 22]>::uninit();
        let mut fmodes = MaybeUninit::<[u32; 2]>::uninit();
        let rc = unsafe {
            narwhal_pure_core_curve_fillet_primitives_ext_v1(
                PRIM_ARC,
                arc_data.as_ptr(),
                PRIM_LINE,
                line_data.as_ptr(),
                1.0,
                1e-7,
                EXTEND_ARCS_LINE,
                fout.as_mut_ptr().cast(),
                fmodes.as_mut_ptr().cast(),
            )
        };
        assert_eq!(rc, OK);
        let fv = unsafe { fout.assume_init() };
        let fm = unsafe { fmodes.assume_init() };
        assert_pt_close(
            [fv[0], fv[1], fv[2]],
            [-4.0, 11.0, 0.0],
            1e-9,
            "FFI fillet centre",
        );
        assert_eq!(fm, [EXT_MODE_ARC_END_LINE, EXT_MODE_NONE]);

        // 2. Chamfer into MaybeUninit buffers
        let mut cout = MaybeUninit::<[f64; 14]>::uninit();
        let mut cmodes = MaybeUninit::<[u32; 2]>::uninit();
        let rc_c = unsafe {
            narwhal_pure_core_curve_chamfer_primitives_ext_v1(
                PRIM_ARC,
                arc_data.as_ptr(),
                PRIM_LINE,
                line_data.as_ptr(),
                1.0,
                1.0,
                1e-7,
                EXTEND_ARCS_LINE,
                cout.as_mut_ptr().cast(),
                cmodes.as_mut_ptr().cast(),
            )
        };
        assert_eq!(rc_c, OK);
        let cv = unsafe { cout.assume_init() };
        let cm = unsafe { cmodes.assume_init() };
        assert_pt_close(
            [cv[0], cv[1], cv[2]],
            [-4.0, 10.0, 0.0],
            1e-9,
            "FFI chamfer pa3",
        );
        assert_pt_close(
            [cv[3], cv[4], cv[5]],
            [-5.0, 11.0, 0.0],
            1e-9,
            "FFI chamfer pb3",
        );
        assert_eq!(cm, [EXT_MODE_ARC_END_LINE, EXT_MODE_NONE]);

        // 3. Null pointers rejected
        let mut sentinel_f = [-999.0_f64; 22];
        let mut sentinel_m = [0xDEAD_BEEF_u32; 2];
        assert_eq!(
            unsafe {
                narwhal_pure_core_curve_fillet_primitives_ext_v1(
                    PRIM_ARC,
                    ptr::null(),
                    PRIM_LINE,
                    line_data.as_ptr(),
                    1.0,
                    1e-7,
                    EXTEND_ARCS_LINE,
                    sentinel_f.as_mut_ptr(),
                    sentinel_m.as_mut_ptr(),
                )
            },
            ERR_NULL
        );
        assert_eq!(sentinel_f, [-999.0_f64; 22]);
        assert_eq!(sentinel_m, [0xDEAD_BEEF_u32; 2]);

        // 4. Overlap between input and output rejected with zero writes
        let mut shared = [0.0_f64; 22];
        shared[..18].copy_from_slice(&arc_data);
        let before_shared = shared;
        assert_eq!(
            unsafe {
                narwhal_pure_core_curve_fillet_primitives_ext_v1(
                    PRIM_ARC,
                    shared.as_ptr(),
                    PRIM_LINE,
                    line_data.as_ptr(),
                    1.0,
                    1e-7,
                    EXTEND_ARCS_LINE,
                    shared.as_mut_ptr(),
                    sentinel_m.as_mut_ptr(),
                )
            },
            ERR_NULL
        );
        assert_eq!(shared, before_shared);
        assert_eq!(sentinel_m, [0xDEAD_BEEF_u32; 2]);

        // 5. Overlap between out and out_ext_modes rejected with zero writes
        assert_eq!(
            unsafe {
                narwhal_pure_core_curve_chamfer_primitives_ext_v1(
                    PRIM_ARC,
                    arc_data.as_ptr(),
                    PRIM_LINE,
                    line_data.as_ptr(),
                    1.0,
                    1.0,
                    1e-7,
                    EXTEND_ARCS_LINE,
                    sentinel_f.as_mut_ptr(),
                    sentinel_f.as_mut_ptr().cast(),
                )
            },
            ERR_NULL
        );
        assert_eq!(sentinel_f, [-999.0_f64; 22]);

        // 6. Non-finite inputs and ERR_DIST_TOO_LARGE perform zero writes
        let mut c_sentinel = [-777.0_f64; 14];
        let mut cm_sentinel = [0xCAFE_BABE_u32; 2];
        assert_eq!(
            unsafe {
                narwhal_pure_core_curve_fillet_primitives_ext_v1(
                    PRIM_ARC,
                    arc_data.as_ptr(),
                    PRIM_LINE,
                    line_data.as_ptr(),
                    f64::NAN,
                    1e-7,
                    EXTEND_ARCS_LINE,
                    sentinel_f.as_mut_ptr(),
                    sentinel_m.as_mut_ptr(),
                )
            },
            ERR_INPUT
        );
        assert_eq!(sentinel_f, [-999.0_f64; 22]);
        assert_eq!(sentinel_m, [0xDEAD_BEEF_u32; 2]);

        assert_eq!(
            unsafe {
                narwhal_pure_core_curve_chamfer_primitives_ext_v1(
                    PRIM_ARC,
                    arc_data.as_ptr(),
                    PRIM_LINE,
                    line_data.as_ptr(),
                    999.0,
                    1.0,
                    1e-7,
                    EXTEND_ARCS_LINE,
                    c_sentinel.as_mut_ptr(),
                    cm_sentinel.as_mut_ptr(),
                )
            },
            ERR_DIST_TOO_LARGE
        );
        assert_eq!(c_sentinel, [-777.0_f64; 14]);
        assert_eq!(cm_sentinel, [0xCAFE_BABE_u32; 2]);
    }
}
