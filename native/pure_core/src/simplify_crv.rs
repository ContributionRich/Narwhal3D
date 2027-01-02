//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! SimplifyCrv (#1367): a NURBS curve broken at its knots into its exact Bezier spans
//! ([`crate::single_span`]); each span that IS a line or a circular arc to within the
//! tolerance becomes a true line or arc, consecutive collinear lines and co-circular
//! arcs are combined, and every other span is kept exactly as it is (never refitted).
//!
//! * A line: every control point lies within `tol` of the chord, and between its ends
//!   (the convex hull property bounds the whole span then).
//! * An arc: the span is planar (control points within `tol` of the plane of its start,
//!   middle and end), and `ARC_SAMPLES` points along it lie within `tol` of the circle
//!   through those three points, turning one way only.
//!
//! OURS (intended): the tolerance is the caller's (the document's); `ARC_SAMPLES`; a
//! curve is reported changed only when a span of degree > 1 became a line, a span that
//! is not already a quadratic rational became an arc, or collinear lines were combined
//! (removing a polyline vertex) -- an exact circle or arc already in quadratic rational
//! form is left alone; a co-circular chain closing on itself becomes a full circle.

use crate::single_span::{convert_to_single_spans, SingleSpanCurve};
use narwhal_detmath::DetMath;

type P3 = [f64; 3];

/// Points tested along a span for an arc (OURS).
pub const ARC_SAMPLES: usize = 64;

/// The largest kink (radians) between a line and an arc, or two arcs, that the tangent
/// tune-up closes (OURS; the moved arc must also stay within the tolerance).
pub const TANGENT_TUNE_MAX: f64 = 0.017_453_292_519_943_295;

/// One piece of a simplified curve.
#[derive(Clone, Debug, PartialEq)]
pub enum Piece {
    Line {
        a: P3,
        b: P3,
    },
    /// A circular arc from `start` through `mid` to `end` (`closed`: a full circle,
    /// `start == end`, `mid` opposite it).
    Arc {
        start: P3,
        mid: P3,
        end: P3,
        center: P3,
        normal: P3,
        radius: f64,
        closed: bool,
    },
    /// A span kept exactly (Bezier form, openNURBS knots).
    Span(SingleSpanCurve),
}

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
fn len(a: P3) -> f64 {
    dot(a, a).sqrt()
}
fn unit(a: P3) -> Option<P3> {
    let l = len(a);
    (l > 0.0 && l.is_finite()).then(|| mul(a, 1.0 / l))
}

fn dist(a: P3, b: P3) -> f64 {
    len(sub(a, b))
}

fn points(s: &SingleSpanCurve) -> Vec<P3> {
    s.cvs
        .chunks_exact(4)
        .map(|h| [h[0] / h[3], h[1] / h[3], h[2] / h[3]])
        .collect()
}

/// The span at `t` in [0, 1] (homogeneous de Casteljau).
fn eval(s: &SingleSpanCurve, t: f64) -> P3 {
    let mut h: Vec<[f64; 4]> = s
        .cvs
        .chunks_exact(4)
        .map(|h| [h[0], h[1], h[2], h[3]])
        .collect();
    let n = h.len();
    for r in 1..n {
        for i in 0..n - r {
            let next = h[i + 1];
            for (v, w) in h[i].iter_mut().zip(next) {
                *v = (1.0 - t) * *v + t * w;
            }
        }
    }
    let p = h[0];
    [p[0] / p[3], p[1] / p[3], p[2] / p[3]]
}

/// The span as a line, when it is one.
fn as_line(s: &SingleSpanCurve, tol: f64) -> Option<(P3, P3)> {
    let p = points(s);
    let (a, b) = (p[0], *p.last()?);
    let d = sub(b, a);
    let l = len(d);
    if l <= tol {
        return None;
    }
    let u = mul(d, 1.0 / l);
    p.iter()
        .all(|&q| {
            let t = dot(sub(q, a), u);
            let off = len(sub(sub(q, a), mul(u, t)));
            off <= tol && t >= -tol && t <= l + tol
        })
        .then_some((a, b))
}

