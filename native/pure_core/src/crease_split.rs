//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! One NURBS surface divided at its creases (`DivideAlongCreases`, #1582).
//!
//! A surface can only turn sharply along an interior knot of full multiplicity (the degree),
//! where it runs through a row of its own control points. Dividing there is exact: every
//! piece takes its own part of the control net and of the knots as they are, and two pieces
//! that meet share the same row. Nothing is inserted, fitted or sampled in a piece.
//!
//! Whether the surface turns at such a row is read from its two one-sided normals along the
//! row. OURS: they are compared at `2 * degree + 1` places in every knot span of the row, and
//! an angle above one degree anywhere is a kink, as `nurbs_kinks` has it for curves. A row
//! where the surface has no normal at all on one side counts as a kink.

use crate::nurbs_kinks::DEFAULT_COS_TOLERANCE;
use crate::srf_seam::Surface;

/// The control point rows where the surface can be divided, ascending: of direction U, of V.
pub type Rows = [Vec<usize>; 2];

fn valid(s: &Surface) -> bool {
    (0..2).all(|d| {
        let (order, count) = (s.order[d], s.count[d]);
        order >= 2 && count >= order && s.knots[d].len() == order + count - 2
    }) && s.cvs.len() == s.count[0] * s.count[1] * 4
        && s.cvs
            .iter()
            .chain(s.knots.iter().flatten())
            .all(|x| x.is_finite())
        && s.knots.iter().all(|k| k.windows(2).all(|w| w[0] <= w[1]))
}

/// Control point `k` of direction `dir`, `j` of the other one.
fn cv(s: &Surface, dir: usize, k: usize, j: usize) -> [f64; 4] {
    let at = 4 * if dir == 0 {
        k * s.count[1] + j
    } else {
        j * s.count[1] + k
    };
    std::array::from_fn(|i| s.cvs[at + i])
}

/// The interior rows of direction `dir` whose knot has multiplicity `degree`.
fn full_rows(s: &Surface, dir: usize) -> Vec<usize> {
    let (degree, count, knots) = (s.order[dir] - 1, s.count[dir], &s.knots[dir]);
    let (lo, hi) = (knots[degree - 1], knots[count - 1]);
    (1..count - 1)
        .filter(|&k| {
            let t = knots[k];
            t > lo && t < hi && knots[k - 1] < t && knots[k + degree - 1] == t
        })
        .collect()
}

/// Value and derivative at `t`, in span `span` (knot index), of the homogeneous curve `c`.
fn curve_at(order: usize, knots: &[f64], c: &[[f64; 4]], span: usize, t: f64) -> [[f64; 4]; 2] {
    let degree = order - 1;
    let mut d: Vec<[f64; 4]> = c[span + 1 - degree..=span + 1].to_vec();
    let mut slope = [0.0; 4];
    for r in 1..=degree {
        for j in (r..=degree).rev() {
            let lo = knots[span + j - degree];
            let hi = knots[span + 1 + j - r];
            let a = (t - lo) / (hi - lo);
            if r == degree {
                slope =
                    std::array::from_fn(|i| degree as f64 * (d[j][i] - d[j - 1][i]) / (hi - lo));
            }
            d[j] = std::array::from_fn(|i| (1.0 - a) * d[j - 1][i] + a * d[j][i]);
        }
    }
    [d[degree], slope]
}

/// The direction in space of the homogeneous derivative `d` at the homogeneous point `p`.
fn direction(p: [f64; 4], d: [f64; 4]) -> [f64; 3] {
    std::array::from_fn(|i| d[i] * p[3] - p[i] * d[3])
}

fn unit_normal(a: [f64; 3], b: [f64; 3]) -> Option<[f64; 3]> {
    let length = |v: [f64; 3]| v.iter().map(|x| x * x).sum::<f64>().sqrt();
    let n = [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ];
    let (size, l) = (length(a) * length(b), length(n));
    (l > 1e-12 * size && l.is_finite()).then(|| n.map(|x| x / l))
}

/// Does the surface turn by more than one degree across row `k` of direction `dir`?
fn kinks_at(s: &Surface, dir: usize, k: usize) -> bool {
    let other = 1 - dir;
    let (order, count, knots) = (s.order[other], s.count[other], &s.knots[other]);
    let row = |k: usize| -> Vec<[f64; 4]> { (0..count).map(|j| cv(s, dir, k, j)).collect() };
    let rows = [row(k - 1), row(k), row(k + 1)];
    let steps = 2 * (order - 1) + 1;
    let mut seen = false;
    for span in order - 2..count - 1 {
        let (a, b) = (knots[span], knots[span + 1]);
        if a >= b {
            continue;
        }
        for i in 0..steps {
            let t = a + (b - a) * i as f64 / (steps - 1) as f64;
            let at = |c: &[[f64; 4]]| curve_at(order, knots, c, span, t);
            let [before, [p, along], after] = [&rows[0], &rows[1], &rows[2]].map(|c| at(c));
            let along = direction(p, along);
            let across = |from: [f64; 4], to: [f64; 4]| {
                direction(p, std::array::from_fn(|i| to[i] - from[i]))
            };
            let left = unit_normal(across(before[0], p), along);
            let right = unit_normal(across(p, after[0]), along);
            if let (Some(l), Some(r)) = (left, right) {
                seen = true;
                if l[0] * r[0] + l[1] * r[1] + l[2] * r[2] < DEFAULT_COS_TOLERANCE {
                    return true;
                }
            }
        }
    }
    !seen
}

