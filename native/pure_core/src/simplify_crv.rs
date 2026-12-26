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