/// The circle through three points: centre, unit normal, radius.
fn circle3(a: P3, b: P3, c: P3) -> Option<(P3, P3, f64)> {
    let (ab, ac) = (sub(b, a), sub(c, a));
    let n = cross(ab, ac);
    let nn = dot(n, n);
    if nn <= 1e-24 {
        return None;
    }
    let o = add(
        a,
        mul(
            add(
                mul(cross(n, ab), dot(ac, ac)),
                mul(cross(ac, n), dot(ab, ab)),
            ),
            0.5 / nn,
        ),
    );
    Some((o, mul(n, 1.0 / nn.sqrt()), dist(o, a)))
}

/// The signed angle of `q` about `o` in the plane of normal `n`, from `x` (unit).
fn angle(o: P3, n: P3, x: P3, q: P3) -> f64 {
    let y = cross(n, x);
    let v = sub(q, o);
    dot(v, y).datan2(dot(v, x))
}

/// The span as an arc (start, mid, end, centre, normal, radius, sweep), when it is one.
fn as_arc(s: &SingleSpanCurve, tol: f64) -> Option<(P3, P3, P3, P3, P3, f64, f64)> {
    if s.degree < 2 {
        return None;
    }
    let (a, m, b) = (eval(s, 0.0), eval(s, 0.5), eval(s, 1.0));
    let (o, n, r) = circle3(a, m, b)?;
    if !r.is_finite() || r <= tol {
        return None;
    }
    if points(s).iter().any(|&q| dot(sub(q, o), n).abs() > tol) {
        return None;
    }
    let x = mul(sub(a, o), 1.0 / r);
    let mut last = 0.0f64;
    for k in 1..=ARC_SAMPLES {
        let q = eval(s, k as f64 / ARC_SAMPLES as f64);
        if (dist(q, o) - r).abs() > tol || dot(sub(q, o), n).abs() > tol {
            return None;
        }
        let mut t = angle(o, n, x, q);
        // Unwrap: the arc of three points through `m` turns counter-clockwise about n.
        while t < last - 1e-9 {
            t += std::f64::consts::TAU;
        }
        if t - last > std::f64::consts::PI {
            return None;
        }
        last = t;
    }
    (last > 0.0 && last < std::f64::consts::TAU - 1e-9).then_some((a, m, b, o, n, r, last))
}

/// The arc from `s` leaving along unit `t` and ending at `e`: centre, normal, radius and
/// sweep, or `None` when `e` lies on the tangent line.
fn arc_start_tangent(s: P3, t: P3, e: P3) -> Option<(P3, P3, f64, f64)> {
    let d = sub(e, s);
    let n = unit(cross(t, d))?;
    let u = cross(n, t);
    let h = dot(d, u);
    if h.abs() < 1e-300 {
        return None;
    }
    let r = dot(d, d) / (2.0 * h);
    let o = add(s, mul(u, r));
    let x = mul(sub(s, o), 1.0 / r);
    let mut sweep = angle(o, n, x, e);
    if sweep <= 0.0 {
        sweep += std::f64::consts::TAU;
    }
    (r.is_finite() && r > 0.0).then_some((o, n, r, sweep))
}

/// The unit tangent of an arc (`o`, `n`, `r`) at its point `q`, in the arc's direction.
fn arc_tangent(o: P3, n: P3, r: f64, q: P3) -> P3 {
    mul(cross(n, sub(q, o)), 1.0 / r)
}

/// The angle between unit vectors, accurate near zero.
fn kink(t: P3, u: P3) -> f64 {
    len(cross(t, u)).datan2(dot(t, u))
}

/// True when every point of the arc (`o`, `n`, `r`, from `a` through `sweep`) lies within
/// `tol` of the old arc (`o0`, `n0`, `r0`).
fn arc_within(a: P3, new: (P3, P3, f64, f64), old: (P3, P3, f64), tol: f64) -> bool {
    let ((o, n, r, sweep), (o0, n0, r0)) = (new, old);
    let x = mul(sub(a, o), 1.0 / r);
    let y = cross(n, x);
    (0..=ARC_SAMPLES).all(|k| {
        let t = sweep * k as f64 / ARC_SAMPLES as f64;
        let q = add(o, add(mul(x, r * t.dcos()), mul(y, r * t.dsin())));
        (dist(q, o0) - r0).abs() <= tol && dot(sub(q, o0), n0).abs() <= tol
    })
}