/// The rows to divide `s` at: those where it kinks (`kinks`), and those where it could be
/// divided and does not kink (`tangents`). `None` for malformed input.
pub fn crease_rows(s: &Surface, kinks: bool, tangents: bool) -> Option<Rows> {
    if !valid(s) {
        return None;
    }
    Some([0, 1].map(|dir| {
        let mut rows = full_rows(s, dir);
        rows.retain(|&k| if kinks_at(s, dir, k) { kinks } else { tangents });
        rows
    }))
}

/// The pieces of `s` between `rows`, those of one V strip after the other along V:
/// piece `(i, j)` is at `i * (rows[1].len() + 1) + j`. `rows` as [`crease_rows`] gives them.
pub fn divide(s: &Surface, rows: &Rows) -> Vec<Surface> {
    let spans = |dir: usize| -> Vec<(usize, usize)> {
        let mut ends = vec![0];
        ends.extend(&rows[dir]);
        ends.push(s.count[dir] - 1);
        ends.windows(2).map(|w| (w[0], w[1])).collect()
    };
    // A piece that runs from row a to row b has the knots from a's first to b's last.
    let knots = |dir: usize, (a, b): (usize, usize)| s.knots[dir][a..b + s.order[dir] - 1].to_vec();
    let mut out = Vec::new();
    for u in spans(0) {
        for v in spans(1) {
            out.push(Surface {
                order: s.order,
                count: [u.1 - u.0 + 1, v.1 - v.0 + 1],
                rational: s.rational,
                knots: [knots(0, u), knots(1, v)],
                cvs: (u.0..=u.1)
                    .flat_map(|i| (v.0..=v.1).flat_map(move |j| cv(s, 0, i, j)))
                    .collect(),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sheet from a profile of `[x, z]` points (weight 1) along U, 4 long in Y.
    fn sheet(order: usize, knots: &[f64], profile: &[[f64; 2]]) -> Surface {
        Surface {
            order: [order, 2],
            count: [profile.len(), 2],
            rational: false,
            knots: [knots.to_vec(), vec![0.0, 4.0]],
            cvs: (profile.iter())
                .flat_map(|[x, z]| [[*x, 0.0, *z, 1.0], [*x, 4.0, *z, 1.0]].concat())
                .collect(),
        }
    }

    fn turned(s: &Surface) -> Surface {
        Surface {
            order: [s.order[1], s.order[0]],
            count: [s.count[1], s.count[0]],
            rational: s.rational,
            knots: [s.knots[1].clone(), s.knots[0].clone()],
            cvs: (0..s.count[1])
                .flat_map(|j| (0..s.count[0]).flat_map(move |i| cv(s, 0, i, j)))
                .collect(),
        }
    }

    /// The surface point at `(u, v)`.
    fn point(s: &Surface, u: f64, v: f64) -> [f64; 3] {
        let span = |d: usize, t: f64| {
            (s.order[d] - 2..s.count[d] - 1)
                .rfind(|&k| s.knots[d][k] < s.knots[d][k + 1] && s.knots[d][k] <= t)
                .unwrap()
        };
        let across: Vec<[f64; 4]> = (0..s.count[0])
            .map(|i| {
                let row: Vec<_> = (0..s.count[1]).map(|j| cv(s, 0, i, j)).collect();
                curve_at(s.order[1], &s.knots[1], &row, span(1, v), v)[0]
            })
            .collect();
        let p = curve_at(s.order[0], &s.knots[0], &across, span(0, u), u)[0];
        [p[0] / p[3], p[1] / p[3], p[2] / p[3]]
    }

    /// Degree 2, a double knot at 1 (a kink) and at 2 (straight on), a single one at 3.
    fn folded() -> Surface {
        let knots = [0., 0., 1., 1., 2., 2., 3., 4., 4.];
        let profile = [
            [0., 0.],
            [1., 1.],
            [2., 0.], // turns here
            [3., 1.],
            [4., 1.], // level on both sides
            [6., 1.],
            [7., 0.],
            [8., 2.],
        ];
        sheet(3, &knots, &profile)
    }

    #[test]
    fn a_kink_and_a_smooth_row_are_told_apart_in_either_direction() {
        let s = folded();
        assert_eq!(crease_rows(&s, true, false).unwrap(), [vec![2], vec![]]);
        assert_eq!(crease_rows(&s, false, true).unwrap(), [vec![4], vec![]]);
        assert_eq!(crease_rows(&s, true, true).unwrap(), [vec![2, 4], vec![]]);
        assert_eq!(crease_rows(&s, false, false).unwrap(), [vec![], vec![]]);
        let t = turned(&s);
        assert_eq!(crease_rows(&t, true, false).unwrap(), [vec![], vec![2]]);
        assert_eq!(crease_rows(&t, true, true).unwrap(), [vec![], vec![2, 4]]);
    }

    #[test]
    fn the_pieces_are_the_same_surface_and_share_their_row() {
        for s in [folded(), turned(&folded())] {
            let rows = crease_rows(&s, true, true).unwrap();
            let pieces = divide(&s, &rows);
            assert_eq!(pieces.len(), 3);
            for p in &pieces {
                assert!(valid(p), "{p:?}");
                let (u, v) = (p.domain(0), p.domain(1));
                for i in 0..=8 {
                    for j in 0..=8 {
                        let u = u.0 + (u.1 - u.0) * i as f64 / 8.0;
                        let v = v.0 + (v.1 - v.0) * j as f64 / 8.0;
                        let (a, b) = (point(p, u, v), point(&s, u, v));
                        let d = (0..3).map(|k| (a[k] - b[k]).abs()).fold(0.0, f64::max);
                        assert!(d < 1e-14, "{d} at {u}, {v}");
                    }
                }
            }
            let dir = usize::from(s.count[0] == 2);
            let ends = |p: &Surface, k: usize| [cv(p, dir, k, 0), cv(p, dir, k, 1)];
            for w in pieces.windows(2) {
                assert_eq!(ends(&w[0], w[0].count[dir] - 1), ends(&w[1], 0));
            }
            assert_eq!(pieces[0].domain(dir), (0.0, 1.0));
            assert_eq!(pieces[2].domain(dir), (2.0, 4.0));
        }
    }

    /// A fold that opens along the row: flat at one end, sharp at the other.
    #[test]
    fn a_kink_at_one_end_of_the_row_only_is_a_kink() {
        let mut s = sheet(2, &[0., 1., 2.], &[[0., 0.], [1., 0.], [2., 0.]]);
        assert_eq!(crease_rows(&s, true, false).unwrap(), [vec![], vec![]]);
        assert_eq!(crease_rows(&s, false, true).unwrap(), [vec![1], vec![]]);
        let last = s.cvs.len() - 2;
        s.cvs[last] = 0.5;
        assert_eq!(crease_rows(&s, true, false).unwrap(), [vec![1], vec![]]);
        // Less than one degree is no kink; a surface that folds back on itself is one.
        s.cvs[last] = 0.01;
        assert_eq!(crease_rows(&s, true, false).unwrap(), [vec![], vec![]]);
        let back = sheet(2, &[0., 1., 2.], &[[0., 0.], [1., 0.], [0.5, 0.]]);
        assert_eq!(crease_rows(&back, true, false).unwrap(), [vec![1], vec![]]);
    }

    /// The quarter points of an exact circle are smooth although the weights change there.
    #[test]
    fn a_round_tube_has_smooth_rows_only() {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let ring = [
            [1., 0., 1.],
            [1., 1., w],
            [0., 1., 1.],
            [-1., 1., w],
            [-1., 0., 1.],
        ];
        let s = Surface {
            order: [3, 2],
            count: [5, 2],
            rational: true,
            knots: [vec![0., 0., 1., 1., 2., 2.], vec![0., 3.]],
            cvs: (ring.iter())
                .flat_map(|[x, y, w]| [[x * w, y * w, 0., *w], [x * w, y * w, 3. * w, *w]].concat())
                .collect(),
        };
        assert_eq!(crease_rows(&s, true, false).unwrap(), [vec![], vec![]]);
        assert_eq!(crease_rows(&s, true, true).unwrap(), [vec![2], vec![]]);
    }

    #[test]
    fn creases_both_ways_make_a_grid_of_pieces() {
        let z = |i: usize, j: usize| f64::from(u8::from(i == 1)) + f64::from(u8::from(j == 1));
        let s = Surface {
            order: [2, 2],
            count: [3, 3],
            rational: false,
            knots: [vec![0., 1., 2.], vec![0., 1., 2.]],
            cvs: (0..9)
                .flat_map(|k| [(k / 3) as f64, (k % 3) as f64, z(k / 3, k % 3), 1.0])
                .collect(),
        };
        let rows = crease_rows(&s, true, false).unwrap();
        assert_eq!(rows, [vec![1], vec![1]]);
        let pieces = divide(&s, &rows);
        let first = |p: &Surface| [p.cvs[0], p.cvs[1]];
        let at: Vec<_> = pieces.iter().map(first).collect();
        assert_eq!(at, [[0., 0.], [0., 1.], [1., 0.], [1., 1.]]);
    }

    #[test]
    fn malformed_input_is_refused() {
        let mut s = folded();
        s.cvs.pop();
        assert_eq!(crease_rows(&s, true, true), None);
        let mut s = folded();
        s.cvs[3] = f64::NAN;
        assert_eq!(crease_rows(&s, true, true), None);
        let mut s = folded();
        s.knots[0][1] = 9.0;
        assert_eq!(crease_rows(&s, true, true), None);
    }
}
