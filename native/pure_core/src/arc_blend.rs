//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `ArcBlend`: the exact two-arc blend solver between two curve ends.
//!
//! MEASURED (the reference application's help page `commands/arcblend.htm`, read
//! 2026-12-19; the project spec sheet `specs/ArcBlend.md`): the command "creates a
//! blend curve consisting of two arcs between two curves with adjustable endpoints
//! and bulge"; `RadiusDifference` "makes it possible to draw an S-shaped blend where
//! the difference of the two radii is specified. If the difference is positive the
//! first radius will be bigger than second, and if negative the first radius will be
//! smaller"; typing zero "automatically pick[s] a ratio that makes the arc radii the
//! same when possible and as close to being the same as possible otherwise";
//! `AlternateSolution` "offers the longer solution when more than one arc fills the
//! requirements".
//!
//! OURS (the exact solver is NOT DOCUMENTED on that page; everything below is our
//! construction, also flagged in `command_core::arc_blend`):
//! - The blend is a chain C1 -> A1 -> A2 -> C2 of two circular arcs, tangent to the
//!   input curves at Q1/Q2 and tangent to each other at QM (G1 everywhere).
//! - The blend plane holds both end travel directions; the end frames must be
//!   coplanar (within `COPLANAR_TOL`) or the blend is refused by name.
//! - With the travel directions e1 (leaving curve 1) and e2 (arriving at curve 2),
//!   the total signed turn is `dtheta = angle(e1 -> e2)` in the plane. An arc chain
//!   turning phi1 then phi2 = dtheta - phi1 reaches Q2 exactly when
//!   `r1*(A+B) = (Q2 - Q1) + delta*B` for the unit end offsets A(phi1), B(phi1)
//!   below; the parallel component gives r1 (hence r2 = r1 - delta) and the
//!   perpendicular component is one scalar residual in phi1, scanned and refined by
//!   bisection. Every arc turns less than a half turn. This form stays well
//!   conditioned when the travel directions are nearly parallel (A ~ B there).
//! - phi1 and phi2 of the same sign give a C-shaped blend; opposite signs give the
//!   S-shaped blend (an inflection at QM) that `RadiusDifference` names. With
//!   parallel travel directions (dtheta = 0) only the S-shaped blend exists.
//! - Several valid solutions are ordered by total arc length: the default takes the
//!   shortest, `AlternateSolution` the longest -- our reading of "offers the longer
//!   solution when more than one arc fills the requirements". A solution whose two
//!   arcs lie on ONE circle (equal radii, C-shaped: the centers coincide) is a last
//!   resort, used only when no other solution exists.
//! - Equal radii with no exact root fall back to the closest achievable |r1 - r2|
//!   (the page's "as close to being the same as possible otherwise").
//! - The default tangent-point extent is `DEFAULT_EXTENT_FRACTION` of the shorter
//!   input curve's length from each blended end (the page documents no default).
//!
//! Output geometry is exact: every arc is a true circular arc (centre, radius, plane,
//! signed sweep); `command_core` turns one into a rational degree-2 NURBS arc. Never
//! a polygonal approximation.
// `!(a > b)` is deliberate: it also rejects NaN.
#![allow(clippy::neg_cmp_op_on_partial_ord, clippy::needless_range_loop)]

use crate::arclength::ArcLengthTable;
use crate::detmath::DetMath;
use crate::nearest::Nurbs;
use std::cmp::Ordering;

pub type P3 = [f64; 3];
type P2 = [f64; 2];

/// OURS default tangent-point extent: this fraction of the shorter input curve's
/// length from each blended end.
pub const DEFAULT_EXTENT_FRACTION: f64 = 0.25;

/// The two end frames must share a plane within this distance (the fillet solver's
/// plane tolerance is the project precedent).
pub const COPLANAR_TOL: f64 = 1e-7;

