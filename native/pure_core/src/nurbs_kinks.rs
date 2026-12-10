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
}
