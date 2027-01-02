// SPDX-License-Identifier: GPL-3.0-or-later
//! Exact curve geometry for Match (#1562) and Crv2View (#1561), run as `step_cmds` steps.
//!
//! * Match moves the end control points of a NURBS curve so that it meets the target
//!   curve's nearest end with position (G0), tangency (G1) or curvature (G2) continuity:
//!   pure_core `match_curve`, an exact control-point edit, never a refit.
//! * Crv2View extrudes each planar curve along its own plane normal (both ways) as exact
//!   extrusion recipes; the caller sections them with the exact kernel section.
//!
//! OURS (flagged): the target point is the target end nearest the matched end; the rest
//! is listed in `match_curve`.
use super::step_geom as sg;
use crate::document::{NurbsCurve, NurbsSurface};
use crate::tess::P3;
use narwhal_pure_core::match_curve as mc;
use narwhal_pure_core::nearest::Nurbs;

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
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

pub(super) use mc::Continuity;

/// Continuity and PreserveOtherEnd as words.
const WORDS: [(Continuity, &str); 3] = [
    (Continuity::Position, "Position"),
    (Continuity::Tangency, "Tangency"),
    (Continuity::Curvature, "Curvature"),
];

pub(super) fn word(c: Continuity) -> &'static str {
    WORDS[c as usize].1
}

pub(super) fn parse(v: &str) -> Option<Continuity> {
    WORDS
        .into_iter()
        .find(|(_, w)| w.eq_ignore_ascii_case(v) || w[..1].eq_ignore_ascii_case(v))
        .map(|(c, _)| c)
}

/// PreserveOtherEnd: `None` is an answer too.
pub(super) fn keep_word(k: Option<Continuity>) -> &'static str {
    k.map_or("None", word)
}

pub(super) fn parse_keep(v: &str) -> Option<Option<Continuity>> {
    if v.eq_ignore_ascii_case("None") || v.eq_ignore_ascii_case("N") {
        return Some(None);
    }
    parse(v).map(Some)
}

fn view(c: &NurbsCurve) -> Option<Nurbs<'_>> {
    Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
}

/// What Match does besides the continuity at the matched end.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Options {
    pub make: Continuity,
    pub keep: Option<Continuity>,
    pub average: bool,
}

/// The matched curve, the other one where AverageCurves changed it too, and what to say.
#[derive(Clone, Debug)]
pub(super) struct Matched {
    pub curve: NurbsCurve,
    pub other: Option<NurbsCurve>,
    /// Knots added to the two curves.
    pub added: usize,
    /// The other end of a curve went along (PreserveOtherEnd=None only).
    pub far_moved: bool,
}

fn core(c: &NurbsCurve) -> mc::Curve {
    mc::Curve {
        order: c.order,
        knots: c.knots.clone(),
        cvs: c.cvs.clone(),
        rational: c.rational,
    }
}

fn end_point(c: &NurbsCurve, at_start: bool) -> Option<P3> {
    let n = view(c)?;
    let (a, b) = n.domain();
    Some(n.point(if at_start { a } else { b }))
}

fn refused(r: mc::Refusal, o: &Options) -> String {
    match r {
        mc::Refusal::Invalid => "a curve has invalid data".into(),
        mc::Refusal::TargetDirection => "a curve has no tangent at the end to match".into(),
        mc::Refusal::Direction => "the curve's first two control points coincide".into(),
        mc::Refusal::Degree => {
            "Curvature continuity needs a curve of degree 2 or more; ChangeDegree raises it".into()
        }
        mc::Refusal::Straight => format!(
            "a line or polyline with so few points cannot get {} continuity and keep {} at its \
             other end; raise its degree with ChangeDegree, or use PreserveOtherEnd=None",
            word(o.make),
            keep_word(o.keep)
        ),
        mc::Refusal::Opposed => {
            "the two ends point the same way, so there is no direction halfway between them".into()
        }
    }
}

/// Match `c`'s start (`at_start`) or end to the end of `target` nearest it.
pub(super) fn match_end(
    c: &NurbsCurve,
    at_start: bool,
    target: &NurbsCurve,
    o: &Options,
) -> Result<Matched, String> {
    let bad = || "a curve has invalid data".to_string();
    let here = end_point(c, at_start).ok_or_else(bad)?;
    let (a, b) = (
        end_point(target, true).ok_or_else(bad)?,
        end_point(target, false).ok_or_else(bad)?,
    );
    let target_start = len(sub(a, here)) <= len(sub(b, here));
    let say = |r| refused(r, o);
    let (first, second) = (core(c), core(target));
    let mut goal = mc::end(&second, target_start).map_err(say)?;
    if o.average {
        goal = mc::average(&mc::end(&first, at_start).map_err(say)?, &goal).map_err(say)?;
    }
    let m = mc::match_end(&first, at_start, &goal, o.make, o.keep).map_err(say)?;
    let mut out = Matched {
        curve: back(m.curve),
        other: None,
        added: m.added,
        far_moved: false,
    };
    // OURS: a far end that is not kept is said to move from a billionth of the curve on.
    let moved = |was: &NurbsCurve, now: &NurbsCurve, far: bool| {
        let d = end_point(was, far).zip(end_point(now, far));
        d.is_none_or(|(p, q)| len(sub(p, q)) > 1e-9 * span_of(&[was]))
    };
    out.far_moved = moved(c, &out.curve, !at_start);
    if o.average {
        let m = mc::match_end(&second, target_start, &mc::turned(&goal), o.make, o.keep)
            .map_err(say)?;
        let other = back(m.curve);
        out.added += m.added;
        out.far_moved |= moved(target, &other, !target_start);
        out.other = Some(other);
    }
    Ok(out)
}

fn back(c: mc::Curve) -> NurbsCurve {
    NurbsCurve {
        order: c.order,
        knots: c.knots,
        cvs: c.cvs,
        rational: c.rational,
    }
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

    /// As before the other options: the far end stays, and only the one curve changes.
    fn plain(make: Continuity) -> Options {
        Options {
            make,
            keep: Some(Continuity::Position),
            average: false,
        }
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
            let m = match_end(&a, false, &b, &plain(cont)).unwrap().curve;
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
        let m = match_end(&a, true, &b, &plain(Continuity::Curvature))
            .unwrap()
            .curve;
        let (s, e) = (at(&m, true), at(&b, false));
        assert!(near(s[0], e[0], 1e-12));
        assert!(near(unit(s[1]), unit(e[1]), 1e-12), "{:?} {:?}", s[1], e[1]);
        assert!(near(curvature(s), curvature(e), 1e-9));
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