/// Radii at or below this are degenerate (OURS).
const MIN_RADIUS: f64 = 1e-9;
/// A turn this small (radians) makes an arc degenerate (OURS).
const MIN_TURN: f64 = 1e-7;
/// Equal-radii test: absolute plus relative slack (OURS).
const EQUAL_TOL: f64 = 1e-9;
/// Scan resolution over the turn domain (OURS).
const SCAN_STEPS: usize = 4096;
/// Bisection refinement iterations (OURS; the interval shrinks by 2^-64).
const BISECT_STEPS: usize = 64;
/// Two scan roots this close in phi are the same root (OURS).
const ROOT_DEDUPE: f64 = 1e-6;
/// Closure re-validation slack, relative to the radius (OURS).
const CLOSURE_TOL: f64 = 1e-7;
/// |A + B| at or below this makes the linear solve degenerate (OURS).
const MIN_OFFSET_SUM: f64 = 1e-12;

/// Why a blend was refused (messages are composed by `command_core`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlendError {
    /// An input point or direction is non-finite or has no length.
    BadInput,
    /// The travel directions are parallel AND the tangent points lie on one line
    /// through them: no blend plane exists.
    DegenerateEnds,
    /// The two end frames do not lie in one plane (within `COPLANAR_TOL`).
    NonCoplanar,
    /// No valid two-arc chain fits these ends and the radius condition.
    NoSolution,
}

/// One blended end of an input curve: the exact tangent point and the blend chain's
/// travel direction there (unit).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlendEnd {
    pub point: P3,
    pub travel: P3,
}

/// One exact circular arc of the blend. `xaxis` runs centre -> arc start and
/// `yaxis = sign(sweep) * (plane normal x xaxis)`, so
/// `curvex::arc_nurbs(center, xaxis, yaxis, radius, (0, |sweep|))` reproduces the
/// arc exactly as a rational degree-2 NURBS.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ArcGeom {
    pub center: P3,
    pub radius: f64,
    pub xaxis: P3,
    pub yaxis: P3,
    pub start: P3,
    pub end: P3,
    /// Signed sweep in radians, start -> end along the travel direction.
    pub sweep: f64,
}

/// One solved blend.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Solution {
    /// [arc 1 (Q1 -> QM), arc 2 (QM -> Q2)].
    pub arcs: [ArcGeom; 2],
    pub q1: P3,
    pub qm: P3,
    pub q2: P3,
    pub r1: f64,
    pub r2: f64,
    /// True: the arcs turn opposite ways (an inflection at QM) -- the S-shaped blend.
    pub s_shape: bool,
    /// True: |r1 - r2| is zero within `EQUAL_TOL`.
    pub equal_radii: bool,
    /// True: this is the longer of several valid solutions.
    pub longer: bool,
    /// How many valid solutions the scan found (at least 1).
    pub solutions: usize,
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: P3, b: P3) -> P3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn mul(a: P3, s: f64) -> P3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn norm(a: P3) -> f64 {
    dot(a, a).sqrt()
}
fn unit(a: P3) -> Option<P3> {
    let l = norm(a);
    (l.is_finite() && l > 0.0).then(|| [a[0] / l, a[1] / l, a[2] / l])
}
fn finite(p: P3) -> bool {
    p.iter().all(|v| v.is_finite())
}
fn cross2(a: P2, b: P2) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}
fn dot2(a: P2, b: P2) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

/// OURS: resolve one blended end -- the exact point, the curve's unit tangent there
/// and the curve parameter -- at arc length `extent` from the chosen end
/// (`at_start`: the curve's start end, else its end end). `None` when the curve
/// cannot be measured or the extent does not fit.
pub fn end_frame(curve: &Nurbs<'_>, at_start: bool, extent: f64) -> Option<(P3, P3, f64)> {
    let table = ArcLengthTable::new(curve)?;
    let total = table.total();
    if !(extent.is_finite() && extent >= 0.0 && extent <= total) || total <= 0.0 {
        return None;
    }
    let s = if at_start { extent } else { total - extent };
    let t = table.param_at(curve, s, 1e-12)?;
    let [p, d] = curve.point_and_tangent(t);
    let u = unit(d)?;
    Some((p, u, t))
}

