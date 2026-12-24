//! The kink parameters of one NURBS curve, for `Explode` (owner report #155).
//!
//! A single NURBS curve can hold several segments joined at kinks: an interior knot of
//! full multiplicity (the degree) where the curve passes through a control point, with
//! the tangent turning there. The reference documentation defines a kink as "a point
//! where a curve dramatically changes direction" and says `InsertKink` leaves "multiple
//! joined curves", so `Explode` takes such a curve apart at its kinks (DERIVED).
//!
//! Only full-multiplicity knots can be kinks, and only where the incoming and outgoing
//! control legs are not parallel. A circle's quarter points are double knots of a
//! degree-2 curve but tangent-continuous, so a circle has no kinks. Splitting at a
//! full-multiplicity knot is exact: each piece keeps its own control points and weights.
//!
//! Knots are openNURBS's (`order + cv_count - 2` values) and control points are
//! homogeneous `(x*w, y*w, z*w, w)`, as `narwhal3d/nurbs_data.py` returns them.

use crate::single_span::{insert_knot_once, multiplicity};

/// `ON_DEFAULT_ANGLE_TOLERANCE_COSINE`: cos(1 degree) to openNURBS's digits.
pub const DEFAULT_COS_TOLERANCE: f64 = 0.999_847_695_156_391_3;

fn euclid(cvs: &[f64], i: usize) -> Option<[f64; 3]> {
    let c = cvs.get(4 * i..4 * i + 4)?;
    if c[3] == 0.0 || !c[3].is_finite() {
        return None;
    }
    Some([c[0] / c[3], c[1] / c[3], c[2] / c[3]])
}

fn unit(a: [f64; 3], b: [f64; 3]) -> Option<[f64; 3]> {
    let d = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let n = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    (n > 0.0 && n.is_finite()).then(|| [d[0] / n, d[1] / n, d[2] / n])
}

/// The interior parameters where the curve kinks, ascending, or None for invalid input.
pub fn kink_parameters(order: usize, knots: &[f64], cvs: &[f64], cos_tol: f64) -> Option<Vec<f64>> {
    if order < 2 || !cvs.len().is_multiple_of(4) {
        return None;
    }
    let cv_count = cvs.len() / 4;
    let degree = order - 1;
    if cv_count < order || knots.len() != order + cv_count - 2 {
        return None;
    }
    let (lo, hi) = (knots[degree - 1], knots[cv_count - 1]);
    let mut out = Vec::new();
    let mut k = degree;
    while k < cv_count - 1 {
        let t = knots[k];
        let mut m = 1;
        while k + m < knots.len() && knots[k + m] == t {
            m += 1;
        }
        if t > lo && t < hi {
            if m > degree {
                out.push(t); // a positional break: always a separate piece
            } else if m == degree {
                // The curve passes through CV k; its legs give the one-sided tangents.
                let (p0, p1, p2) = (euclid(cvs, k - 1)?, euclid(cvs, k)?, euclid(cvs, k + 1)?);
                match (unit(p0, p1), unit(p1, p2)) {
                    (Some(a), Some(b)) => {
                        if a[0] * b[0] + a[1] * b[1] + a[2] * b[2] < cos_tol {
                            out.push(t);
                        }
                    }
                    _ => out.push(t), // a collapsed leg has no tangent to continue
                }
            }
        }
        k += m;
    }
    Some(out)
}

/// What [`insert_kink`] or [`insert_control_point`] did at a parameter. The parameter is the one used: a parameter
/// within rounding of a knot is that knot.
#[derive(Clone, Debug, PartialEq)]
pub enum InsertedKink {
    /// The same curve with the knot at `t` raised ([`insert_kink`]: to multiplicity
    /// `degree`; [`insert_control_point`]: by one): its new knots and homogeneous control
    /// points.
    Inserted {
        t: f64,
        knots: Vec<f64>,
        cvs: Vec<f64>,
    },
    /// The knot at this parameter already has multiplicity `degree` or more.
    AlreadySharp(f64),
    /// The parameter is an end of the domain (or outside it), where no knot can go.
    AtEnd(f64),
}

