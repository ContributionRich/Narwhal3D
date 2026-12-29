//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! The weight of control points of a NURBS curve or surface (`Weight`, #1441).
//!
//! A control point `P` of weight `w` is stored as `(w*P, w)`, so a new weight scales all
//! four numbers and `P` stays where it is. A periodic direction repeats its first control
//! points at its end; a repeated one gets the weight too, or the shape would come apart at
//! the seam.
//!
//! OURS: the smallest and the largest weight.

/// The weights a control point can get.
pub const LEAST: f64 = 0.1;
pub const MOST: f64 = 10.0;

/// The rows and columns of control points; a curve has one column of order 1. The point
/// `(i, j)` is number `i * count[1] + j`. Knots are openNURBS's (`order + count - 2`).
pub struct Net<'a> {
    pub order: [usize; 2],
    pub count: [usize; 2],
    pub knots: [&'a [f64]; 2],
}

/// The homogeneous control points with the weight `w` on those numbered in `picked`, or
/// `None` for a weight outside the limits, a point that does not exist or malformed data.
pub fn with_weight(net: &Net, cvs: &[f64], picked: &[usize], w: f64) -> Option<Vec<f64>> {
    let [cu, cv] = net.count;
    let ok = |h: &[f64]| h[3] > 0.0 && h.iter().all(|x| x.is_finite());
    if !(LEAST..=MOST).contains(&w)
        || cu.checked_mul(cv)?.checked_mul(4)? != cvs.len()
        || !cvs.chunks_exact(4).all(ok)
        || picked.iter().any(|k| *k >= cu * cv)
    {
        return None;
    }
    let steps = [repeats(net, cvs, 0), repeats(net, cvs, 1)];
    let mut out = cvs.to_vec();
    for k in picked {
        let (i, j) = (k / cv, k % cv);
        for a in (i % steps[0]..cu).step_by(steps[0]) {
            for b in (j % steps[1]..cv).step_by(steps[1]) {
                let h = &mut out[4 * (a * cv + b)..][..4];
                let old = h[3];
                if old != w {
                    h[..3].iter_mut().for_each(|x| *x = *x / old * w);
                    h[3] = w;
                }
            }
        }
    }
    Some(out)
}