/// The unit end-to-end offsets of the two arcs for a turn split (phi1, phi2), in
/// the plane's (e1, left-of-e1) basis: A for arc 1 (from Q1), B for arc 2 (from QM,
/// its travel already rotated by phi1). Each is `sign(phi) * (sin(phi) e +
/// (1 - cos(phi)) n)` -- the exact circular-arc end offset.
fn offsets(phi1: f64, dtheta: f64) -> (P2, P2) {
    let phi2 = dtheta - phi1;
    let (s1, c1) = (phi1.dsin(), phi1.dcos());
    let (s2, c2) = (phi2.dsin(), phi2.dcos());
    let g1 = phi1.signum();
    let g2 = phi2.signum();
    let a = [g1 * s1, g1 * (1.0 - c1)];
    // e2m = R(phi1) e1 = (cos, sin); n2m = R(phi1) n1 = (-sin, cos)
    let b = [
        g2 * (s2 * c1 - (1.0 - c2) * s1),
        g2 * (s2 * s1 + (1.0 - c2) * c1),
    ];
    (a, b)
}

/// The radii that close the chain for a given phi1 with NO radius condition (the
/// 2x2 system `r1*A + r2*B = w`), or `None` when the offsets are parallel. Used
/// only by the equal-radii "as close as possible" fallback.
fn radii_at(phi1: f64, dtheta: f64, w: P2) -> Option<(f64, f64)> {
    let (a, b) = offsets(phi1, dtheta);
    let det = cross2(a, b);
    if !(det.abs() > 1e-12) {
        return None;
    }
    let r1 = (w[0] * b[1] - w[1] * b[0]) / det;
    let r2 = (a[0] * w[1] - a[1] * w[0]) / det;
    (r1.is_finite() && r2.is_finite()).then_some((r1, r2))
}

/// Bisection on a scalar function with a sign-changing bracket.
fn bisect_f(a: f64, b: f64, mut f: impl FnMut(f64) -> Option<f64>) -> Option<f64> {
    let mut lo = a;
    let mut hi = b;
    let mut glo = f(lo)?;
    for _ in 0..BISECT_STEPS {
        let mid = 0.5 * (lo + hi);
        let gmid = f(mid)?;
        if gmid == 0.0 {
            return Some(mid);
        }
        if glo.signum() == gmid.signum() {
            lo = mid;
            glo = gmid;
        } else {
            hi = mid;
        }
        if (hi - lo).abs() < 1e-14 {
            break;
        }
    }
    Some(0.5 * (lo + hi))
}