/// Makes `t` a kink (`InsertKink`, #1209): exact knot insertion raises the knot there to
/// multiplicity `degree`, so the curve passes through a control point of its own at `t`
/// that can be moved to make a corner. Shape, degree and domain stay the same. `None` for
/// malformed input.
///
/// OURS: a parameter closer than `sqrt(f64::EPSILON)` of the domain to a knot or an end
/// counts as that knot or end, so a point picked on a kink finds the kink.
pub fn insert_kink(
    order: usize,
    knots: &[f64],
    cvs: &[f64],
    rational: bool,
    t: f64,
) -> Option<InsertedKink> {
    raise_knot(order, knots, cvs, rational, t, order.saturating_sub(1))
}

/// One more control point (`InsertControlPoint`, #1290): the knot at `t` is inserted once,
/// exactly, so the shape, degree and domain stay the same. Where the knot already has
/// multiplicity `degree` the curve passes through a control point and takes no other
/// (`AlreadySharp`). Parameters near a knot or an end count as in [`insert_kink`].
pub fn insert_control_point(
    order: usize,
    knots: &[f64],
    cvs: &[f64],
    rational: bool,
    t: f64,
) -> Option<InsertedKink> {
    raise_knot(order, knots, cvs, rational, t, 1)
}

/// Inserts the knot at `t` up to `times` times, to multiplicity `degree` at most.
fn raise_knot(
    order: usize,
    knots: &[f64],
    cvs: &[f64],
    rational: bool,
    t: f64,
    times: usize,
) -> Option<InsertedKink> {
    let (t0, t1) = crate::nearest::Nurbs::new(order, knots, cvs, rational)?.domain();
    if !t.is_finite() || t1 <= t0 {
        return None;
    }
    let near = f64::EPSILON.sqrt() * (t1 - t0);
    for end in [t0, t1] {
        if (t - end).abs() <= near {
            return Some(InsertedKink::AtEnd(end));
        }
    }
    if t < t0 || t > t1 {
        return Some(InsertedKink::AtEnd(t));
    }
    let gap = |k: &f64| (k - t).abs();
    let t = knots
        .iter()
        .copied()
        .filter(|k| gap(k) <= near)
        .min_by(|a, b| gap(a).total_cmp(&gap(b)))
        .unwrap_or(t);
    let degree = order - 1;
    // The textbook knot vector: openNURBS omits the first and last knot.
    let mut full = Vec::with_capacity(knots.len() + 2 + degree);
    full.push(knots[0]);
    full.extend_from_slice(knots);
    full.push(knots[knots.len() - 1]);
    let held = multiplicity(&full, t);
    if held >= degree {
        return Some(InsertedKink::AlreadySharp(t));
    }
    let mut points: Vec<[f64; 4]> = cvs
        .chunks_exact(4)
        .map(|h| [h[0], h[1], h[2], h[3]])
        .collect();
    for _ in 0..times.min(degree - held) {
        insert_knot_once(degree, &mut full, &mut points, t);
    }
    if !rational {
        // Averages of ones can round; a non-rational curve's weights are exactly 1.
        points.iter_mut().for_each(|p| p[3] = 1.0);
    }
    Some(InsertedKink::Inserted {
        t,
        knots: full[1..full.len() - 1].to_vec(),
        cvs: points.concat(),
    })
}

