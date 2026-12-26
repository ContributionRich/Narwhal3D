// SPDX-License-Identifier: GPL-3.0-or-later
//! Smash (#1432), the APPROXIMATE route for a curved untrimmed surface: the surface laid
//! flat by a map that keeps lengths along its middle U isocurve and along every V
//! isocurve, so a developable surface ruled along V (a cylinder cut along its seam, a
//! plane) comes out undistorted and a doubly curved one (a sphere) does not. The result
//! is a planar NURBS surface through a grid of mapped points; how far it is off is
//! MEASURED and returned (area and edge lengths), never hidden.
//!
//! `approx` by necessity: a doubly curved surface has no flat isometric image. Planar
//! faces never come here -- the host moves them flat exactly. OURS: the map, the
//! `SAMPLES` grid, degree 3 interpolation.
use crate::srf_extend::Surface;
use crate::srf_pt_grid::{interpolate_grid, GridError};

type P3 = [f64; 3];

/// Grid points per direction.
pub const SAMPLES: usize = 25;
/// Spans each length integral is cut into, and Gauss points per span.
const SPANS: usize = 64;
const GAUSS: [(f64, f64); 4] = [
    (-0.861_136_311_594_052_6, 0.347_854_845_137_453_9),
    (-0.339_981_043_584_856_3, 0.652_145_154_862_546_1),
    (0.339_981_043_584_856_3, 0.652_145_154_862_546_1),
    (0.861_136_311_594_052_6, 0.347_854_845_137_453_9),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// Data openNURBS would not accept.
    Invalid,
    /// The flat grid could not be interpolated (a degenerate surface).
    Grid,
}

/// The flat surface and its measured distortion.
#[derive(Clone, Debug, PartialEq)]
pub struct Flat {
    /// On the world XY plane (every control point at z = 0), its U and V the source's.
    pub surface: Surface,
    pub area_before: f64,
    pub area_after: f64,
    /// The largest change of a boundary edge's length, as a part of the longest edge.
    pub edge_error: f64,
}

impl Flat {
    /// The area change as a part of the source's area.
    pub fn area_error(&self) -> f64 {
        (self.area_after - self.area_before).abs() / self.area_before.max(f64::MIN_POSITIVE)
    }
}

fn valid(s: &Surface) -> bool {
    (0..2).all(|d| {
        s.order[d] >= 2
            && s.count[d] >= s.order[d]
            && s.knots[d].len() == s.order[d] + s.count[d] - 2
            && s.knots[d].windows(2).all(|w| w[0] <= w[1])
    }) && s.cvs.len() == s.count[0] * s.count[1] * 4
        && s.cvs.iter().all(|v| v.is_finite())
        && (0..s.count[0] * s.count[1]).all(|k| s.cvs[k * 4 + 3] > 0.0)
}

/// openNURBS knots with the two phantom end knots: a full clamped vector.
fn full(knots: &[f64]) -> Vec<f64> {
    let mut k = Vec::with_capacity(knots.len() + 2);
    k.push(knots[0]);
    k.extend_from_slice(knots);
    k.push(knots[knots.len() - 1]);
    k
}

/// Basis values and first derivatives of degree `p` at `t` (Piegl & Tiller A2.2/A2.3) and
/// the span start index.
fn basis(k: &[f64], p: usize, n: usize, t: f64) -> (usize, Vec<f64>, Vec<f64>) {
    let mut span = p;
    while span < n - 1 && t >= k[span + 1] {
        span += 1;
    }
    let mut ndu = vec![vec![0.0; p + 1]; p + 1];
    let mut left = vec![0.0; p + 1];
    let mut right = vec![0.0; p + 1];
    ndu[0][0] = 1.0;
    for j in 1..=p {
        left[j] = t - k[span + 1 - j];
        right[j] = k[span + j] - t;
        let mut saved = 0.0;
        for r in 0..j {
            ndu[j][r] = right[r + 1] + left[j - r];
            let tmp = ndu[r][j - 1] / ndu[j][r];
            ndu[r][j] = saved + right[r + 1] * tmp;
            saved = left[j - r] * tmp;
        }
        ndu[j][j] = saved;
    }
    let value: Vec<f64> = (0..=p).map(|j| ndu[j][p]).collect();
    let deriv: Vec<f64> = (0..=p)
        .map(|r| {
            let mut d = 0.0;
            if r >= 1 {
                d += ndu[r - 1][p - 1] / ndu[p][r - 1];
            }
            if r < p {
                d -= ndu[r][p - 1] / ndu[p][r];
            }
            d * p as f64
        })
        .collect();
    (span - p, value, deriv)
}