/// Solve the two-arc blend between the two end frames.
///
/// `delta`: `RadiusDifference` (r1 - r2); `None` or exactly 0.0 is the page's
/// type-zero auto mode (equal radii when possible, else closest achievable).
/// `alternate`: take the longer solution when several are valid.
pub fn solve(
    e1: &BlendEnd,
    e2: &BlendEnd,
    delta: Option<f64>,
    alternate: bool,
) -> Result<Solution, BlendError> {
    if !finite(e1.point) || !finite(e2.point) {
        return Err(BlendError::BadInput);
    }
    let t1 = unit(e1.travel).ok_or(BlendError::BadInput)?;
    let t2 = unit(e2.travel).ok_or(BlendError::BadInput)?;
    let w3 = sub(e2.point, e1.point);
    // The blend plane holds both travel directions; when they are parallel it must
    // also hold the offset between the tangent points.
    let (xb, yb, n) = if norm(cross(t1, t2)) > 1e-9 {
        let n = unit(cross(t1, t2)).ok_or(BlendError::BadInput)?;
        let yb = cross(n, t1);
        if dot(w3, n).abs() > COPLANAR_TOL {
            return Err(BlendError::NonCoplanar);
        }
        (t1, yb, n)
    } else {
        let cw = cross(t1, w3);
        if norm(cw) <= 1e-9 {
            return Err(BlendError::DegenerateEnds);
        }
        let along = dot(w3, t1);
        let yb = unit(sub(w3, mul(t1, along))).ok_or(BlendError::BadInput)?;
        let n = cross(t1, yb);
        (t1, yb, n)
    };
    let w = [dot(w3, xb), dot(w3, yb)];
    let dtheta = dot(t2, yb).datan2(dot(t2, xb));
    let pi = std::f64::consts::PI;
    let lo = (-(pi - MIN_TURN)).max(dtheta - (pi - MIN_TURN));
    let hi = (pi - MIN_TURN).min(dtheta + (pi - MIN_TURN));
    if !(hi > lo) {
        return Err(BlendError::NoSolution);
    }
    let auto = delta.is_none_or(|d| d == 0.0);
    let target = delta.unwrap_or(0.0);
    // The closure at phi1: with r2 = r1 - target, the chain reaches Q2 exactly
    // when r1*(A+B) = w + target*B; the parallel part gives r1 and the
    // perpendicular part is the residual. `None`: this phi1 is unusable.
    let closure = |phi1: f64| -> Option<(f64, f64, f64)> {
        let phi2 = dtheta - phi1;
        if !(phi1.abs() > MIN_TURN && phi2.abs() > MIN_TURN) {
            return None;
        }
        let (a, b) = offsets(phi1, dtheta);
        let s = [a[0] + b[0], a[1] + b[1]];
        let ss = dot2(s, s);
        if !(ss > MIN_OFFSET_SUM * MIN_OFFSET_SUM) {
            return None;
        }
        let rhs = [w[0] + target * b[0], w[1] + target * b[1]];
        let r1 = dot2(rhs, s) / ss;
        let r2 = r1 - target;
        if !(r1.is_finite() && r2.is_finite() && r1 > MIN_RADIUS && r2 > MIN_RADIUS) {
            return None;
        }
        Some((r1, r2, cross2(rhs, s)))
    };
    let grid = (hi - lo) / (SCAN_STEPS as f64);
    // Phase 1: sample the closure over the turn domain.
    let mut samples: Vec<(f64, f64, f64, f64)> = Vec::new();
    let mut best: Option<(f64, f64, f64, f64)> = None;
    for i in 0..=SCAN_STEPS {
        let phi1 = lo + grid * (i as f64);
        let Some((r1, r2, res)) = closure(phi1) else {
            continue;
        };
        if auto {
            // Fallback tracking for the page's "as close to being the same as
            // possible otherwise": the closest |r1 - r2| over unconstrained phi1.
            if let Some((fr1, fr2)) = radii_at(phi1, dtheta, w) {
                if fr1 > MIN_RADIUS && fr2 > MIN_RADIUS {
                    let gap = (fr1 - fr2).abs();
                    if best.as_ref().is_none_or(|b| gap < b.3) {
                        best = Some((phi1, fr1, fr2, gap));
                    }
                }
            }
        }
        samples.push((phi1, r1, r2, res));
    }
    // Phase 2: a run of samples whose residual vanishes over an interval is a
    // continuous family of solutions (the symmetric corner's equal-radii blends
    // are one circle split at any point). Each family contributes its middle
    // sample as one representative root.
    const FAMILY_MIN_RUN: usize = 4;
    let family_tol = |s: &(f64, f64, f64, f64)| s.3.abs() <= 1e-9 * (1.0 + s.1.abs() + s.2.abs());
    let mut in_family = vec![false; samples.len()];
    let mut roots: Vec<(f64, f64, f64)> = Vec::new();
    let mut i = 0;
    while i < samples.len() {
        if !family_tol(&samples[i]) {
            i += 1;
            continue;
        }
        let mut j = i;
        while j + 1 < samples.len()
            && family_tol(&samples[j + 1])
            && samples[j + 1].0 - samples[j].0 < 4.0 * grid
        {
            j += 1;
        }
        if j - i + 1 >= FAMILY_MIN_RUN {
            for k in i..=j {
                in_family[k] = true;
            }
            let mid = samples[(i + j) / 2];
            roots.push((mid.0, mid.1, mid.2));
        }
        i = j + 1;
    }
    // Phase 3: isolated roots -- residual sign changes between consecutive
    // non-family samples with no family run between them, refined by bisection.
    let mut prev: Option<(f64, f64)> = None;
    let mut run_between = false;
    for (k, smp) in samples.iter().enumerate() {
        if in_family[k] {
            prev = None;
            run_between = true;
            continue;
        }
        if smp.3 == 0.0 {
            push_root(&mut roots, smp.0, &closure);
        } else if let Some((pp, pr)) = prev {
            if !run_between && pr.signum() != smp.3.signum() {
                if let Some(phi) = bisect_f(pp, smp.0, |p| closure(p).map(|c| c.2)) {
                    push_root(&mut roots, phi, &closure);
                }
            }
        }
        prev = Some((smp.0, smp.3));
        run_between = false;
    }
    if roots.is_empty() {
        if let Some((phi1, r1, r2, _)) = best {
            return build(e1, e2, t2, xb, yb, n, dtheta, phi1, r1, r2, false, 1);
        }
        return Err(BlendError::NoSolution);
    }
    // OURS: a two-arc solution whose centers coincide (one circle split in two) is
    // a last resort; prefer genuine two-arc solutions when any exist.
    let genuine: Vec<(f64, f64, f64)> = roots
        .iter()
        .copied()
        .filter(|r| {
            let phi2 = dtheta - r.0;
            let split_circle = (r.1 - r.2).abs() <= EQUAL_TOL * (1.0 + r.1.max(r.2))
                && r.0.signum() == phi2.signum();
            !split_circle
        })
        .collect();
    let mut pool = if genuine.is_empty() { roots } else { genuine };
    let total = |r: &(f64, f64, f64)| {
        let phi2 = dtheta - r.0;
        r.1 * r.0.abs() + r.2 * phi2.abs()
    };
    pool.sort_by(|a, b| total(a).partial_cmp(&total(b)).unwrap_or(Ordering::Equal));
    let idx = if alternate { pool.len() - 1 } else { 0 };
    let (phi1, r1, r2) = pool[idx];
    build(
        e1,
        e2,
        t2,
        xb,
        yb,
        n,
        dtheta,
        phi1,
        r1,
        r2,
        alternate && pool.len() > 1 && idx == pool.len() - 1,
        pool.len(),
    )
}

