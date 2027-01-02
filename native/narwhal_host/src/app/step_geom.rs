// SPDX-License-Identifier: GPL-3.0-or-later
//! The exact geometry of ArraySrf (#1523), Bounce (#1524), ContinueCurve (#1525) and
//! MoveCrv (#1526); the command flows are `step_cmds`.
//!
//! * ArraySrf: frames on the UNTRIMMED surface at an even grid of normalized parameters
//!   (OURS: an open direction with n > 1 includes both edges, i / (n - 1); n = 1 is the
//!   middle; a closed direction divides evenly, i / n). Each frame is the exact surface
//!   point, X along the exact U derivative and Z along the exact `Su x Sv` normal.
//! * Bounce: each hit is an exact solution of `S(u, v) = o + t d` (Newton from per-span
//!   seeds to 1e-12), inside the face's trims; the ray reflects about the exact normal.
//! * ContinueCurve: picked points become new CONTROL points after an end (degree kept,
//!   knots extended by the average span and re-clamped; OURS). Close (help: "closes the
//!   curve smoothly, creating a periodic curve") makes the continued curve's control
//!   polygon the uniform periodic curve of the same degree (OURS: the original span's
//!   knot spacing is not kept; a rational curve is refused by name).
//! * MoveCrv: one segment (or one segment end) of a polyline moves; its neighbours stretch.
use super::crv_along::reversed;
use super::dir::surface_derivs;
use crate::document::{Face, NurbsCurve, NurbsSurface};
use crate::tess::P3;
use narwhal_pure_core::nearest::Nurbs;

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: P3, b: P3) -> P3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn mul(a: P3, s: f64) -> P3 {
    [a[0] * s, a[1] * s, a[2] * s]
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
pub(super) fn len(a: P3) -> f64 {
    dot(a, a).sqrt()
}
pub(super) fn unit(a: P3) -> Option<P3> {
    let l = len(a);
    (l.is_finite() && l > 1e-12).then(|| mul(a, 1.0 / l))
}
/// `a` made perpendicular to the unit `z` and unit; `None` when nothing is left.
pub(super) fn unit_across(a: P3, z: P3) -> Option<P3> {
    unit(sub(a, mul(z, dot(a, z))))
}

/// The parameter domain of a surface direction (openNURBS knots).
pub(super) fn domain(s: &NurbsSurface, dir: usize) -> (f64, f64) {
    let k = &s.knots[dir];
    (k[s.order[dir] - 2], k[s.count[dir] - 1])
}

fn point(s: &NurbsSurface, u: f64, v: f64) -> Option<P3> {
    surface_derivs(s, u, v).map(|(p, _, _)| p)
}

/// Is the surface closed along `dir` (its two edges in that direction coincide)?
fn closed_along(s: &NurbsSurface, dir: usize) -> Option<bool> {
    let (a, b) = domain(s, dir);
    let (c, d) = domain(s, 1 - dir);
    let mut size = 0.0f64;
    let mut gap = 0.0f64;
    for k in 0..=4 {
        let w = c + (d - c) * k as f64 / 4.0;
        let (p, q) = if dir == 0 {
            (point(s, a, w)?, point(s, b, w)?)
        } else {
            (point(s, w, a)?, point(s, w, b)?)
        };
        size = size.max(len(p)).max(1.0);
        gap = gap.max(len(sub(p, q)));
    }
    Some(gap <= 1e-9 * size)
}

/// The normalized parameters of `n` copies along a direction (see the module doc).
pub(super) fn fractions(n: usize, closed: bool) -> Vec<f64> {
    match n {
        0 => Vec::new(),
        1 => vec![0.5],
        _ if closed => (0..n).map(|i| i as f64 / n as f64).collect(),
        _ => (0..n).map(|i| i as f64 / (n - 1) as f64).collect(),
    }
}

/// 5-point Gauss-Legendre nodes and weights on [-1, 1].
const GAUSS5: [(f64, f64); 5] = [
    (0.0, 0.568_888_888_888_888_9),
    (-0.538_469_310_105_683_1, 0.478_628_670_499_366_5),
    (0.538_469_310_105_683_1, 0.478_628_670_499_366_5),
    (-0.906_179_845_938_664, 0.236_926_885_056_189_1),
    (0.906_179_845_938_664, 0.236_926_885_056_189_1),
];

/// Speed of the isocurve along `dir` through the other parameter `fixed`, at `t`.
fn iso_speed(s: &NurbsSurface, dir: usize, fixed: f64, t: f64) -> Option<f64> {
    let (u, v) = if dir == 0 { (t, fixed) } else { (fixed, t) };
    let (_, du, dv) = surface_derivs(s, u, v)?;
    Some(len(if dir == 0 { du } else { dv }))
}

/// Arc length of that isocurve over `[a, b]` (Gauss on a part of one piece).
fn iso_len(s: &NurbsSurface, dir: usize, fixed: f64, a: f64, b: f64) -> Option<f64> {
    let (m, h) = ((a + b) / 2.0, (b - a) / 2.0);
    let mut sum = 0.0;
    for (x, w) in GAUSS5 {
        sum += w * iso_speed(s, dir, fixed, m + h * x)?;
    }
    Some(sum * h)
}

/// Mode=Isocurve: the parameters dividing the length of the isocurve along `dir`
/// (through `fixed`) at the length fractions `fr`. OURS: 32 Gauss pieces per knot span,
/// each fraction solved by bisection to 1e-13 of the domain (placement only: the copies
/// stay the exact objects, rigidly moved).
fn iso_params(s: &NurbsSurface, dir: usize, fixed: f64, fr: &[f64]) -> Option<Vec<f64>> {
    let b = breaks(s, dir);
    let mut cuts = Vec::new();
    for w in b.windows(2) {
        for k in 0..32 {
            cuts.push(w[0] + (w[1] - w[0]) * k as f64 / 32.0);
        }
    }
    cuts.push(*b.last()?);
    let mut cum = vec![0.0];
    for w in cuts.windows(2) {
        cum.push(cum[cum.len() - 1] + iso_len(s, dir, fixed, w[0], w[1])?);
    }
    let total = *cum.last()?;
    if !(total.is_finite() && total > 0.0) {
        return None;
    }
    fr.iter()
        .map(|f| {
            let target = f * total;
            let k = (0..cuts.len() - 1)
                .find(|&k| cum[k + 1] >= target)
                .unwrap_or(cuts.len() - 2);
            let (mut lo, mut hi) = (cuts[k], cuts[k + 1]);
            let span = (cuts[cuts.len() - 1] - cuts[0]).abs();
            while hi - lo > 1e-13 * span.max(1e-300) {
                let mid = (lo + hi) / 2.0;
                if cum[k] + iso_len(s, dir, fixed, cuts[k], mid)? < target {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            Some((lo + hi) / 2.0)
        })
        .collect()
}

/// ArraySrf's target frames `[origin, x, y, z]`, U-major; a degenerate one is refused.
/// `isocurve` (Mode=Isocurve, help: "dividing the length of the isocurves"): the v
/// parameters divide the length of the v isocurve through the middle of u, then each
/// row's u parameters divide the length of its u isocurve (OURS: which isocurves).
pub(super) fn array_frames(
    s: &NurbsSurface,
    nu: usize,
    nv: usize,
    isocurve: bool,
) -> Result<Vec<[P3; 4]>, String> {
    let bad = || "the surface has invalid data".to_string();
    let (u0, u1) = domain(s, 0);
    let (v0, v1) = domain(s, 1);
    let fu = fractions(nu, closed_along(s, 0).ok_or_else(bad)?);
    let fv = fractions(nv, closed_along(s, 1).ok_or_else(bad)?);
    // params[i][j] = (u, v) of copy (i, j).
    let mut params = vec![vec![(0.0, 0.0); fv.len()]; fu.len()];
    if isocurve {
        let vs = iso_params(s, 1, (u0 + u1) / 2.0, &fv).ok_or_else(bad)?;
        for (j, v) in vs.iter().enumerate() {
            let us = iso_params(s, 0, *v, &fu).ok_or_else(bad)?;
            for (i, u) in us.iter().enumerate() {
                params[i][j] = (*u, *v);
            }
        }
    } else {
        for (i, a) in fu.iter().enumerate() {
            for (j, b) in fv.iter().enumerate() {
                params[i][j] = (u0 + (u1 - u0) * a, v0 + (v1 - v0) * b);
            }
        }
    }
    let mut out = Vec::with_capacity(fu.len() * fv.len());
    for (i, a) in fu.iter().enumerate() {
        for (j, b) in fv.iter().enumerate() {
            let (u, v) = params[i][j];
            let (p, du, dv) = surface_derivs(s, u, v).ok_or_else(bad)?;
            let z = unit(cross(du, dv));
            let x = z.and_then(|z| unit_across(du, z).map(|x| (x, z)));
            let Some((x, z)) = x else {
                return Err(format!(
                    "the surface has no normal at u {a}, v {b} (normalized) -- nothing changed"
                ));
            };
            out.push([p, x, cross(z, x), z]);
        }
    }
    Ok(out)
}

/// The row-major rigid transform carrying frame `s` onto frame `t` (both `[o, x, y, z]`).
pub(super) fn frame_map(s: &[P3; 4], t: &[P3; 4]) -> [f64; 16] {
    let mut m = [0.0; 16];
    for r in 0..3 {
        for c in 0..3 {
            m[4 * r + c] = (1..4).map(|i| t[i][r] * s[i][c]).sum();
        }
    }
    for r in 0..3 {
        let rs: f64 = (0..3).map(|c| m[4 * r + c] * s[0][c]).sum();
        m[4 * r + 3] = t[0][r] - rs;
    }
    m[15] = 1.0;
    m
}

/// Even-odd test of `(u, v)` against the face's parameter-space trims (none: inside).
fn inside_trims(face: &Face, at: [f64; 2]) -> bool {
    if face.uv_loops.is_empty() {
        return true;
    }
    let mut crossings = 0;
    for ring in &face.uv_loops {
        let mut line: Vec<P3> = Vec::new();
        for c in ring {
            let Some(n) = Nurbs::new(c.order, &c.knots, &c.cvs, c.rational) else {
                return true;
            };
            let (lo, hi) = n.domain();
            let parts = 16 * (c.cvs.len() / 4).max(1);
            line.extend((0..parts).map(|i| n.point(lo + (hi - lo) * i as f64 / parts as f64)));
        }
        for (k, p) in line.iter().enumerate() {
            let q = line[(k + 1) % line.len()];
            if (p[1] > at[1]) != (q[1] > at[1]) {
                let s = (at[1] - p[1]) / (q[1] - p[1]);
                crossings += usize::from(p[0] + s * (q[0] - p[0]) > at[0]);
            }
        }
    }
    crossings % 2 == 1
}

/// The distinct knots of a direction inside its domain (span boundaries).
fn breaks(s: &NurbsSurface, dir: usize) -> Vec<f64> {
    let (a, b) = domain(s, dir);
    let mut k: Vec<f64> = s.knots[dir]
        .iter()
        .copied()
        .filter(|&t| t >= a && t <= b)
        .collect();
    k.dedup();
    k
}

/// Solves `[c0 c1 c2] x = r` (columns) by Cramer's rule.
fn solve3(c: [P3; 3], r: P3) -> Option<P3> {
    let det = dot(c[0], cross(c[1], c[2]));
    if !det.is_finite() || det.abs() <= 1e-300 {
        return None;
    }
    Some([
        dot(r, cross(c[1], c[2])) / det,
        dot(c[0], cross(r, c[2])) / det,
        dot(c[0], cross(c[1], r)) / det,
    ])
}

/// One ray hit on a face: its ray parameter, point and unit normal.
#[derive(Clone, Copy, Debug)]
pub(super) struct Hit {
    pub t: f64,
    pub point: P3,
    pub normal: P3,
}

/// The nearest exact hit of the ray `o + t d` (`d` unit) with `face` for `t > t_min`.
pub(super) fn ray_hit(face: &Face, o: P3, d: P3, t_min: f64) -> Option<Hit> {
    let s = &face.surface;
    let (u0, u1) = domain(s, 0);
    let (v0, v1) = domain(s, 1);
    let (eu, ev) = ((u1 - u0) * 1e-10, (v1 - v0) * 1e-10);
    let (bu, bv) = (breaks(s, 0), breaks(s, 1));
    let mut best: Option<Hit> = None;
    for wu in bu.windows(2) {
        for wv in bv.windows(2) {
            for i in 0..4 {
                for j in 0..4 {
                    let mut u = wu[0] + (wu[1] - wu[0]) * (i as f64 + 0.5) / 4.0;
                    let mut v = wv[0] + (wv[1] - wv[0]) * (j as f64 + 0.5) / 4.0;
                    let Some(p) = point(s, u, v) else { continue };
                    let mut t = dot(sub(p, o), d);
                    let mut found = None;
                    for _ in 0..40 {
                        let Some((p, su, sv)) = surface_derivs(s, u, v) else {
                            break;
                        };
                        let f = sub(p, add(o, mul(d, t)));
                        let scale = 1.0 + len(p);
                        if len(f) <= 1e-12 * scale {
                            found = Some((p, su, sv));
                            break;
                        }
                        let Some(x) = solve3([su, sv, mul(d, -1.0)], mul(f, -1.0)) else {
                            break;
                        };
                        u = (u + x[0]).clamp(u0, u1);
                        v = (v + x[1]).clamp(v0, v1);
                        t += x[2];
                    }
                    let Some((p, su, sv)) = found else { continue };
                    if t <= t_min || u < u0 - eu || u > u1 + eu || v < v0 - ev || v > v1 + ev {
                        continue;
                    }
                    if !inside_trims(face, [u, v]) {
                        continue;
                    }
                    let Some(n) = unit(cross(su, sv)) else {
                        continue;
                    };
                    if best.is_none_or(|b| t < b.t) {
                        best = Some(Hit {
                            t,
                            point: p,
                            normal: n,
                        });
                    }
                }
            }
        }
    }
    best
}

/// The mirror reflection of the unit `d` about the unit normal `n`.
pub(super) fn reflect(d: P3, n: P3) -> P3 {
    sub(d, mul(n, 2.0 * dot(d, n)))
}

/// Bounce's path: the start, then each exact hit until the ray leaves or `reflections`
/// hits are made (the first hit counts as a reflection). `arrow` > 0 adds a final point
/// that far along the outgoing ray. `None` when the ray hits nothing.
pub(super) fn bounce_path(
    faces: &[&Face],
    start: P3,
    dir: P3,
    reflections: usize,
    arrow: f64,
) -> Option<Vec<P3>> {
    let size = faces
        .iter()
        .flat_map(|f| f.surface.cvs.chunks_exact(4))
        .map(|h| len([h[0] / h[3], h[1] / h[3], h[2] / h[3]]))
        .fold(len(start), f64::max)
        .max(1.0);
    bounce_path_with(
        start,
        dir,
        reflections,
        arrow,
        1e-9 * size,
        |o, d, t_min| {
            faces
                .iter()
                .filter_map(|f| ray_hit(f, o, d, t_min))
                .min_by(|a, b| a.t.total_cmp(&b.t))
        },
    )
}

/// The reflected path with any reflector: `hit(o, d, t_min)` is the nearest hit of the ray
/// `o + t d` (`d` unit) for `t > t_min`.
pub(super) fn bounce_path_with(
    start: P3,
    dir: P3,
    reflections: usize,
    arrow: f64,
    t_min: f64,
    mut hit: impl FnMut(P3, P3, f64) -> Option<Hit>,
) -> Option<Vec<P3>> {
    let mut d = unit(dir)?;
    let mut o = start;
    let mut path = vec![start];
    for _ in 0..reflections {
        let Some(h) = hit(o, d, t_min) else { break };
        path.push(h.point);
        d = reflect(d, h.normal);
        o = h.point;
    }
    if path.len() < 2 {
        return None;
    }
    if arrow > 0.0 {
        path.push(add(o, mul(d, arrow)));
    }
    Some(path)
}

fn cv_points(c: &NurbsCurve) -> Vec<P3> {
    c.cvs
        .chunks_exact(4)
        .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
        .collect()
}

/// Is the curve closed (its ends coincide)?
pub(super) fn is_closed(c: &NurbsCurve) -> bool {
    match Nurbs::new(c.order, &c.knots, &c.cvs, c.rational) {
        Some(n) => {
            let (a, b) = n.domain();
            let (p, q) = (n.point(a), n.point(b));
            len(sub(p, q)) <= 1e-9 * len(p).max(1.0)
        }
        None => false,
    }
}

/// The curve continued past its end (or before its start) by `points` as new control
/// points (see the module doc). The direction of the curve is kept.
pub(super) fn continue_curve(c: &NurbsCurve, at_start: bool, points: &[P3]) -> NurbsCurve {
    if points.is_empty() {
        return c.clone();
    }
    let base = if at_start { reversed(c) } else { c.clone() };
    let p = base.order - 1;
    let mut knots = base.knots.clone();
    let end = *knots.last().expect("knots");
    let first = knots[p - 1];
    let spans = {
        let mut k: Vec<f64> = knots[p - 1..knots.len() - (p - 1)].to_vec();
        k.dedup();
        k.len().saturating_sub(1).max(1)
    };
    let h = (end - first) / spans as f64;
    knots.truncate(knots.len() - (p - 1));
    for j in 1..=points.len() {
        knots.push(end + h * j as f64);
    }
    let last = *knots.last().expect("knots");
    knots.extend(std::iter::repeat_n(last, p - 1));
    let mut cvs = base.cvs.clone();
    for q in points {
        cvs.extend_from_slice(&[q[0], q[1], q[2], 1.0]);
    }
    let out = NurbsCurve {
        order: base.order,
        knots,
        cvs,
        rational: base.rational,
    };
    if at_start {
        reversed(&out)
    } else {
        out
    }
}

/// ContinueInterpCrv (#1899): the curve continued past its end (or before its start)
/// by an exact cubic interpolant through the end and `points` (pure_core
/// `solve_open_tangents`, chord knots as InterpCrv's default), its start derivative along
/// the curve's end tangent, joined to the curve at a full-multiplicity knot: the old part
/// is unchanged, the joint is tangent (G1), the result one NURBS curve through every
/// picked point. OURS: the new part's domain has the old curve's domain length.
/// Rational curves, degrees other than 3 and unclamped ends are refused by name.
pub(super) fn continue_interp(
    c: &NurbsCurve,
    at_start: bool,
    points: &[P3],
    end_tangent: Option<P3>,
) -> Result<NurbsCurve, String> {
    use narwhal_pure_core::interpolate as ip;
    let mut base = if at_start { reversed(c) } else { c.clone() };
    // Unit weights everywhere are a non-rational curve stored as rational.
    if base.rational && base.cvs.chunks_exact(4).all(|h| h[3] == 1.0) {
        base.rational = false;
    }
    let p = base.order - 1;
    // MEASURED (help ContinueInterpCrv): "works best with curves that were drawn with the
    // InterpCrv command" -- others are allowed. OURS: an exact continuation needs an odd
    // degree (the interpolation is odd-degree, as InterpCrv's) or degree 1 (straight
    // segments through the points); an even degree is refused by name.
    if p != 1 && p % 2 == 0 {
        return Err(format!(
            "continuing a degree {p} curve is not implemented yet (an exact interpolated continuation needs degree 1 or an odd degree{})",
            if base.rational { "; this one is rational" } else { "" }
        ));
    }
    let k = &base.knots;
    let b = k[k.len() - 1];
    if k[k.len() - p..].iter().any(|&t| t != b) || k[..p].iter().any(|&t| t != k[0]) {
        return Err(
            "the curve's ends are not clamped; continuing it is not implemented yet".into(),
        );
    }
    // A rational curve is the same curve with every homogeneous point scaled alike: make
    // the end weight 1 so the appended non-rational part meets it exactly (the joint knot
    // has full multiplicity, so the old part is untouched).
    let wend = base.cvs[base.cvs.len() - 1];
    if base.rational {
        if !(wend > 0.0 && wend.is_finite()) {
            return Err("the curve has an invalid end weight".into());
        }
        for v in base.cvs.iter_mut() {
            *v /= wend;
        }
    }
    let cv: Vec<P3> = base
        .cvs
        .chunks_exact(4)
        .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
        .collect();
    let (end, before) = (cv[cv.len() - 1], cv[cv.len() - 2]);
    let t = sub(end, before);
    if len(t) == 0.0 {
        return Err("the curve has no tangent at that end".into());
    }
    let mut pts = vec![end];
    pts.extend_from_slice(points);
    let mut knots = base.knots.clone();
    let mut cvs = base.cvs.clone();
    let last = b;
    if p == 1 {
        if end_tangent.is_some() {
            return Err("EndTangent needs a curve of degree 3 or more".into());
        }
        // Degree 1: the straight segments through the points are the exact interpolant.
        for (i, q) in points.iter().enumerate() {
            knots.push(last + (i + 1) as f64);
            cvs.extend_from_slice(&[q[0], q[1], q[2], 1.0]);
        }
    } else {
        let (mut ctrl, full, got) = ip::solve_open_tangents(&pts, p, 1, Some(t), end_tangent)
            .map_err(|e| format!("the points cannot be interpolated (code {e})"))?;
        let mut inner: Vec<f64> = full[got + 1..full.len() - got - 1].to_vec();
        // Too few points for degree p: one Bezier segment of lower degree, raised exactly.
        let mut d = got;
        while d < p {
            let mut q = vec![ctrl[0]];
            for i in 1..=d {
                let a = i as f64 / (d + 1) as f64;
                q.push([0, 1, 2].map(|j| a * ctrl[i - 1][j] + (1.0 - a) * ctrl[i][j]));
            }
            q.push(ctrl[d]);
            ctrl = q;
            d += 1;
        }
        let (s0, s1) = (full[0], full[full.len() - 1]);
        // OURS: the new part's parameter length is the old domain's (as before).
        let scale = (b - k[p - 1]) / (s1 - s0);
        inner.extend(std::iter::repeat_n(s1, p));
        knots.extend(inner.iter().map(|&s| b + (s - s0) * scale));
        for q in &ctrl[1..] {
            cvs.extend_from_slice(&[q[0], q[1], q[2], 1.0]);
        }
    }
    let out = NurbsCurve {
        order: p + 1,
        knots,
        cvs,
        rational: base.rational,
    };
    Ok(if at_start { reversed(&out) } else { out })
}

/// ContinueInterpCrv Close (MEASURED help ContinueCurve: "Closes the curve smoothly,
/// creating a periodic curve"): the periodic degree-3 interpolant through the old curve's
/// knot points (points ON the old curve, including both ends) and the picked points.
/// OURS: the old span is re-fitted through those points, not kept. Only a
/// non-rational degree-3 curve; others are refused by name.
pub(super) fn close_interp(
    c: &NurbsCurve,
    at_start: bool,
    points: &[P3],
) -> Result<NurbsCurve, String> {
    let base = if at_start { reversed(c) } else { c.clone() };
    let rational = base.rational && base.cvs.chunks_exact(4).any(|h| h[3] != 1.0);
    if rational || base.order != 4 {
        return Err(format!(
            "Close on a curve that is not a non-rational degree 3 curve is not implemented yet (this one: degree {}{})",
            base.order - 1,
            if rational { ", rational" } else { "" }
        ));
    }
    let n = narwhal_pure_core::nearest::Nurbs::new(base.order, &base.knots, &base.cvs, false)
        .ok_or("the curve has invalid data")?;
    let mut ks: Vec<f64> = base.knots.clone();
    ks.dedup();
    let mut pts: Vec<P3> = ks.iter().map(|&u| n.point(u)).collect();
    pts.extend_from_slice(points);
    pts.push(pts[0]);
    super::curve_cmds::interpolated_curve(&pts, 3, 1, true)
}

/// ContinueCurve Close: the periodic curve of `c`'s control points, same degree.
pub(super) fn close_smoothly(c: &NurbsCurve) -> Result<NurbsCurve, String> {
    if c.rational {
        return Err("closing a rational curve smoothly is not implemented yet".into());
    }
    let pts: Vec<P3> = c.cvs.chunks_exact(4).map(|h| [h[0], h[1], h[2]]).collect();
    super::curve_cmds::periodic_curve(&pts, c.order as i64 - 1)
}

/// Distance from `q` to the segment `a b`.
fn seg_dist(q: P3, a: P3, b: P3) -> f64 {
    let ab = sub(b, a);
    let l2 = dot(ab, ab);
    let s = if l2 > 0.0 {
        (dot(sub(q, a), ab) / l2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    len(sub(q, add(a, mul(ab, s))))
}

/// MoveCrv: the polyline with the segment nearest `from` (End: only its vertex nearest
/// `from`) moved by `delta`; a closed polyline stays closed.
pub(super) fn move_segment(
    c: &NurbsCurve,
    from: P3,
    delta: P3,
    end_only: bool,
) -> Result<NurbsCurve, String> {
    if c.order != 2 {
        return Err(
            "only polylines are moved yet -- curved segments are not implemented yet".into(),
        );
    }
    let pts = cv_points(c);
    if pts.len() < 2 {
        return Err("the curve has no segment".into());
    }
    let n = pts.len();
    let closed = len(sub(pts[0], pts[n - 1])) <= 1e-12 * len(pts[0]).max(1.0);
    let k = (0..n - 1)
        .min_by(|&i, &j| {
            seg_dist(from, pts[i], pts[i + 1]).total_cmp(&seg_dist(from, pts[j], pts[j + 1]))
        })
        .expect("a segment");
    let mut moved = vec![k, k + 1];
    if end_only {
        let near = if len(sub(from, pts[k])) <= len(sub(from, pts[k + 1])) {
            k
        } else {
            k + 1
        };
        moved = vec![near];
    }
    if closed {
        for i in moved.clone() {
            if i == 0 {
                moved.push(n - 1);
            } else if i == n - 1 {
                moved.push(0);
            }
        }
    }
    let mut out = c.clone();
    for i in moved {
        let w = out.cvs[4 * i + 3];
        for a in 0..3 {
            out.cvs[4 * i + a] = (pts[i][a] + delta[a]) * w;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::NurbsSurface;

    /// The bilinear plane z = `z` over [0, a] x [0, b], parameters 0..1.
    fn plane(z: f64, a: f64, b: f64) -> Face {
        let cvs = [[0.0, 0.0], [0.0, b], [a, 0.0], [a, b]]
            .iter()
            .flat_map(|p| [p[0], p[1], z, 1.0])
            .collect();
        Face {
            surface: NurbsSurface {
                order: [2, 2],
                count: [2, 2],
                knots: [vec![0.0, 1.0], vec![0.0, 1.0]],
                cvs,
                rational: false,
            },
            planar: true,
            outer_loop: Vec::new(),
            inner_loops: Vec::new(),
            uv_loops: Vec::new(),
        }
    }

    /// The exact rational cylinder of radius `r`, height `h` about Z (U around, V up).
    fn cylinder(r: f64, h: f64) -> Face {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let ring = [
            (1.0, 0.0, 1.0),
            (1.0, 1.0, w),
            (0.0, 1.0, 1.0),
            (-1.0, 1.0, w),
            (-1.0, 0.0, 1.0),
            (-1.0, -1.0, w),
            (0.0, -1.0, 1.0),
            (1.0, -1.0, w),
            (1.0, 0.0, 1.0),
        ];
        let mut cvs = Vec::new();
        for (x, y, wt) in ring {
            for z in [0.0, h] {
                cvs.extend_from_slice(&[x * r * wt, y * r * wt, z * wt, wt]);
            }
        }
        let q = std::f64::consts::FRAC_PI_2;
        Face {
            surface: NurbsSurface {
                order: [3, 2],
                count: [9, 2],
                knots: [
                    vec![
                        0.0,
                        0.0,
                        q,
                        q,
                        2.0 * q,
                        2.0 * q,
                        3.0 * q,
                        3.0 * q,
                        4.0 * q,
                        4.0 * q,
                    ],
                    vec![0.0, h],
                ],
                cvs,
                rational: true,
            },
            planar: false,
            outer_loop: Vec::new(),
            inner_loops: Vec::new(),
            uv_loops: Vec::new(),
        }
    }

    fn near(a: P3, b: P3, tol: f64) {
        assert!(len(sub(a, b)) <= tol, "{a:?} vs {b:?}");
    }

    #[test]
    fn array_frames_cover_an_open_plane_edge_to_edge() {
        let f = array_frames(&plane(2.0, 4.0, 6.0).surface, 3, 2, false).unwrap();
        let origins: Vec<P3> = f.iter().map(|fr| fr[0]).collect();
        let want = [
            [0.0, 0.0, 2.0],
            [0.0, 6.0, 2.0],
            [2.0, 0.0, 2.0],
            [2.0, 6.0, 2.0],
            [4.0, 0.0, 2.0],
            [4.0, 6.0, 2.0],
        ];
        for (o, w) in origins.iter().zip(want) {
            near(*o, w, 1e-12);
        }
        near(f[0][1], [1.0, 0.0, 0.0], 1e-12);
        near(f[0][3], [0.0, 0.0, 1.0], 1e-12);
    }

    /// A closed U: 4 copies at quarter turns, none doubled at the seam; the normal is the
    /// exact radial direction.
    #[test]
    fn array_frames_divide_a_closed_cylinder_evenly() {
        let f = array_frames(&cylinder(3.0, 2.0).surface, 4, 1, false).unwrap();
        assert_eq!(f.len(), 4);
        let q = std::f64::consts::FRAC_PI_2;
        for (k, fr) in f.iter().enumerate() {
            let a = q * k as f64;
            near(fr[0], [3.0 * a.cos(), 3.0 * a.sin(), 1.0], 1e-12);
            let n = fr[3];
            assert!(
                (dot(n, [a.cos(), a.sin(), 0.0]).abs() - 1.0).abs() <= 1e-12,
                "{n:?}"
            );
        }
    }

    /// Mode=Isocurve divides LENGTH, not parameter: on x = 4u + 6u^2 (a degree-2 plane
    /// parametrized unevenly) UV puts the middle copy at x 3.5, Isocurve at x 5; on a
    /// closed cylinder 3 copies are exactly 120 degrees apart.
    #[test]
    fn isocurve_mode_divides_the_isocurve_length() {
        let cvs = [
            [0.0, 0.0],
            [0.0, 6.0],
            [2.0, 0.0],
            [2.0, 6.0],
            [10.0, 0.0],
            [10.0, 6.0],
        ]
        .iter()
        .flat_map(|p| [p[0], p[1], 0.0, 1.0])
        .collect();
        let s = NurbsSurface {
            order: [3, 2],
            count: [3, 2],
            knots: [vec![0.0, 0.0, 1.0, 1.0], vec![0.0, 1.0]],
            cvs,
            rational: false,
        };
        let uv = array_frames(&s, 3, 1, false).unwrap();
        near(uv[1][0], [3.5, 3.0, 0.0], 1e-12);
        let iso = array_frames(&s, 3, 1, true).unwrap();
        for (f, x) in iso.iter().zip([0.0, 5.0, 10.0]) {
            near(f[0], [x, 3.0, 0.0], 1e-9);
        }
        let c = array_frames(&cylinder(3.0, 2.0).surface, 3, 1, true).unwrap();
        for (k, fr) in c.iter().enumerate() {
            let a = std::f64::consts::TAU / 3.0 * k as f64;
            near(fr[0], [3.0 * a.cos(), 3.0 * a.sin(), 1.0], 1e-9);
        }
    }

    #[test]
    fn a_ray_reflects_between_two_planes() {
        let (lo, hi) = (plane(0.0, 10.0, 10.0), plane(4.0, 10.0, 10.0));
        let d = [1.0, 0.0, -1.0];
        let path = bounce_path(&[&lo, &hi], [1.0, 5.0, 2.0], d, 3, 0.0).unwrap();
        let want = [
            [1.0, 5.0, 2.0],
            [3.0, 5.0, 0.0],
            [7.0, 5.0, 4.0],
            [10.0 + 1.0, 5.0, 0.0],
        ];
        assert_eq!(
            path.len(),
            3,
            "the third hit is off the 10 x 10 planes: {path:?}"
        );
        for (p, w) in path.iter().zip(want) {
            near(*p, w, 1e-12);
        }
        let path = bounce_path(&[&lo, &hi], [1.0, 5.0, 2.0], d, 1, 2.0).unwrap();
        let s = std::f64::consts::SQRT_2;
        near(path[2], [3.0 + s, 5.0, s], 1e-12);
        assert!(bounce_path(&[&lo], [1.0, 5.0, 2.0], [0.0, 0.0, 1.0], 3, 0.0).is_none());
    }

    /// Trims count: a ray outside the trimmed square passes through; one inside hits.
    #[test]
    fn a_ray_outside_the_trims_misses() {
        let mut f = plane(0.0, 10.0, 10.0);
        let sq = [
            [0.4, 0.4, 0.0],
            [0.6, 0.4, 0.0],
            [0.6, 0.6, 0.0],
            [0.4, 0.6, 0.0],
            [0.4, 0.4, 0.0],
        ];
        f.uv_loops = vec![vec![crate::geom::polyline(&sq)]];
        assert!(ray_hit(&f, [1.0, 1.0, 5.0], [0.0, 0.0, -1.0], 1e-9).is_none());
        let h = ray_hit(&f, [5.0, 5.0, 5.0], [0.0, 0.0, -1.0], 1e-9).unwrap();
        near(h.point, [5.0, 5.0, 0.0], 1e-12);
    }

    /// A ray along X inside the cylinder hits it exactly at radius 3 and comes straight back.
    #[test]
    fn a_ray_hits_a_cylinder_exactly() {
        let c = cylinder(3.0, 2.0);
        let h = ray_hit(&c, [0.0, 0.0, 1.0], [1.0, 0.0, 0.0], 1e-9).unwrap();
        near(h.point, [3.0, 0.0, 1.0], 1e-12);
        let path = bounce_path(&[&c], [1.0, 0.0, 1.0], [1.0, 0.0, 0.0], 2, 0.0).unwrap();
        near(path[1], [3.0, 0.0, 1.0], 1e-12);
        near(path[2], [-3.0, 0.0, 1.0], 1e-12);
        let s = 0.6f64;
        let h = ray_hit(&c, [0.0, 0.0, 1.0], [0.8, s, 0.0], 1e-9).unwrap();
        near(h.point, [2.4, 1.8, 1.0], 1e-12);
    }

    fn poly(p: &[P3]) -> NurbsCurve {
        crate::geom::polyline(p)
    }

    #[test]
    fn continuing_a_polyline_appends_control_points_at_either_end() {
        let c = poly(&[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]]);
        let e = continue_curve(&c, false, &[[1.0, 1.0, 0.0], [2.0, 1.0, 0.0]]);
        assert_eq!(
            cv_points(&e),
            vec![
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [1.0, 1.0, 0.0],
                [2.0, 1.0, 0.0]
            ]
        );
        assert_eq!(e.knots.len(), 4);
        let s = continue_curve(&c, true, &[[0.0, 1.0, 0.0], [-1.0, 1.0, 0.0]]);
        assert_eq!(
            cv_points(&s),
            vec![
                [-1.0, 1.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0]
            ]
        );
    }

    /// A cubic Bezier continued by two points: degree kept, clamped at both ends, one
    /// interior knot per new point, the far end exactly on the last picked point.
    #[test]
    fn continuing_a_cubic_keeps_its_degree_and_clamps_the_new_end() {
        let c = NurbsCurve {
            order: 4,
            knots: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            cvs: [[0.0, 0.0], [1.0, 1.0], [2.0, 1.0], [3.0, 0.0]]
                .iter()
                .flat_map(|p| [p[0], p[1], 0.0, 1.0])
                .collect(),
            rational: false,
        };
        let e = continue_curve(&c, false, &[[4.0, -1.0, 0.0], [5.0, 0.0, 0.0]]);
        assert_eq!(e.knots, vec![0.0, 0.0, 0.0, 1.0, 2.0, 3.0, 3.0, 3.0]);
        let n = Nurbs::new(e.order, &e.knots, &e.cvs, false).unwrap();
        near(n.point(0.0), [0.0, 0.0, 0.0], 1e-15);
        near(n.point(3.0), [5.0, 0.0, 0.0], 1e-15);
    }

    #[test]
    fn moving_a_segment_stretches_its_neighbours() {
        let c = poly(&[
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [2.0, 0.0, 0.0],
            [3.0, 0.0, 0.0],
        ]);
        let m = move_segment(&c, [1.4, 0.1, 0.0], [0.0, 2.0, 0.0], false).unwrap();
        assert_eq!(
            cv_points(&m),
            vec![
                [0.0, 0.0, 0.0],
                [1.0, 2.0, 0.0],
                [2.0, 2.0, 0.0],
                [3.0, 0.0, 0.0]
            ]
        );
        let m = move_segment(&c, [1.8, 0.1, 0.0], [0.0, 2.0, 0.0], true).unwrap();
        assert_eq!(
            cv_points(&m),
            vec![
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [2.0, 2.0, 0.0],
                [3.0, 0.0, 0.0]
            ]
        );
        let sq = poly(&[
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0],
        ]);
        let m = move_segment(&sq, [0.5, -0.1, 0.0], [0.0, -1.0, 0.0], false).unwrap();
        let p = cv_points(&m);
        assert_eq!(
            (p[0], p[1], p[4]),
            ([0.0, -1.0, 0.0], [1.0, -1.0, 0.0], [0.0, -1.0, 0.0])
        );
    }
}
