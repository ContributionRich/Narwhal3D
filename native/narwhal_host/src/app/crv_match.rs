// SPDX-License-Identifier: GPL-3.0-or-later
//! Exact curve geometry for Match (#1562) and Crv2View (#1561), run as `step_cmds` steps.
//!
//! * Match moves the end control points of a non-rational clamped NURBS curve so its end
//!   meets the target curve's nearest end with position (G0), tangency (G1) or curvature
//!   (G2) continuity, from the B-spline end-derivative formulas -- an exact control-point
//!   edit, never a refit.
//! * Crv2View extrudes each planar curve along its own plane normal (both ways) as exact
//!   extrusion recipes; the caller sections them with the exact kernel section.
//!
//! OURS (flagged): the target point is the target end nearest the matched end; G1 keeps
//! the distance from the end control point to the next one; G2 keeps the tangential
//! component of the third control point; a curve needing its far end moved is refused.
use super::step_geom as sg;
use crate::document::{NurbsCurve, NurbsSurface};
use crate::tess::P3;
use narwhal_pure_core::nearest::Nurbs;

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: P3, b: P3) -> P3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn mul(a: P3, k: f64) -> P3 {
    [a[0] * k, a[1] * k, a[2] * k]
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
fn len(a: P3) -> f64 {
    dot(a, a).sqrt()
}

/// The continuity a Match makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Continuity {
    Position,
    Tangency,
    Curvature,
}

impl Continuity {
    pub(super) fn word(self) -> &'static str {
        match self {
            Self::Position => "Position",
            Self::Tangency => "Tangency",
            Self::Curvature => "Curvature",
        }
    }
    pub(super) fn parse(v: &str) -> Option<Self> {
        [Self::Position, Self::Tangency, Self::Curvature]
            .into_iter()
            .find(|c| c.word().eq_ignore_ascii_case(v) || c.word()[..1].eq_ignore_ascii_case(v))
    }
}

fn view(c: &NurbsCurve) -> Option<Nurbs<'_>> {
    Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
}

fn reversed(c: &NurbsCurve) -> NurbsCurve {
    let (knots, cvs) = narwhal_pure_core::nurbs_trim::reversed(&c.knots, &c.cvs);
    NurbsCurve {
        order: c.order,
        knots,
        cvs,
        rational: c.rational,
    }
}

/// `(point, unit tangent leaving the joint INTO the curve, curvature vector)` at the end
/// of `c` nearest `q`, and whether that end is the start.
fn end_frame(c: &NurbsCurve, q: P3) -> Result<(P3, P3, P3, bool), String> {
    let n = view(c).ok_or("the target curve has invalid data")?;
    let (a, b) = n.domain();
    let (pa, pb) = (n.point(a), n.point(b));
    let at_start = len(sub(pa, q)) <= len(sub(pb, q));
    let [p, d1, d2] = n.derivatives(if at_start { a } else { b });
    let s = len(d1);
    if s <= 1e-14 {
        return Err("the target curve has no tangent at its end".into());
    }
    let t = mul(d1, 1.0 / s);
    // The curvature vector is the same for either parameter direction.
    let k = mul(sub(d2, mul(t, dot(d2, t))), 1.0 / (s * s));
    Ok((p, if at_start { t } else { mul(t, -1.0) }, k, at_start))
}