struct Eval<'a> {
    s: &'a Surface,
    k: [Vec<f64>; 2],
}

impl<'a> Eval<'a> {
    fn new(s: &'a Surface) -> Self {
        Eval {
            s,
            k: [full(&s.knots[0]), full(&s.knots[1])],
        }
    }

    fn domain(&self, d: usize) -> [f64; 2] {
        let s = self.s;
        [s.knots[d][s.order[d] - 2], s.knots[d][s.count[d] - 1]]
    }

    /// Point and first partial derivatives at `(u, v)`.
    fn jet(&self, u: f64, v: f64) -> [P3; 3] {
        let s = self.s;
        let (iu, nu, du) = basis(&self.k[0], s.order[0] - 1, s.count[0], u);
        let (iv, nv, dv) = basis(&self.k[1], s.order[1] - 1, s.count[1], v);
        let mut a = [[0.0; 4]; 3];
        for (a_, (bu, bv)) in a.iter_mut().zip([(&nu, &nv), (&du, &nv), (&nu, &dv)]) {
            for (i, wu) in bu.iter().enumerate() {
                for (j, wv) in bv.iter().enumerate() {
                    let at = ((iu + i) * s.count[1] + iv + j) * 4;
                    for (x, cv) in a_.iter_mut().zip(&s.cvs[at..at + 4]) {
                        *x += wu * wv * cv;
                    }
                }
            }
        }
        let w = a[0][3];
        let p = [a[0][0] / w, a[0][1] / w, a[0][2] / w];
        let d = |x: &[f64; 4]| [0, 1, 2].map(|c| (x[c] - x[3] * p[c]) / w);
        [p, d(&a[1]), d(&a[2])]
    }
}