fn push_root(
    roots: &mut Vec<(f64, f64, f64)>,
    phi1: f64,
    closure: &impl Fn(f64) -> Option<(f64, f64, f64)>,
) {
    let Some((r1, r2, _)) = closure(phi1) else {
        return;
    };
    if !roots
        .iter()
        .any(|o| (o.0 - phi1).abs() < ROOT_DEDUPE && (o.1 - r1).abs() < 1e-9)
    {
        roots.push((phi1, r1, r2));
    }
}

/// Compose the 3D arc geometry for one solved (phi1, r1, r2), re-validating the
/// closure exactly (the tangency at QM is |QM - O1| = r1 and |QM - O2| = r2 with
/// the centres on the plane normals).
#[allow(clippy::too_many_arguments)]
fn build(
    e1: &BlendEnd,
    e2: &BlendEnd,
    t2: P3,
    xb: P3,
    yb: P3,
    n: P3,
    dtheta: f64,
    phi1: f64,
    r1: f64,
    r2: f64,
    longer: bool,
    solutions: usize,
) -> Result<Solution, BlendError> {
    let phi2 = dtheta - phi1;
    let g1 = phi1.signum();
    let g2 = phi2.signum();
    let n1 = yb;
    let n2 = cross(n, t2);
    let o1 = add(e1.point, mul(n1, r1 * g1));
    let o2 = add(e2.point, mul(n2, r2 * g2));
    let (a, _) = offsets(phi1, dtheta);
    let qm = add(e1.point, add(mul(xb, r1 * a[0]), mul(yb, r1 * a[1])));
    if (norm(sub(qm, o1)) - r1).abs() > CLOSURE_TOL * r1.max(1.0)
        || (norm(sub(e2.point, o2)) - r2).abs() > CLOSURE_TOL * r2.max(1.0)
        || (norm(sub(qm, o2)) - r2).abs() > CLOSURE_TOL * r2.max(1.0)
    {
        return Err(BlendError::NoSolution);
    }
    let xaxis1 = unit(sub(e1.point, o1)).ok_or(BlendError::BadInput)?;
    let yaxis1 = mul(cross(n, xaxis1), g1);
    let xaxis2 = unit(sub(qm, o2)).ok_or(BlendError::BadInput)?;
    let yaxis2 = mul(cross(n, xaxis2), g2);
    let equal_radii = (r1 - r2).abs() <= EQUAL_TOL * (1.0 + r1.max(r2));
    Ok(Solution {
        arcs: [
            ArcGeom {
                center: o1,
                radius: r1,
                xaxis: xaxis1,
                yaxis: yaxis1,
                start: e1.point,
                end: qm,
                sweep: phi1,
            },
            ArcGeom {
                center: o2,
                radius: r2,
                xaxis: xaxis2,
                yaxis: yaxis2,
                start: qm,
                end: e2.point,
                sweep: phi2,
            },
        ],
        q1: e1.point,
        qm,
        q2: e2.point,
        r1,
        r2,
        s_shape: g1 * g2 < 0.0,
        equal_radii,
        longer,
        solutions,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn end(point: P3, travel: P3) -> BlendEnd {
        BlendEnd { point, travel }
    }

    fn approx(a: f64, b: f64, tol: f64) -> bool {
        (a - b).abs() <= tol
    }

    fn near_p(a: P3, b: P3, tol: f64) -> bool {
        (0..3).all(|k| approx(a[k], b[k], tol))
    }

    /// The right-angle corner: curve 1 ends one unit before the origin travelling
    /// +x, curve 2 leaves the origin travelling +y.
    fn corner() -> (BlendEnd, BlendEnd) {
        (
            end([-1.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
            end([0.0, 1.0, 0.0], [0.0, 1.0, 0.0]),
        )
    }

    fn assert_chain(s: &Solution) {
        assert!(near_p(s.q1, s.arcs[0].start, 1e-12));
        assert!(near_p(s.arcs[0].end, s.qm, 1e-12));
        assert!(near_p(s.arcs[1].start, s.qm, 1e-12));
        assert!(near_p(s.arcs[1].end, s.q2, 1e-12));
        for a in s.arcs {
            assert!(approx(norm(sub(a.start, a.center)), a.radius, 1e-9));
            assert!(approx(norm(sub(a.end, a.center)), a.radius, 1e-9));
            assert!(a.radius > MIN_RADIUS);
            assert!(a.sweep.abs() < std::f64::consts::PI);
            // The plane frame is right-handed about the arc normal.
            assert!(approx(norm(cross(a.xaxis, a.yaxis)), 1.0, 1e-9));
        }
    }

    #[test]
    fn corner_equal_radii_is_a_g1_two_arc_chain() {
        let (e1, e2) = corner();
        let s = solve(&e1, &e2, None, false).expect("a corner blend exists");
        assert_chain(&s);
        assert!(near_p(s.q1, e1.point, 1e-12));
        assert!(near_p(s.q2, e2.point, 1e-12));
        assert!(approx(
            s.arcs[0].sweep + s.arcs[1].sweep,
            std::f64::consts::FRAC_PI_2,
            1e-9
        ));
        // Auto mode: equal radii when possible.
        assert!(s.equal_radii, "r1={} r2={}", s.r1, s.r2);
        assert!(approx(s.r1, s.r2, 1e-9));
        // The symmetric corner's equal-radii blends are one circle split anywhere;
        // the family collapses to the symmetric representative: equal half-turns.
        assert!(
            approx(s.arcs[0].sweep, s.arcs[1].sweep, 1e-6),
            "phi1={} phi2={}",
            s.arcs[0].sweep,
            s.arcs[1].sweep
        );
        // OURS: the symmetric split of the unit circle through both ends.
        assert!(approx(s.r1, 1.0, 1e-6), "r1={}", s.r1);
        assert_eq!(
            s.solutions, 1,
            "the family is one solution: {}",
            s.solutions
        );
    }

    /// A 60-degree corner in the xy-plane whose end offset is w = (3, 1) in the
    /// blend plane's (travel, left) basis.
    fn corner60() -> (BlendEnd, BlendEnd) {
        let d = 60.0_f64.to_radians();
        (
            end([-1.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
            end([2.0, 1.0, 0.0], [d.dcos(), d.dsin(), 0.0]),
        )
    }

    #[test]
    fn radius_difference_sign_convention() {
        // MEASURED: positive -> the first radius is bigger, negative -> smaller.
        let (e1, e2) = corner60();
        let s = solve(&e1, &e2, Some(0.5), false).expect("a blend exists");
        assert_chain(&s);
        assert!(approx(s.r1 - s.r2, 0.5, 1e-9), "r1={} r2={}", s.r1, s.r2);
        assert!(!s.equal_radii);
        let s = solve(&e1, &e2, Some(-0.5), false).expect("a blend exists");
        assert_chain(&s);
        assert!(approx(s.r2 - s.r1, 0.5, 1e-9), "r1={} r2={}", s.r1, s.r2);
        assert!(!s.equal_radii);
    }

    #[test]
    fn alternate_takes_the_longest_of_several_solutions() {
        // A 100-degree corner with a radius difference admits three blends; the
        // default takes the shortest, AlternateSolution the longest.
        let d = 100.0_f64.to_radians();
        let e1 = end([-1.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
        let e2 = end([0.0, 1.0, 0.0], [d.dcos(), d.dsin(), 0.0]);
        let short = solve(&e1, &e2, Some(0.5), false).expect("a blend exists");
        assert_chain(&short);
        assert!(approx(short.r1 - short.r2, 0.5, 1e-9));
        assert!(!short.longer, "the default is the shortest");
        assert!(short.solutions >= 2, "solutions={}", short.solutions);
        let long = solve(&e1, &e2, Some(0.5), true).expect("a blend exists");
        assert_chain(&long);
        assert!(approx(long.r1 - long.r2, 0.5, 1e-9));
        assert!(long.longer);
        let len = |s: &Solution| {
            s.arcs[0].radius * s.arcs[0].sweep.abs() + s.arcs[1].radius * s.arcs[1].sweep.abs()
        };
        assert!(
            len(&long) > len(&short) + 1e-3,
            "long={} short={}",
            len(&long),
            len(&short)
        );
    }

    #[test]
    fn parallel_offset_ends_give_an_s_blend() {
        // dtheta = 0 forces phi2 = -phi1: the S-shaped blend (inflection at QM).
        let e1 = end([0.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
        let e2 = end([2.0, 1.0, 0.0], [1.0, 0.0, 0.0]);
        let s = solve(&e1, &e2, None, false).expect("an S blend exists");
        assert_chain(&s);
        assert!(
            s.s_shape,
            "phi1={} phi2={}",
            s.arcs[0].sweep, s.arcs[1].sweep
        );
        assert!(approx(s.arcs[0].sweep + s.arcs[1].sweep, 0.0, 1e-9));
        assert!(s.equal_radii);
    }

    #[test]
    fn non_coplanar_ends_are_refused() {
        let e1 = end([0.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
        let e2 = end([1.0, 1.0, 1.0], [0.0, 1.0, 0.0]);
        assert_eq!(solve(&e1, &e2, None, false), Err(BlendError::NonCoplanar));
    }

    #[test]
    fn collinear_ends_are_refused() {
        let e1 = end([0.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
        let e2 = end([2.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
        assert_eq!(
            solve(&e1, &e2, None, false),
            Err(BlendError::DegenerateEnds)
        );
    }

    #[test]
    fn end_frame_measures_from_the_chosen_end() {
        // A line from (0,0,0) to (10,0,0): order 2, two control points.
        let cvs = [0.0, 0.0, 0.0, 1.0, 10.0, 0.0, 0.0, 1.0];
        let knots = [0.0, 10.0];
        let n = Nurbs::new(2, &knots, &cvs, false).unwrap();
        let (p, t, param) = end_frame(&n, false, 2.5).unwrap();
        assert!(near_p(p, [7.5, 0.0, 0.0], 1e-9));
        assert!(near_p(t, [1.0, 0.0, 0.0], 1e-12));
        assert!(approx(param, 7.5, 1e-9));
        let (p, _t, _param) = end_frame(&n, true, 2.5).unwrap();
        assert!(near_p(p, [2.5, 0.0, 0.0], 1e-9));
        // An extent beyond the curve is refused.
        assert!(end_frame(&n, false, 10.5).is_none());
    }
}