/// Match `c`'s start (`at_start`) or end to the end of `target` nearest it.
pub(super) fn match_end(
    c: &NurbsCurve,
    at_start: bool,
    target: &NurbsCurve,
    cont: Continuity,
) -> Result<NurbsCurve, String> {
    if c.rational {
        return Err("matching a rational curve is not implemented yet".into());
    }
    let p = c.order - 1;
    let n = c.cvs.len() / 4;
    let need = match cont {
        Continuity::Position => 2,
        Continuity::Tangency => 3,
        Continuity::Curvature => 4,
    };
    if n < need {
        return Err(format!(
            "the curve has {n} control points; {} continuity needs {need} so its other \
             end stays -- inserting knots is not implemented yet",
            cont.word()
        ));
    }
    if cont == Continuity::Curvature && p < 2 {
        return Err("Curvature continuity needs a curve of degree 2 or more".into());
    }
    // Work on the start: reverse the curve to match its end, and back afterwards.
    let mut w = if at_start { c.clone() } else { reversed(c) };
    let k = &w.knots;
    if p >= 2 && (k[p - 1] - k[0]).abs() > 0.0 {
        return Err("matching an unclamped (periodic) end is not implemented yet".into());
    }
    let here = {
        let v = view(&w).ok_or("the curve has invalid data")?;
        v.point(v.domain().0)
    };
    let (tp, into, kappa, _) = end_frame(target, here)?;
    let cv = |w: &NurbsCurve, i: usize| [w.cvs[4 * i], w.cvs[4 * i + 1], w.cvs[4 * i + 2]];
    let set = |w: &mut NurbsCurve, i: usize, q: P3| {
        w.cvs[4 * i..4 * i + 3].copy_from_slice(&q);
        w.cvs[4 * i + 3] = 1.0;
    };
    let (p0, p1, p2) = (
        cv(&w, 0),
        cv(&w, 1),
        if n > 2 { cv(&w, 2) } else { [0.0; 3] },
    );
    set(&mut w, 0, tp);
    if cont != Continuity::Position {
        // The curve leaves the joint away from the target: opposite its inward tangent.
        let t = mul(into, -1.0);
        let l1 = len(sub(p1, p0));
        if l1 <= 1e-14 {
            return Err("the curve's first two control points coincide".into());
        }
        let q1 = add(tp, mul(t, l1));
        set(&mut w, 1, q1);
        if cont == Continuity::Curvature {
            let k = &w.knots;
            let (h1, h2, h22) = (k[p] - k[0], k[p + 1] - k[1], k[p] - k[1]);
            if h1 <= 0.0 || h2 <= 0.0 || h22 <= 0.0 {
                return Err("the curve's end knots give no curvature".into());
            }
            let speed = p as f64 / h1 * l1;
            let c2 = (p * (p - 1)) as f64 / h22;
            // perp(C'') = c2 / h2 * perp(P2 - P1) = kappa * |C'|^2.
            let along = dot(sub(p2, q1), t);
            let q2 = add(add(q1, mul(t, along)), mul(kappa, speed * speed * h2 / c2));
            set(&mut w, 2, q2);
        }
    }
    Ok(if at_start { w } else { reversed(&w) })
}

/// The plane normal of a planar curve (unit), or `None` when it is straight or
/// not planar (within `tol` of its size).
pub(super) fn plane_normal(c: &NurbsCurve) -> Option<P3> {
    let p: Vec<P3> = c
        .cvs
        .chunks_exact(4)
        .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
        .collect();
    let o = *p.first()?;
    let size = p.iter().map(|q| len(sub(*q, o))).fold(0.0, f64::max);
    if size <= 0.0 {
        return None;
    }
    let mut best = [0.0; 3];
    for i in 1..p.len() {
        for j in i + 1..p.len() {
            let n = cross(sub(p[i], o), sub(p[j], o));
            if len(n) > len(best) {
                best = n;
            }
        }
    }
    if len(best) <= 1e-12 * size * size {
        return None;
    }
    let n = mul(best, 1.0 / len(best));
    // The exact curve lies in its control hull: coplanar control points, planar curve.
    p.iter()
        .all(|q| dot(sub(*q, o), n).abs() <= 1e-9 * size.max(1.0))
        .then_some(n)
}

/// The size of the two curves' control-point boxes together.
pub(super) fn span_of(curves: &[&NurbsCurve]) -> f64 {
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    for c in curves {
        for h in c.cvs.chunks_exact(4) {
            for i in 0..3 {
                lo[i] = lo[i].min(h[i] / h[3]);
                hi[i] = hi[i].max(h[i] / h[3]);
            }
        }
    }
    len(sub(hi, lo))
}

/// An exact open extrusion of `c` along `normal` by `length` both ways.
pub(super) fn extrusion_recipe(c: &NurbsCurve, normal: P3, length: f64) -> serde_json::Value {
    serde_json::json!({"kind": "extrusion", "profile": crate::app::extrusion_profile(c),
        "dir": mul(normal, length), "both": true, "solid": false})
}

/// One untrimmed boundary of a surface: the parameter `dir` held at its `end`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Edge {
    pub dir: usize,
    pub end: usize,
}

const EDGE_SAMPLES: usize = 64;

fn edge_param(s: &NurbsSurface, e: Edge, w: f64) -> (f64, f64) {
    let at = [sg::domain(s, e.dir).0, sg::domain(s, e.dir).1][e.end];
    if e.dir == 0 {
        (at, w)
    } else {
        (w, at)
    }
}