/// The tangent tune-up: an arc that meets a line or the arc before it at a small kink is
/// replaced by the arc with the same end points leaving exactly along the incoming
/// tangent (or, after a line that follows it, arriving exactly along it), when that arc
/// stays within `tol`. Each arc is tuned at one end at most. Returns whether any changed.
fn tune_tangents(out: &mut [Work], tol: f64) -> bool {
    let mut any = false;
    let mut tuned = vec![false; out.len()];
    for i in 1..out.len() {
        let (head, tail) = out.split_at_mut(i);
        let (prev, next) = (&mut head[i - 1], &mut tail[0]);
        // The incoming tangent at the start of `next` (an arc).
        let into = match prev {
            Work::Line { a, b, .. } => unit(sub(*b, *a)),
            Work::Arc { b, o, n, r, .. } => Some(arc_tangent(*o, *n, *r, *b)),
            Work::Span(_) => None,
        };
        if let (
            Some(t),
            Work::Arc {
                a,
                b,
                o,
                n,
                r,
                sweep,
                changed,
            },
        ) = (into, &mut *next)
        {
            let kink = kink(t, arc_tangent(*o, *n, *r, *a));
            if !tuned[i] && kink > 1e-15 && kink <= TANGENT_TUNE_MAX {
                if let Some((o2, n2, r2, s2)) = arc_start_tangent(*a, t, *b) {
                    if arc_within(*a, (o2, n2, r2, s2), (*o, *n, *r), tol) {
                        (*o, *n, *r, *sweep, *changed) = (o2, n2, r2, s2, true);
                        tuned[i] = true;
                        any = true;
                    }
                }
            }
            continue;
        }
        // An arc followed by a line: arrive along the line.
        if let (
            Work::Arc {
                a,
                b,
                o,
                n,
                r,
                sweep,
                changed,
            },
            Work::Line { a: la, b: lb, .. },
        ) = (prev, &*next)
        {
            let Some(t) = unit(sub(*lb, *la)) else {
                continue;
            };
            let kink = kink(t, arc_tangent(*o, *n, *r, *b));
            if !tuned[i - 1] && kink > 1e-15 && kink <= TANGENT_TUNE_MAX {
                // Built backwards from the end, leaving along -t, then reversed.
                if let Some((o2, n2, r2, s2)) = arc_start_tangent(*b, mul(t, -1.0), *a) {
                    let n2 = mul(n2, -1.0);
                    if arc_within(*a, (o2, n2, r2, s2), (*o, *n, *r), tol) {
                        (*o, *n, *r, *sweep, *changed) = (o2, n2, r2, s2, true);
                        tuned[i - 1] = true;
                        any = true;
                    }
                }
            }
        }
    }
    any
}

#[derive(Clone, Debug)]
enum Work {
    Line {
        a: P3,
        b: P3,
        /// Source spans that were not degree 1 (or were combined).
        changed: bool,
    },
    Arc {
        a: P3,
        b: P3,
        o: P3,
        n: P3,
        r: f64,
        sweep: f64,
        changed: bool,
    },
    Span(SingleSpanCurve),
}

