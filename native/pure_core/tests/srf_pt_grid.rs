//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `SrfPtGrid` (#1371) surface interpolation.

use narwhal_detmath::DetMath;
use narwhal_pure_core::srf_pt_grid::{
    interpolate_grid, narwhal_pure_core_srf_pt_grid_v1 as abi, GridError, GridSurface,
};

/// A curved, unevenly spaced grid, a row (constant V) at a time.
fn curved(nu: usize, nv: usize) -> Vec<[f64; 3]> {
    (0..nv)
        .flat_map(|j| {
            (0..nu).map(move |i| {
                let (x, y) = (i as f64 * 2.0 + (i * i) as f64 * 0.1, j as f64 * 3.0);
                [
                    x,
                    y + (i as f64 * 0.4).dsin() * 0.3,
                    (x * 0.7).dsin() + (y * 0.5).dcos(),
                ]
            })
        })
        .collect()
}

/// A torus sampled without repeated points (both directions close).
fn torus(nu: usize, nv: usize) -> Vec<[f64; 3]> {
    let turn = std::f64::consts::TAU;
    (0..nv)
        .flat_map(|j| {
            (0..nu).map(move |i| {
                let (a, b) = (turn * i as f64 / nu as f64, turn * j as f64 / nv as f64);
                let r = 5.0 + 1.5 * b.dcos();
                [r * a.dcos(), r * a.dsin(), 1.5 * b.dsin()]
            })
        })
        .collect()
}

fn gap(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3)
        .map(|d| (a[d] - b[d]) * (a[d] - b[d]))
        .sum::<f64>()
        .sqrt()
}

fn assert_through(s: &GridSurface, points: &[[f64; 3]], nu: usize) {
    for (k, &p) in points.iter().enumerate() {
        let q = s.point(s.params[0][k % nu], s.params[1][k / nu]);
        assert!(gap(p, q) <= 1e-9, "point {k}: {p:?} {q:?}");
    }
}

#[test]
fn every_point_of_a_curved_grid_lies_on_the_surface_at_each_degree() {
    for (nu, nv, degree) in [
        (6, 5, [3, 3]),
        (7, 4, [2, 1]),
        (9, 8, [5, 4]),
        (2, 3, [3, 3]),
    ] {
        let points = curved(nu, nv);
        let s = interpolate_grid(&points, [nu, nv], degree, [false, false]).unwrap();
        assert_eq!(s.degree, [degree[0].min(nu - 1), degree[1].min(nv - 1)]);
        assert_eq!(s.count, [nu, nv]);
        assert_eq!(s.knots[0].len(), nu + s.degree[0] + 1);
        assert_through(&s, &points, nu);
    }
}

#[test]
fn closed_directions_pass_through_the_points_and_close_smoothly() {
    for degree in [1, 2, 3, 4, 5] {
        for (nu, nv, closed) in [
            (8, 6, [true, true]),
            (7, 5, [true, false]),
            (6, 3, [false, true]),
        ] {
            let points = torus(nu, nv);
            let s = interpolate_grid(&points, [nu, nv], [degree; 2], closed).unwrap();
            assert_through(&s, &points, nu);
            for (d, &shut) in closed.iter().enumerate() {
                if !shut {
                    continue;
                }
                let (lo, hi) = (s.knots[d][0], *s.knots[d].last().unwrap());
                let p = s.degree[d];
                let h = 1e-6 * (hi - lo);
                for t in [0.0, 0.3, 0.8] {
                    let other = s.knots[1 - d][0] + t * s.knots[1 - d].last().unwrap();
                    let at = |u: f64| {
                        if d == 0 {
                            s.point(u, other)
                        } else {
                            s.point(other, u)
                        }
                    };
                    assert!(gap(at(lo), at(hi)) <= 1e-9, "open seam {degree} {d}");
                    if p >= 2 {
                        // The tangent is continuous across the seam.
                        let (a, b, c) = (at(hi - h), at(lo), at(lo + h));
                        let bend = gap(
                            std::array::from_fn(|k| b[k] - a[k]),
                            std::array::from_fn(|k| c[k] - b[k]),
                        );
                        assert!(bend < 1e-3 * gap(b, c), "kink {degree} {d}: {bend}");
                    }
                }
            }
        }
    }
}

#[test]
fn bad_grids_are_refused_by_name() {
    let p = curved(3, 3);
    let open = [false, false];
    let f = |points: &[[f64; 3]], n, degree, closed| interpolate_grid(points, n, degree, closed);
    assert_eq!(f(&p, [1, 9], [3, 3], open), Err(GridError::Count));
    assert_eq!(f(&p, [2, 3], [3, 3], open), Err(GridError::Count));
    assert_eq!(
        f(&p[..6], [2, 3], [3, 3], [true, false]),
        Err(GridError::Count)
    );
    assert_eq!(f(&p, [3, 3], [0, 3], open), Err(GridError::Degree));
    assert_eq!(f(&p, [3, 3], [3, 12], open), Err(GridError::Degree));
    let mut bad = p.clone();
    bad[4][2] = f64::NAN;
    assert_eq!(f(&bad, [3, 3], [3, 3], open), Err(GridError::NotFinite));
    // Columns 0 and 1 are the same points.
    let mut same = p.clone();
    for j in 0..3 {
        same[j * 3 + 1] = same[j * 3];
    }
    assert_eq!(
        f(&same, [3, 3], [3, 3], open),
        Err(GridError::Coincident(0))
    );
    let line: Vec<[f64; 3]> = (0..9).map(|k| [k as f64, 2.0 * k as f64, 1.0]).collect();
    assert_eq!(f(&line, [3, 3], [3, 3], open), Err(GridError::Collinear));
    let mut same = p.clone();
    same.copy_within(0..3, 3);
    assert_eq!(
        f(&same, [3, 3], [3, 3], open),
        Err(GridError::Coincident(1))
    );
}

#[test]
fn the_c_abi_returns_the_same_surface_and_reports_the_room_needed() {
    let points = curved(4, 3);
    let flat: Vec<f64> = points.iter().flatten().copied().collect();
    let s = interpolate_grid(&points, [4, 3], [3, 3], [false, false]).unwrap();
    let (mut meta, mut needed) = ([0u64; 4], 0usize);
    let call = |out: &mut [f64], meta: &mut [u64; 4], needed: &mut usize| unsafe {
        abi(
            flat.as_ptr(),
            4,
            3,
            3,
            3,
            0,
            0,
            out.as_mut_ptr(),
            out.len(),
            meta.as_mut_ptr(),
            needed,
        )
    };
    assert_eq!(call(&mut [], &mut meta, &mut needed), -8);
    assert_eq!(meta, [3, 2, 4, 3]);
    let mut out = vec![0.0; needed];
    assert_eq!(call(&mut out, &mut meta, &mut needed), 0);
    let want: Vec<f64> = s.knots[0]
        .iter()
        .chain(&s.knots[1])
        .copied()
        .chain(s.poles.iter().flatten().copied())
        .collect();
    assert_eq!(out, want);
}