/// The nearest point of edge `e` to `q`: `(distance, parameter along the edge)`.
fn nearest_on_edge(s: &NurbsSurface, e: Edge, q: P3) -> Option<(f64, f64)> {
    let (a, b) = sg::domain(s, 1 - e.dir);
    let d = |w: f64| -> Option<f64> {
        let (u, v) = edge_param(s, e, w);
        super::dir::surface_derivs(s, u, v).map(|(p, _, _)| len(sub(p, q)))
    };
    let mut best = (f64::INFINITY, a);
    for k in 0..=EDGE_SAMPLES {
        let w = a + (b - a) * k as f64 / EDGE_SAMPLES as f64;
        let x = d(w)?;
        if x < best.0 {
            best = (x, w);
        }
    }
    // Golden-section refinement in the bracketing samples.
    let h = (b - a) / EDGE_SAMPLES as f64;
    let (mut lo, mut hi) = ((best.1 - h).max(a), (best.1 + h).min(b));
    let g = (5f64.sqrt() - 1.0) / 2.0;
    for _ in 0..80 {
        let (m1, m2) = (hi - g * (hi - lo), lo + g * (hi - lo));
        if d(m1)? < d(m2)? {
            hi = m2;
        } else {
            lo = m1;
        }
    }
    let w = 0.5 * (lo + hi);
    Some((d(w)?, w))
}

/// The edge of `s` nearest `q`.
pub(super) fn nearest_edge(s: &NurbsSurface, q: P3) -> Option<Edge> {
    let mut best: Option<(f64, Edge)> = None;
    for (dir, end) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
        let e = Edge { dir, end };
        let (x, _) = nearest_on_edge(s, e, q)?;
        if best.is_none_or(|(b, _)| x < b) {
            best = Some((x, e));
        }
    }
    best.map(|(_, e)| e)
}

/// The edge frame `[point, x, y, z]` at the edge point nearest `q`: `x` points into the
/// surface across the edge (tangent to it), `z` runs along the edge, `y = z x x` is the
/// surface normal (up to sign). `flip` turns it 180 degrees about `x` (FlipSurface).
pub(super) fn edge_frame(s: &NurbsSurface, e: Edge, q: P3, flip: bool) -> Option<[P3; 4]> {
    let (_, w) = nearest_on_edge(s, e, q)?;
    let (u, v) = edge_param(s, e, w);
    let (p, su, sv) = super::dir::surface_derivs(s, u, v)?;
    let (across, along) = if e.dir == 0 { (su, sv) } else { (sv, su) };
    let z = sg::unit(along)?;
    let inward = if e.end == 0 {
        across
    } else {
        mul(across, -1.0)
    };
    let x = sg::unit_across(inward, z)?;
    let y = cross(z, x);
    Some(if flip {
        [p, x, mul(y, -1.0), mul(z, -1.0)]
    } else {
        [p, x, y, z]
    })
}

/// The frame `[end point, x, y, z]` of a curve at its picked end: `x` is the tangent
/// leaving the end into the curve, `z` the curve's plane normal (OURS: the CPlane Z, or
/// X, made perpendicular, for a straight or non-planar curve).
pub(super) fn curve_end_frame(c: &NurbsCurve, at_start: bool, cplane: &[P3; 4]) -> Option<[P3; 4]> {
    let n = view(c)?;
    let (a, b) = n.domain();
    let [p, d] = n.point_and_tangent(if at_start { a } else { b });
    let x = sg::unit(if at_start { d } else { mul(d, -1.0) })?;
    let z = plane_normal(c)
        .and_then(|m| sg::unit_across(m, x))
        .or_else(|| sg::unit_across(cplane[3], x))
        .or_else(|| sg::unit_across(cplane[1], x))?;
    Some([p, x, cross(z, x), z])
}