fn norm(a: P3) -> f64 {
    (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt()
}

/// The integral of `f` over `a..b` (Gauss over `SPANS` spans; signed).
fn integral(a: f64, b: f64, f: impl Fn(f64) -> f64) -> f64 {
    let h = (b - a) / SPANS as f64;
    let mut sum = 0.0;
    for k in 0..SPANS {
        let m = a + h * (k as f64 + 0.5);
        for (x, w) in GAUSS {
            sum += w * f(m + 0.5 * h * x);
        }
    }
    sum * 0.5 * h
}

fn area(e: &Eval) -> f64 {
    let [u0, u1] = e.domain(0);
    let [v0, v1] = e.domain(1);
    integral(u0, u1, |u| {
        integral(v0, v1, |v| {
            let [_, a, b] = e.jet(u, v);
            norm([
                a[1] * b[2] - a[2] * b[1],
                a[2] * b[0] - a[0] * b[2],
                a[0] * b[1] - a[1] * b[0],
            ])
        })
    })
    .abs()
}

/// The lengths of the four boundary edges: v = v0, v = v1, u = u0, u = u1.
fn edges(e: &Eval) -> [f64; 4] {
    let [u0, u1] = e.domain(0);
    let [v0, v1] = e.domain(1);
    let along_u = |v: f64| integral(u0, u1, |u| norm(e.jet(u, v)[1])).abs();
    let along_v = |u: f64| integral(v0, v1, |v| norm(e.jet(u, v)[2])).abs();
    [along_u(v0), along_u(v1), along_v(u0), along_v(u1)]
}

/// `s` laid flat (see the module notes), with its measured distortion.
pub fn smash(s: &Surface) -> Result<Flat, Refused> {
    if !valid(s) {
        return Err(Refused::Invalid);
    }
    let e = Eval::new(s);
    let [u0, u1] = e.domain(0);
    let [v0, v1] = e.domain(1);
    if !(u1 > u0 && v1 > v0) {
        return Err(Refused::Invalid);
    }
    let n = SAMPLES;
    let at = |a: f64, b: f64, k: usize| a + (b - a) * k as f64 / (n - 1) as f64;
    let vm = 0.5 * (v0 + v1);
    // x: length along the middle U isocurve; y: signed length along each V isocurve.
    let mut x = vec![0.0; n];
    for i in 1..n {
        let (a, b) = (at(u0, u1, i - 1), at(u0, u1, i));
        x[i] = x[i - 1] + integral(a, b, |u| norm(e.jet(u, vm)[1]));
    }
    let mut points = vec![[0.0; 3]; n * n];
    for i in 0..n {
        let u = at(u0, u1, i);
        for j in 0..n {
            let v = at(v0, v1, j);
            let y = integral(vm, v, |t| norm(e.jet(u, t)[2]));
            points[j * n + i] = [x[i], y, 0.0];
        }
    }
    let grid = interpolate_grid(&points, [n, n], [3, 3], [false, false]).map_err(|e| match e {
        GridError::Count | GridError::Degree => Refused::Invalid,
        _ => Refused::Grid,
    })?;
    // openNURBS form: knots without the end phantoms, homogeneous CVs (weights 1), and the
    // source's own parameter domain kept by an affine knot map.
    let remap = |d: usize, k: &[f64]| {
        let (lo, hi) = (k[0], k[k.len() - 1]);
        let [a, b] = e.domain(d);
        k[1..k.len() - 1]
            .iter()
            .map(|t| a + (b - a) * (t - lo) / (hi - lo))
            .collect::<Vec<f64>>()
    };
    let surface = Surface {
        order: [grid.degree[0] + 1, grid.degree[1] + 1],
        count: grid.count,
        knots: [remap(0, &grid.knots[0]), remap(1, &grid.knots[1])],
        cvs: grid
            .poles
            .iter()
            .flat_map(|p| [p[0], p[1], 0.0, 1.0])
            .collect(),
        rational: false,
    };
    let out = Eval::new(&surface);
    let (before, after) = (edges(&e), edges(&out));
    let longest = before.iter().copied().fold(f64::MIN_POSITIVE, f64::max);
    let edge_error = (0..4)
        .map(|k| (after[k] - before[k]).abs())
        .fold(0.0, f64::max)
        / longest;
    Ok(Flat {
        area_before: area(&e),
        area_after: area(&out),
        edge_error,
        surface,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::{FRAC_1_SQRT_2, PI};

    /// A full circle of radius `r` in XY: 9 rational degree-2 points (x, y, w).
    fn circle(r: f64) -> Vec<(f64, f64, f64)> {
        let w = FRAC_1_SQRT_2;
        [
            (1., 0., 1.),
            (1., 1., w),
            (0., 1., 1.),
            (-1., 1., w),
            (-1., 0., 1.),
            (-1., -1., w),
            (0., -1., 1.),
            (1., -1., w),
            (1., 0., 1.),
        ]
        .iter()
        .map(|&(x, y, w)| (x * r, y * r, w))
        .collect()
    }

    const CIRCLE_KNOTS: [f64; 10] = [0., 0., 1., 1., 2., 2., 3., 3., 4., 4.];

    fn cylinder(r: f64, h: f64) -> Surface {
        let mut cvs = Vec::new();
        for (x, y, w) in circle(r) {
            for z in [0.0, h] {
                cvs.extend([x * w, y * w, z * w, w]);
            }
        }
        Surface {
            order: [3, 2],
            count: [9, 2],
            knots: [CIRCLE_KNOTS.to_vec(), vec![0., h]],
            cvs,
            rational: true,
        }
    }

    /// The upper half of a radius-`r` sphere: U the circle, V a quarter arc equator->pole.
    fn hemisphere(r: f64) -> Surface {
        let w = FRAC_1_SQRT_2;
        let arc = [(1.0, 0.0, 1.0), (1.0, 1.0, w), (0.0, 1.0, 1.0)];
        let mut cvs = Vec::new();
        for (x, y, wu) in circle(1.0) {
            for (s, z, wv) in arc {
                let wt = wu * wv;
                cvs.extend([x * s * r * wt, y * s * r * wt, z * r * wt, wt]);
            }
        }
        Surface {
            order: [3, 3],
            count: [9, 3],
            knots: [CIRCLE_KNOTS.to_vec(), vec![0., 0., 1., 1.]],
            cvs,
            rational: true,
        }
    }

    fn corner_span(f: &Flat) -> [f64; 2] {
        let xs = f.surface.cvs.chunks(4).map(|c| c[0]);
        let ys = f.surface.cvs.chunks(4).map(|c| c[1]);
        let span = |v: Vec<f64>| {
            v.iter().copied().fold(f64::NEG_INFINITY, f64::max)
                - v.iter().copied().fold(f64::INFINITY, f64::min)
        };
        [span(xs.collect()), span(ys.collect())]
    }

    #[test]
    fn a_cylinder_side_unrolls_to_its_exact_rectangle() {
        let f = smash(&cylinder(1.0, 2.0)).unwrap();
        assert!((f.area_before - 4.0 * PI).abs() < 1e-9, "{}", f.area_before);
        assert!((f.area_after - 4.0 * PI).abs() < 1e-9, "{}", f.area_after);
        assert!(f.edge_error < 1e-9, "{}", f.edge_error);
        let [w, h] = corner_span(&f);
        assert!(
            (w - 2.0 * PI).abs() < 1e-9 && (h - 2.0).abs() < 1e-9,
            "{w} x {h}"
        );
        assert!(f.surface.cvs.chunks(4).all(|c| c[2] == 0.0), "planar");
    }

    #[test]
    fn a_plane_keeps_its_area_and_edges() {
        let plane = Surface {
            order: [2, 2],
            count: [2, 2],
            knots: [vec![0., 1.], vec![0., 1.]],
            cvs: vec![
                0., 0., 0., 1., 0., 0., 3., 1., 4., 0., 0., 1., 4., 0., 3., 1.,
            ],
            rational: false,
        };
        let f = smash(&plane).unwrap();
        assert!((f.area_before - 12.0).abs() < 1e-12 && (f.area_after - 12.0).abs() < 1e-12);
        assert!(f.edge_error < 1e-12);
    }

    #[test]
    fn a_hemisphere_comes_out_flat_but_measurably_distorted() {
        let f = smash(&hemisphere(1.0)).unwrap();
        assert!((f.area_before - 2.0 * PI).abs() < 1e-9, "{}", f.area_before);
        assert!(f.surface.cvs.chunks(4).all(|c| c[2] == 0.0), "planar");
        assert!(
            f.area_error() > 1e-3,
            "a sphere cannot flatten isometrically: {f:?}"
        );
        assert!(f.edge_error > 1e-3, "the pole edge grows: {}", f.edge_error);
        // The middle U isocurve (latitude 45 degrees) keeps its length exactly.
        let [w, _] = corner_span(&f);
        assert!((w - 2.0 * PI * FRAC_1_SQRT_2).abs() < 1e-9, "{w}");
    }

    #[test]
    fn invalid_data_is_refused() {
        let mut s = cylinder(1.0, 2.0);
        s.cvs.pop();
        assert_eq!(smash(&s), Err(Refused::Invalid));
        let mut s = cylinder(1.0, 2.0);
        s.cvs[3] = -1.0;
        assert_eq!(smash(&s), Err(Refused::Invalid));
    }
}