/// After how many rows (`d` 0) or columns (1) the control points repeat; their count when
/// that direction is not periodic.
pub(crate) fn repeats(net: &Net, cvs: &[f64], d: usize) -> usize {
    let (count, p, knots) = (net.count[d], net.order[d] - 1, net.knots[d]);
    if count <= p || knots.len() < p || p < 2 || knots[0] == knots[p - 1] {
        return count;
    }
    let step = count - p;
    let at = |i: usize, j: usize| {
        let k = if d == 0 {
            i * net.count[1] + j
        } else {
            j * net.count[1] + i
        };
        &cvs[4 * k..][..4]
    };
    let same = (0..p).all(|i| (0..net.count[1 - d]).all(|j| at(i, j) == at(i + step, j)));
    if same {
        step
    } else {
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nearest::Nurbs;

    fn plain(p: &[[f64; 3]]) -> Vec<f64> {
        p.iter().flat_map(|p| [p[0], p[1], p[2], 1.0]).collect()
    }

    fn curve<'a>(order: usize, count: usize, knots: &'a [f64]) -> Net<'a> {
        Net {
            order: [order, 1],
            count: [count, 1],
            knots: [knots, &[]],
        }
    }

    /// By hand: a square corner and the weight of a quarter circle.
    #[test]
    fn a_corner_becomes_an_exact_quarter_circle() {
        let cvs = plain(&[[3., 0., 7.], [3., 3., 7.], [0., 3., 7.]]);
        let knots = [0., 0., 1., 1.];
        let w = 0.5f64.sqrt();
        let out = with_weight(&curve(3, 3, &knots), &cvs, &[1], w).unwrap();
        assert_eq!(out[7], w);
        assert!(out[..4] == cvs[..4] && out[8..] == cvs[8..]);
        let c = Nurbs::new(3, &knots, &out, true).unwrap();
        for i in 0..=100 {
            let p = c.point(f64::from(i) / 100.0);
            let r = (p[0] * p[0] + p[1] * p[1]).sqrt();
            assert!(
                (r - 3.0).abs() < 1e-14 && (p[2] - 7.0).abs() < 1e-14,
                "{i}: {r}"
            );
        }
    }

    #[test]
    fn the_points_stay_and_the_same_weight_changes_nothing() {
        let mut cvs = plain(&[[0.1, 5., 3.], [1e6, 0.3, 2.], [4., 4., 4.], [7., 0., 1.]]);
        cvs[4..8].iter_mut().for_each(|x| *x *= 2.5);
        let knots = [0., 0., 0., 1., 1., 1.];
        let net = curve(4, 4, &knots);
        assert_eq!(with_weight(&net, &cvs, &[1], 2.5).unwrap(), cvs);
        assert_eq!(with_weight(&net, &cvs, &[0, 2, 3], 1.0).unwrap(), cvs);
        let out = with_weight(&net, &cvs, &[1, 3, 1], 0.3).unwrap();
        for (k, (a, b)) in cvs.chunks(4).zip(out.chunks(4)).enumerate() {
            assert_eq!(b[3], [1.0, 0.3, 1.0, 0.3][k]);
            for c in 0..3 {
                let (a, b) = (a[c] / a[3], b[c] / b[3]);
                assert!((a - b).abs() <= 1e-15 * a.abs(), "{k}");
            }
        }
    }

    /// A periodic curve stays closed: the point and the one that repeats it.
    #[test]
    fn a_repeated_point_gets_the_weight_too() {
        let ring = [
            [0., 0., 0.],
            [4., 0., 0.],
            [5., 3., 0.],
            [2., 6., 0.],
            [-1., 3., 0.],
        ];
        let p: Vec<[f64; 3]> = (0..8).map(|i| ring[i % 5]).collect();
        let knots: Vec<f64> = (-2..8).map(f64::from).collect();
        let cvs = plain(&p);
        for (k, both) in [(1, [1, 6]), (6, [1, 6]), (3, [3, 3])] {
            let out = with_weight(&curve(4, 8, &knots), &cvs, &[k], 4.0).unwrap();
            for i in 0..8 {
                assert_eq!(out[4 * i + 3] == 4.0, both.contains(&i), "{k} {i}");
            }
            let c = Nurbs::new(4, &knots, &out, true).unwrap();
            let (t0, t1) = c.domain();
            let (a, b) = (c.point(t0), c.point(t1));
            assert!((0..3).all(|c| (a[c] - b[c]).abs() < 1e-12));
        }
        // Ends that only look alike, on clamped knots, are two points.
        let knots = [0., 0., 0., 1., 2., 3., 4., 5., 5., 5.];
        let out = with_weight(&curve(4, 8, &knots), &cvs, &[1], 4.0).unwrap();
        assert_eq!(out[4 * 6 + 3], 1.0);
        // An open curve on such knots has no repeated point.
        let knots: Vec<f64> = (-2..8).map(f64::from).collect();
        let mut open = cvs.clone();
        open[4 * 7] += 1.0;
        let out = with_weight(&curve(4, 8, &knots), &open, &[1], 4.0).unwrap();
        assert_eq!(out[4 * 6 + 3], 1.0);
    }

    /// A surface that repeats its first two columns: one point of a row, and its copy.
    #[test]
    fn a_surface_point_is_found_by_row_and_column() {
        let (rows, columns) = (3, 6);
        let mut p = Vec::new();
        for i in 0..rows {
            for j in 0..columns {
                let j = f64::from(j % 4);
                p.push([f64::from(i), j, j * f64::from(i)]);
            }
        }
        let cvs = plain(&p);
        let (u, v) = ([0., 0., 1., 1.], [-1., 0., 1., 2., 3., 4., 5.]);
        let net = Net {
            order: [3, 3],
            count: [3, 6],
            knots: [&u, &v],
        };
        let out = with_weight(&net, &cvs, &[6 + 5], 3.0).unwrap();
        let heavy: Vec<usize> = (0..18).filter(|k| out[4 * k + 3] == 3.0).collect();
        assert_eq!(heavy, [6 + 1, 6 + 5]);
        // The same net turned: rows repeat.
        let turned: Vec<f64> = (0..6)
            .flat_map(|j| (0..3).map(move |i| i * 6 + j))
            .flat_map(|k: usize| cvs[4 * k..][..4].to_vec())
            .collect();
        let net = Net {
            order: [3, 3],
            count: [6, 3],
            knots: [&v, &u],
        };
        let out = with_weight(&net, &turned, &[1], 3.0).unwrap();
        let heavy: Vec<usize> = (0..18).filter(|k| out[4 * k + 3] == 3.0).collect();
        assert_eq!(heavy, [1, 4 * 3 + 1]);
    }

    #[test]
    fn limits_and_bad_input() {
        let cvs = plain(&[[0., 0., 0.], [1., 0., 0.]]);
        let net = curve(2, 2, &[0., 1.]);
        for w in [0.1, 1.0, 10.0] {
            assert!(with_weight(&net, &cvs, &[0], w).is_some(), "{w}");
        }
        for w in [11.0, 10.000001, 0.0999, 0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert!(with_weight(&net, &cvs, &[0], w).is_none(), "{w}");
        }
        assert!(with_weight(&net, &cvs, &[2], 2.0).is_none());
        assert!(with_weight(&net, &cvs[..4], &[0], 2.0).is_none());
        for (k, x) in [(3, 0.0), (7, -1.0), (4, f64::NAN)] {
            let mut bad = cvs.clone();
            bad[k] = x;
            assert!(with_weight(&net, &bad, &[0], 2.0).is_none());
        }
    }
}