/// OrientCrvToEdge's rigid transforms, one per target point: a curve whose picked end
/// already lies on the edge keeps its placement relative to the edge frame there;
/// otherwise its end frame goes onto the edge frame.
pub(super) fn orient_to_edge(
    c: &NurbsCurve,
    at_start: bool,
    s: &NurbsSurface,
    e: Edge,
    targets: &[P3],
    flip: bool,
    cplane: &[P3; 4],
) -> Result<Vec<[f64; 16]>, String> {
    let end = curve_end_frame(c, at_start, cplane).ok_or("the curve has no tangent at its end")?;
    let (gap, _) = nearest_on_edge(s, e, end[0]).ok_or("the surface has invalid data")?;
    let size = span_of(&[c]).max(1.0);
    // OURS: "on the edge" within 1e-6 of the curve's size.
    let source = if gap <= 1e-6 * size {
        edge_frame(s, e, end[0], flip).ok_or("the edge has no frame at the curve's end")?
    } else {
        end
    };
    targets
        .iter()
        .map(|q| {
            let t = edge_frame(s, e, *q, flip).ok_or("the edge has no frame at that point")?;
            Ok(sg::frame_map(&source, &t))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bspline(points: &[P3], degree: usize) -> NurbsCurve {
        crate::app::curve_cmds::control_point_curve(points, degree as i64)
    }

    fn at(c: &NurbsCurve, start: bool) -> [P3; 3] {
        let n = view(c).unwrap();
        let (a, b) = n.domain();
        n.derivatives(if start { a } else { b })
    }

    fn near(a: P3, b: P3, tol: f64) -> bool {
        len(sub(a, b)) <= tol
    }

    fn unit(a: P3) -> P3 {
        mul(a, 1.0 / len(a))
    }

    fn curvature(d: [P3; 3]) -> P3 {
        let s = len(d[1]);
        let t = unit(d[1]);
        mul(sub(d[2], mul(t, dot(d[2], t))), 1.0 / (s * s))
    }

    /// The matched end sits on the target end; its tangent continues the target's; its
    /// curvature vector is the target's; the far end never moves.
    #[test]
    fn each_continuity_holds_exactly_and_the_far_end_stays() {
        let a = bspline(
            &[
                [0.0, 0.0, 0.0],
                [3.0, 1.0, 0.0],
                [6.0, -1.0, 0.0],
                [9.0, 2.0, 1.0],
                [11.0, 1.0, 0.0],
            ],
            3,
        );
        // The target starts near a's end and curves upward.
        let b = bspline(
            &[
                [12.0, 0.0, 0.0],
                [14.0, 2.0, 0.5],
                [15.0, 5.0, 0.0],
                [15.0, 8.0, 0.0],
            ],
            3,
        );
        let far = at(&a, true)[0];
        let tb = at(&b, true);
        for cont in [
            Continuity::Position,
            Continuity::Tangency,
            Continuity::Curvature,
        ] {
            let m = match_end(&a, false, &b, cont).unwrap();
            let e = at(&m, false);
            assert!(near(e[0], tb[0], 1e-12), "{cont:?} G0 {:?}", e[0]);
            assert!(near(at(&m, true)[0], far, 1e-12), "{cont:?} far end moved");
            if cont != Continuity::Position {
                assert!(
                    near(unit(e[1]), unit(tb[1]), 1e-12),
                    "{cont:?} G1 {:?}",
                    e[1]
                );
            }
            if cont == Continuity::Curvature {
                assert!(
                    near(curvature(e), curvature(tb), 1e-9),
                    "G2 {:?} {:?}",
                    curvature(e),
                    curvature(tb)
                );
            } else {
                assert!(
                    !near(curvature(e), curvature(tb), 1e-3),
                    "{cont:?} not G2 by chance"
                );
            }
        }
    }

    /// Matching a START to a target END: the tangent leaves the joint along the target's.
    #[test]
    fn a_start_matches_a_target_end() {
        let a = bspline(
            &[
                [0.0, 1.0, 0.0],
                [2.0, 3.0, 0.0],
                [5.0, 3.0, 0.0],
                [7.0, 0.0, 0.0],
            ],
            3,
        );
        let b = bspline(
            &[
                [-6.0, 0.0, 0.0],
                [-4.0, -2.0, 0.0],
                [-2.0, 1.0, 0.0],
                [-1.0, 0.0, 0.0],
            ],
            3,
        );
        let m = match_end(&a, true, &b, Continuity::Curvature).unwrap();
        let (s, e) = (at(&m, true), at(&b, false));
        assert!(near(s[0], e[0], 1e-12));
        assert!(near(unit(s[1]), unit(e[1]), 1e-12), "{:?} {:?}", s[1], e[1]);
        assert!(near(curvature(s), curvature(e), 1e-9));
    }

    #[test]
    fn too_few_points_and_rational_curves_are_refused() {
        let a = bspline(&[[0.0; 3], [1.0, 0.0, 0.0], [2.0, 1.0, 0.0]], 2);
        let b = bspline(&[[3.0, 0.0, 0.0], [4.0, 1.0, 0.0], [5.0, 0.0, 0.0]], 2);
        assert!(match_end(&a, false, &b, Continuity::Curvature)
            .unwrap_err()
            .contains("not implemented yet"));
        assert!(match_end(&a, false, &b, Continuity::Tangency).is_ok());
        let mut r = a.clone();
        r.rational = true;
        assert!(match_end(&r, false, &b, Continuity::Position).is_err());
    }

    #[test]
    fn plane_normals() {
        let c = bspline(&[[0.0; 3], [1.0, 0.0, 0.0], [1.0, 0.0, 1.0]], 2);
        let n = plane_normal(&c).unwrap();
        assert!(
            near(n, [0.0, 1.0, 0.0], 1e-12) || near(n, [0.0, -1.0, 0.0], 1e-12),
            "{n:?}"
        );
        assert!(plane_normal(&bspline(&[[0.0; 3], [1.0, 0.0, 0.0], [3.0, 0.0, 0.0]], 2)).is_none());
        assert!(plane_normal(&bspline(
            &[[0.0; 3], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [1.0, 1.0, 1.0]],
            3
        ))
        .is_none());
    }
}