/// The pieces of the curve (`degree`, openNURBS `knots`, homogeneous `cvs`) simplified
/// within `tol`, or `None` when nothing changes. Never refits a span.
pub fn simplify(degree: usize, knots: &[f64], cvs: &[f64], tol: f64) -> Option<Vec<Piece>> {
    let spans = convert_to_single_spans(degree, knots, cvs).ok()?;
    let mut out: Vec<Work> = Vec::new();
    for s in spans {
        let w = if let Some((a, b)) = as_line(&s, tol) {
            Work::Line {
                a,
                b,
                changed: s.degree > 1,
            }
        } else if let Some((a, _, b, o, n, r, sweep)) = as_arc(&s, tol) {
            Work::Arc {
                a,
                b,
                o,
                n,
                r,
                sweep,
                changed: !(s.degree == 2 && s.rational),
            }
        } else {
            Work::Span(s)
        };
        // Combine with the previous piece when collinear / co-circular.
        let merged = match (out.last_mut(), &w) {
            (Some(Work::Line { a, b, changed }), Work::Line { a: a2, b: b2, .. })
                if dist(*b, *a2) <= tol =>
            {
                let d = sub(*b2, *a);
                let l = len(d);
                let collinear = l > tol && {
                    let u = mul(d, 1.0 / l);
                    [*b, *a2].iter().all(|&q| {
                        let t = dot(sub(q, *a), u);
                        len(sub(sub(q, *a), mul(u, t))) <= tol && t > 0.0 && t < l
                    })
                };
                if collinear {
                    *b = *b2;
                    *changed = true;
                }
                collinear
            }
            (
                Some(Work::Arc {
                    b,
                    o,
                    n,
                    r,
                    sweep,
                    changed,
                    ..
                }),
                Work::Arc {
                    a: a2,
                    b: b2,
                    o: o2,
                    n: n2,
                    r: r2,
                    sweep: s2,
                    changed: c2,
                },
            ) if dist(*b, *a2) <= tol
                && dist(*o, *o2) <= tol
                && (*r - *r2).abs() <= tol
                && dot(*n, *n2) > 1.0 - 1e-9
                && *sweep + *s2 <= std::f64::consts::TAU + 1e-9 =>
            {
                *b = *b2;
                *sweep += *s2;
                *changed |= *c2;
                true
            }
            _ => false,
        };
        if !merged {
            out.push(w);
        }
    }
    // The help: "Tangent joins are tuned up to meet tangent with machine precision."
    tune_tangents(&mut out, tol);
    let changed = out.iter().any(|w| match w {
        Work::Line { changed, .. } | Work::Arc { changed, .. } => *changed,
        Work::Span(_) => false,
    });
    if !changed {
        return None;
    }
    Some(
        out.into_iter()
            .map(|w| match w {
                Work::Line { a, b, .. } => Piece::Line { a, b },
                Work::Arc {
                    a,
                    b,
                    o,
                    n,
                    r,
                    sweep,
                    ..
                } => {
                    let x = mul(sub(a, o), 1.0 / r);
                    let y = cross(n, x);
                    let h = sweep / 2.0;
                    let mid = add(o, add(mul(x, r * h.dcos()), mul(y, r * h.dsin())));
                    let closed = sweep >= std::f64::consts::TAU - 1e-9;
                    Piece::Arc {
                        start: a,
                        mid,
                        end: if closed { a } else { b },
                        center: o,
                        normal: n,
                        radius: r,
                        closed,
                    }
                }
                Work::Span(s) => Piece::Span(s),
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A clamped degree-3 curve whose control points lie on the line (0,0,0)-(9,0,0),
    /// two spans.
    fn cubic_on_line() -> (usize, Vec<f64>, Vec<f64>) {
        let xs = [0.0, 1.0, 4.0, 6.0, 9.0];
        let cvs = xs.iter().flat_map(|&x| [x, 0.0, 0.0, 1.0]).collect();
        (3, vec![0.0, 0.0, 0.0, 1.0, 2.0, 2.0, 2.0], cvs)
    }

    #[test]
    fn a_cubic_drawn_on_a_line_is_one_line() {
        let (d, k, c) = cubic_on_line();
        assert_eq!(
            simplify(d, &k, &c, 1e-3),
            Some(vec![Piece::Line {
                a: [0.0; 3],
                b: [9.0, 0.0, 0.0]
            }])
        );
    }

    /// A span folding back on its line (a control point past an end) is not a line.
    #[test]
    fn a_span_folding_back_is_not_a_line() {
        let cvs: Vec<f64> = [0.0, 10.0, 5.0]
            .iter()
            .flat_map(|&x| [x, 0.0, 0.0, 1.0])
            .collect();
        assert_eq!(simplify(2, &[0.0, 0.0, 1.0, 1.0], &cvs, 1e-3), None);
    }

    #[test]
    fn two_collinear_lines_become_one_and_a_corner_stays() {
        let poly = |pts: &[P3]| -> (Vec<f64>, Vec<f64>) {
            // openNURBS degree-1 knots: one per point.
            let knots: Vec<f64> = (0..pts.len()).map(|i| i as f64).collect();
            (
                knots,
                pts.iter().flat_map(|p| [p[0], p[1], p[2], 1.0]).collect(),
            )
        };
        let (k, c) = poly(&[[0.0; 3], [2.0, 0.0, 0.0], [5.0, 0.0, 0.0]]);
        assert_eq!(
            simplify(1, &k, &c, 1e-3),
            Some(vec![Piece::Line {
                a: [0.0; 3],
                b: [5.0, 0.0, 0.0]
            }])
        );
        // A real corner: nothing changes.
        let (k, c) = poly(&[[0.0; 3], [2.0, 0.0, 0.0], [2.0, 3.0, 0.0]]);
        assert_eq!(simplify(1, &k, &c, 1e-3), None);
    }

    #[test]
    fn a_freeform_curve_is_untouched() {
        let cvs: Vec<f64> = [[0.0, 0.0], [1.0, 2.0], [3.0, -1.0], [4.0, 1.0]]
            .iter()
            .flat_map(|p| [p[0], p[1], 0.0, 1.0])
            .collect();
        assert_eq!(
            simplify(3, &[0.0, 0.0, 0.0, 1.0, 1.0, 1.0], &cvs, 1e-3),
            None
        );
        // Planar and turning one way, but no circle: still untouched.
        let bend: Vec<f64> = [[0.0, 0.0], [1.0, 0.0], [2.0, 1.0], [2.0, 2.0]]
            .iter()
            .flat_map(|p| [p[0], p[1], 0.0, 1.0])
            .collect();
        assert_eq!(
            simplify(3, &[0.0, 0.0, 0.0, 1.0, 1.0, 1.0], &bend, 1e-3),
            None
        );
    }

    /// A line then a quarter arc whose start tangent is off by 1e-7 rad: after, the arc
    /// leaves exactly along the line, with both ends where they were.
    #[test]
    fn a_nearly_tangent_line_arc_join_is_tuned_exactly_tangent() {
        let e = 1e-7f64;
        let rot = |p: [f64; 3], w: f64| {
            let (c, s) = (e.dcos(), e.dsin());
            [(c * p[0] - s * p[1]) * w, (s * p[0] + c * p[1]) * w, 0.0, w]
        };
        let w = std::f64::consts::FRAC_1_SQRT_2;
        // Degree 2: a line (-5,0)-(0,0) as a quadratic span, then the quarter circle about
        // (0,1) from (0,0) to (1,1), turned by e about the origin.
        let cvs: Vec<f64> = [
            [-5.0, 0.0, 0.0, 1.0],
            [-2.5, 0.0, 0.0, 1.0],
            [0.0, 0.0, 0.0, 1.0],
            rot([1.0, 0.0, 0.0], w),
            rot([1.0, 1.0, 0.0], 1.0),
        ]
        .iter()
        .flatten()
        .copied()
        .collect();
        let got = simplify(2, &[0.0, 0.0, 1.0, 1.0, 2.0, 2.0], &cvs, 1e-3).unwrap();
        let [Piece::Line { a, b }, Piece::Arc {
            start,
            end,
            center,
            normal,
            radius,
            ..
        }] = got.as_slice()
        else {
            panic!("{got:?}")
        };
        assert!(dist(*a, [-5.0, 0.0, 0.0]) < 1e-12 && dist(*b, [0.0; 3]) < 1e-12);
        assert!(dist(*start, [0.0; 3]) < 1e-12);
        assert!(
            dist(
                *end,
                [
                    rot([1.0, 1.0, 0.0], 1.0)[0],
                    rot([1.0, 1.0, 0.0], 1.0)[1],
                    0.0
                ]
            ) < 1e-12
        );
        let t = arc_tangent(*center, *normal, *radius, *start);
        assert!(t[1].abs() < 1e-15 && t[0] > 0.0, "start tangent {t:?}");
        // The arc following a line the other way (arc then line) is tuned at its end.
        let back: Vec<f64> = [
            rot([1.0, 1.0, 0.0], 1.0),
            rot([1.0, 0.0, 0.0], w),
            [0.0, 0.0, 0.0, 1.0],
            [-2.5, 0.0, 0.0, 1.0],
            [-5.0, 0.0, 0.0, 1.0],
        ]
        .iter()
        .flatten()
        .copied()
        .collect();
        let got = simplify(2, &[0.0, 0.0, 1.0, 1.0, 2.0, 2.0], &back, 1e-3).unwrap();
        let [Piece::Arc {
            end,
            center,
            normal,
            radius,
            ..
        }, Piece::Line { .. }] = got.as_slice()
        else {
            panic!("{got:?}")
        };
        assert!(dist(*end, [0.0; 3]) < 1e-12);
        let t = arc_tangent(*center, *normal, *radius, *end);
        assert!(t[1].abs() < 1e-15 && t[0] < 0.0, "end tangent {t:?}");
        // A real corner (45 degrees) is never tuned.
        let corner: Vec<f64> = [[-5.0, 5.0], [-2.5, 2.5], [0.0, 0.0]]
            .iter()
            .flat_map(|p| [p[0], p[1], 0.0, 1.0])
            .chain(
                rot([1.0, 0.0, 0.0], w)
                    .into_iter()
                    .chain(rot([1.0, 1.0, 0.0], 1.0)),
            )
            .collect();
        let got = simplify(2, &[0.0, 0.0, 1.0, 1.0, 2.0, 2.0], &corner, 1e-3).unwrap();
        let [_, Piece::Arc {
            start,
            center,
            normal,
            radius,
            ..
        }] = got.as_slice()
        else {
            panic!("{got:?}")
        };
        let t = arc_tangent(*center, *normal, *radius, *start);
        assert!(t[1].abs() > 1e-8, "a corner stays a corner {t:?}");
    }

    /// An exact quadratic rational quarter circle is already an arc: left alone. The
    /// same quarter as a cubic (degree-elevated, exactly) becomes a true arc.
    #[test]
    fn an_arc_in_cubic_form_becomes_a_true_arc() {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let q = [[1.0, 0.0, 0.0, 1.0], [w, w, 0.0, w], [0.0, 1.0, 0.0, 1.0]];
        let quad: Vec<f64> = q.iter().flatten().copied().collect();
        assert_eq!(simplify(2, &[0.0, 0.0, 1.0, 1.0], &quad, 1e-6), None);
        // Degree elevation 2 -> 3 of homogeneous points: Q0, (P0 + 2P1)/3, (2P1 + P2)/3, P2.
        let h = |i: usize| q[i];
        let mix = |a: [f64; 4], s: f64, b: [f64; 4], t: f64| {
            [0, 1, 2, 3].map(|k| (s * a[k] + t * b[k]) / 3.0)
        };
        let cubic: Vec<f64> = [
            h(0),
            mix(h(0), 1.0, h(1), 2.0),
            mix(h(1), 2.0, h(2), 1.0),
            h(2),
        ]
        .iter()
        .flatten()
        .copied()
        .collect();
        let got = simplify(3, &[0.0, 0.0, 0.0, 1.0, 1.0, 1.0], &cubic, 1e-6).unwrap();
        let [Piece::Arc {
            start,
            end,
            center,
            radius,
            closed,
            ..
        }] = got.as_slice()
        else {
            panic!("{got:?}")
        };
        assert!(dist(*start, [1.0, 0.0, 0.0]) < 1e-12 && dist(*end, [0.0, 1.0, 0.0]) < 1e-12);
        assert!(dist(*center, [0.0; 3]) < 1e-9 && (radius - 1.0).abs() < 1e-9 && !closed);
    }
}