/// C ABI for [`kink_parameters`]. Writes the count to `count` and up to `capacity`
/// parameters to `out`. Returns 0, -3 when `out` is too small (count still written), or
/// -1 for a null/invalid span or a malformed curve.
///
/// # Safety
///
/// `knots`/`cvs` must reference `knot_count`/`cv_doubles` readable doubles, `out`
/// `capacity` writable doubles and `count` one writable `usize`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_nurbs_kink_parameters_v1(
    order: usize,
    knots: *const f64,
    knot_count: usize,
    cvs: *const f64,
    cv_doubles: usize,
    cos_tol: f64,
    out: *mut f64,
    capacity: usize,
    count: *mut usize,
) -> i32 {
    if count.is_null() || !(count as usize).is_multiple_of(std::mem::align_of::<usize>()) {
        return -1;
    }
    let (Some(knots), Some(cvs)) = (unsafe { crate::checked_slice(knots, knot_count) }, unsafe {
        crate::checked_slice(cvs, cv_doubles)
    }) else {
        return -1;
    };
    let Some(params) = kink_parameters(order, knots, cvs, cos_tol) else {
        return -1;
    };
    unsafe { *count = params.len() };
    if params.len() > capacity {
        return -3;
    }
    let Some(dst) = (unsafe { crate::checked_slice_mut(out, params.len()) }) else {
        return -1;
    };
    dst.copy_from_slice(&params);
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(p: &[[f64; 3]], w: &[f64]) -> Vec<f64> {
        p.iter()
            .zip(w)
            .flat_map(|(p, &w)| [p[0] * w, p[1] * w, p[2] * w, w])
            .collect()
    }

    #[test]
    fn degree_two_corner_is_a_kink_and_straight_join_is_not() {
        // Two straight degree-2 spans meeting at (1,0) turning 90 degrees, then a
        // collinear continuation at (1,1).
        let p = [
            [0., 0., 0.],
            [0.5, 0., 0.],
            [1., 0., 0.],
            [1., 0.5, 0.],
            [1., 1., 0.],
            [1., 1.5, 0.],
            [1., 2., 0.],
        ];
        let knots = [0., 0., 1., 1., 2., 2., 3., 3.];
        let got = kink_parameters(3, &knots, &h(&p, &[1.; 7]), DEFAULT_COS_TOLERANCE).unwrap();
        assert_eq!(got, vec![1.0]);
    }

    #[test]
    fn rational_circle_has_no_kinks() {
        let s = std::f64::consts::FRAC_1_SQRT_2;
        let p = [
            [1., 0., 0.],
            [1., 1., 0.],
            [0., 1., 0.],
            [-1., 1., 0.],
            [-1., 0., 0.],
            [-1., -1., 0.],
            [0., -1., 0.],
            [1., -1., 0.],
            [1., 0., 0.],
        ];
        let w = [1., s, 1., s, 1., s, 1., s, 1.];
        let knots = [0., 0., 1., 1., 2., 2., 3., 3., 4., 4.];
        let got = kink_parameters(3, &knots, &h(&p, &w), DEFAULT_COS_TOLERANCE).unwrap();
        assert!(got.is_empty(), "{got:?}");
    }

    #[test]
    fn arc_meeting_a_line_tangentially_is_not_a_kink_but_corner_is() {
        let s = std::f64::consts::FRAC_1_SQRT_2;
        // line (-1,0)->(0,0) then quarter arc centred (0,1) to (1,1), then turn down.
        let p = [
            [-1., 0., 0.],
            [-0.5, 0., 0.],
            [0., 0., 0.],
            [1., 0., 0.],
            [1., 1., 0.],
            [1., 0.5, 0.],
            [1., 0., 0.],
        ];
        let w = [1., 1., 1., s, 1., 1., 1.];
        let knots = [0., 0., 1., 1., 2., 2., 3., 3.];
        let got = kink_parameters(3, &knots, &h(&p, &w), DEFAULT_COS_TOLERANCE).unwrap();
        assert_eq!(got, vec![2.0]);
    }

    #[test]
    fn malformed_input_is_refused() {
        assert!(kink_parameters(3, &[0., 0., 1.], &[0.; 12], DEFAULT_COS_TOLERANCE).is_none());
        assert!(kink_parameters(1, &[], &[0.; 4], DEFAULT_COS_TOLERANCE).is_none());
    }

    /// The kinked curve, checked to be the same curve at 101 parameters of one domain.
    fn kinked(
        order: usize,
        knots: &[f64],
        cvs: &[f64],
        rational: bool,
        t: f64,
    ) -> (f64, Vec<f64>, Vec<f64>) {
        use crate::nearest::Nurbs;
        let Some(InsertedKink::Inserted {
            t,
            knots: k,
            cvs: v,
        }) = insert_kink(order, knots, cvs, rational, t)
        else {
            panic!("no kink inserted at {t}");
        };
        let a = Nurbs::new(order, knots, cvs, rational).unwrap();
        let b = Nurbs::new(order, &k, &v, rational).unwrap();
        assert_eq!(a.domain(), b.domain());
        let (t0, t1) = a.domain();
        for i in 0..=100 {
            let s = t0 + (t1 - t0) * f64::from(i) / 100.0;
            let (p, q) = (a.point(s), b.point(s));
            assert!(
                (0..3).all(|c| (p[c] - q[c]).abs() < 1e-9),
                "{s}: {p:?} {q:?}"
            );
        }
        assert_eq!(k.iter().filter(|x| **x == t).count(), order - 1);
        (t, k, v)
    }

    fn assert_near(got: &[f64], want: &[f64]) {
        assert_eq!(got.len(), want.len());
        assert!(
            got.iter().zip(want).all(|(g, w)| (g - w).abs() < 1e-12),
            "{got:?} is not {want:?}"
        );
    }

    const ARCH: [[f64; 3]; 4] = [[0., 0., 0.], [0., 6., 0.], [6., 6., 0.], [6., 0., 0.]];

    // Expected control points by hand: halving a Bezier curve averages neighbouring
    // control points, then those averages, until one point is left.
    #[test]
    fn a_kink_in_a_cubic_gets_hand_derived_control_points() {
        let cvs = h(&ARCH, &[1.; 4]);
        let (t, knots, got) = kinked(4, &[0., 0., 0., 1., 1., 1.], &cvs, false, 0.5);
        assert_eq!(t, 0.5);
        assert_eq!(knots, [0., 0., 0., 0.5, 0.5, 0.5, 1., 1., 1.]);
        let want = [
            [0., 0., 0.],
            [0., 3., 0.],
            [1.5, 4.5, 0.],
            [3., 4.5, 0.],
            [4.5, 4.5, 0.],
            [6., 3., 0.],
            [6., 0., 0.],
        ];
        assert_near(&got, &h(&want, &[1.; 7]));
        assert!(got.chunks_exact(4).all(|p| p[3] == 1.0));
        // Moving the new control point turns the smooth point into a real corner.
        let mut corner = got.clone();
        corner[13] += 3.0;
        let kinks = |cvs: &[f64]| kink_parameters(4, &knots, cvs, DEFAULT_COS_TOLERANCE).unwrap();
        assert!(kinks(&got).is_empty());
        assert_eq!(kinks(&corner), [0.5]);
    }

    #[test]
    fn a_kink_halves_a_rational_quarter_circle_exactly() {
        // Homogeneous (1, 0, 1), (w, w, w), (0, 1, 1) halved: the new points are the
        // averages of neighbours, and the middle one is on the circle at 45 degrees.
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let cvs = h(&[[1., 0., 0.], [1., 1., 0.], [0., 1., 0.]], &[1., w, 1.]);
        let (_, _, got) = kinked(3, &[0., 0., 1., 1.], &cvs, true, 0.5);
        let m = (1.0 + w) / 2.0;
        assert_near(&got[4..8], &[m, w / 2.0, 0., m]);
        assert_near(&got[12..16], &[w / 2.0, m, 0., m]);
        assert_near(&got[8..12], &[w * m, w * m, 0., m]);
    }

    #[test]
    fn a_knot_already_there_is_raised_not_doubled() {
        // A cubic with one simple knot at 1: two more make it full.
        let p = [
            [0., 0., 0.],
            [1., 4., 0.],
            [3., 5., 1.],
            [6., 1., 2.],
            [8., 0., 0.],
        ];
        let cvs = h(&p, &[1.; 5]);
        let knots = [0., 0., 0., 1., 3., 3., 3.];
        let (t, got, _) = kinked(4, &knots, &cvs, false, 1.0 + 1e-12);
        assert_eq!(t, 1.0, "rounding of the picked parameter finds the knot");
        assert_eq!(got, [0., 0., 0., 1., 1., 1., 3., 3., 3.]);
        kinked(4, &knots, &cvs, false, 2.2);
    }

    #[test]
    fn a_kink_goes_into_a_periodic_curve_near_its_start() {
        let p: Vec<[f64; 3]> = (0..7).map(|i| ARCH[i % 4]).collect();
        let knots: Vec<f64> = (-2..7).map(f64::from).collect();
        for t in [0.25, 1.0, 3.75] {
            kinked(4, &knots, &h(&p, &[1.; 7]), false, t);
        }
    }

    /// One knot more each time, up to the degree: the same curve, polynomial, rational and
    /// periodic, checked at 200 parameters.
    #[test]
    fn a_control_point_is_added_one_at_a_time() {
        use crate::nearest::Nurbs;
        let knots = [0., 0., 0., 1., 3., 3., 3.];
        let points = [ARCH[0], ARCH[1], [3., 5., 1.], ARCH[2], ARCH[3]];
        let loop_points: Vec<[f64; 3]> = (0..7).map(|i| ARCH[i % 4]).collect();
        let loop_knots: Vec<f64> = (-2..7).map(f64::from).collect();
        for (knots, cvs, rational, t) in [
            (&knots[..], h(&points, &[1.; 5]), false, 2.2),
            (&knots[..], h(&points, &[1., 2., 0.5, 3., 1.]), true, 0.4),
            (&loop_knots[..], h(&loop_points, &[1.; 7]), false, 0.25),
        ] {
            let first = Nurbs::new(4, knots, &cvs, rational).unwrap();
            let (mut k, mut v) = (knots.to_vec(), cvs.clone());
            for added in 1..=3 {
                let Some(InsertedKink::Inserted { knots, cvs, .. }) =
                    insert_control_point(4, &k, &v, rational, t)
                else {
                    panic!("no control point inserted at {t}")
                };
                assert_eq!(cvs.len(), v.len() + 4);
                assert_eq!(knots.iter().filter(|x| **x == t).count(), added);
                let now = Nurbs::new(4, &knots, &cvs, rational).unwrap();
                assert_eq!(first.domain(), now.domain());
                let (t0, t1) = first.domain();
                for i in 0..200 {
                    let s = t0 + (t1 - t0) * f64::from(i) / 199.0;
                    let (p, q) = (first.point(s), now.point(s));
                    assert!((0..3).all(|c| (p[c] - q[c]).abs() < 1e-9), "{s}");
                }
                (k, v) = (knots, cvs);
            }
            let full = insert_control_point(4, &k, &v, rational, t);
            assert_eq!(full, Some(InsertedKink::AlreadySharp(t)));
        }
    }

    #[test]
    fn a_full_knot_and_the_ends_are_reported() {
        let cvs = h(&ARCH, &[1.; 4]);
        let ends = [0., 0., 0., 1., 1., 1.];
        let (_, knots, got) = kinked(4, &ends, &cvs, false, 0.5);
        for t in [0.5, 0.5 - 1e-12, 0.5 + 1e-12] {
            let again = insert_kink(4, &knots, &got, false, t);
            assert_eq!(again, Some(InsertedKink::AlreadySharp(0.5)));
        }
        for (t, end) in [(0., 0.), (1e-12, 0.), (1., 1.), (1. - 1e-12, 1.), (2., 2.)] {
            let at = insert_kink(4, &ends, &cvs, false, t);
            assert_eq!(at, Some(InsertedKink::AtEnd(end)));
        }
        assert_eq!(insert_kink(4, &ends[1..], &cvs, false, 0.5), None);
        assert_eq!(insert_kink(4, &ends, &cvs, false, f64::NAN), None);
    }
}
