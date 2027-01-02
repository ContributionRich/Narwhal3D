//! Oracle for the G1/G2 continuity gate: the metrics a gate reads must be
//! the unfaded maximum over the boundary samples, not corner-eased values.

use patch_core::loopfill::{solve_quad, Side, SolveQuadOptions};
use patch_core::math::Vec3;
use patch_core::spec::Continuity;
use patch_core::square::{square_surface, SquareCont, SquareOptions};

fn line(a: [f64; 3], b: [f64; 3], n: usize) -> Vec<Vec3> {
    (0..n)
        .map(|i| {
            let t = i as f64 / (n - 1) as f64;
            Vec3::new(
                a[0] + (b[0] - a[0]) * t,
                a[1] + (b[1] - a[1]) * t,
                a[2] + (b[2] - a[2]) * t,
            )
        })
        .collect()
}

/// Square loop with surface sides. Side 0's neighbour normal is tilted
/// toward the loop interior only over its first half, so its tangency is
/// eased from the start corner and the far half is a consistent plane.
fn g1_loop_sides() -> Vec<Side> {
    let c = [
        [0.0, 0.0, 0.0],
        [10.0, 0.0, 0.0],
        [10.0, 10.0, 0.0],
        [0.0, 10.0, 0.0],
    ];
    let z = Vec3::new(0.0, 0.0, 1.0);
    (0..4)
        .map(|si| {
            let pts = line(c[si], c[(si + 1) % 4], 17);
            let t = (pts[1] - pts[0]).normalized().unwrap();
            let inward = match si {
                0 => Vec3::new(0.0, 1.0, 0.0),
                1 => Vec3::new(-1.0, 0.0, 0.0),
                2 => Vec3::new(0.0, -1.0, 0.0),
                _ => Vec3::new(1.0, 0.0, 0.0),
            };
            let m = pts.len();
            let mut normals = vec![z; m];
            let mut cross = vec![t.cross(inward).normalized().unwrap(); m];
            if si == 0 {
                for k in 0..m {
                    let s = k as f64 / (m - 1) as f64;
                    if s < 0.125 {
                        let ang = 6.0f64.to_radians() * (1.0 - s / 0.125);
                        let n = Vec3::new(0.0, ang.sin(), ang.cos());
                        normals[k] = n;
                    }
                }
            }
            Side::surface(pts, normals, cross, vec![0.0; m]).unwrap()
        })
        .collect()
}

fn g2_loop_sides() -> Vec<Side> {
    let surf = |x: f64, y: f64| Vec3::new(x, y, (x * x + y * y) / 20.0);
    let su = |x: f64, y: f64| Vec3::new(1.0, 0.0, x / 10.0);
    let sv = |x: f64, y: f64| Vec3::new(0.0, 1.0, y / 10.0);
    let triples: [([f64; 2], [f64; 2], [f64; 2]); 4] = [
        ([0.0, 0.0], [10.0, 0.0], [0.0, 1.0]),
        ([10.0, 0.0], [10.0, 10.0], [-1.0, 0.0]),
        ([10.0, 10.0], [0.0, 10.0], [0.0, -1.0]),
        ([0.0, 10.0], [0.0, 0.0], [1.0, 0.0]),
    ];
    triples
        .iter()
        .enumerate()
        .map(|(si, (a, b, d))| {
            let n = 17;
            let mut pts = Vec::new();
            let mut normals = Vec::new();
            let mut cross = Vec::new();
            let mut curv = Vec::new();
            for i in 0..n {
                let t = i as f64 / (n - 1) as f64;
                let (x, y) = (a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t);
                pts.push(surf(x, y));
                let nn = su(x, y).cross(sv(x, y)).normalized().unwrap();
                normals.push(nn);
                let bdir = (su(x, y) * d[0] + sv(x, y) * d[1]).normalized().unwrap();
                cross.push(bdir);
                let (e, f, g) = (
                    su(x, y).dot(su(x, y)),
                    su(x, y).dot(sv(x, y)),
                    sv(x, y).dot(sv(x, y)),
                );
                let (pp, qq) = (bdir.dot(su(x, y)), bdir.dot(sv(x, y)));
                let det = e * g - f * f;
                let (ca, cb) = ((pp * g - qq * f) / det, (qq * e - pp * f) / det);
                let mut k = 0.1 * nn.z * (ca * ca + cb * cb);
                if si == 0 && i < 5 {
                    k = 5.0;
                }
                curv.push(k);
            }
            Side::surface(pts, normals, cross, curv).unwrap()
        })
        .collect()
}

fn small_opts() -> SolveQuadOptions {
    SolveQuadOptions {
        nu: 12,
        nv: 12,
        degree: 3,
        ..Default::default()
    }
}

#[test]
fn square_g1_angle_is_unfaded_max() {
    let c = [
        [0.0, 0.0, 0.0],
        [10.0, 0.0, 0.0],
        [10.0, 10.0, 0.0],
        [0.0, 10.0, 0.0],
    ];
    let z = Vec3::new(0.0, 0.0, 1.0);
    let sides: Vec<Side> = (0..4)
        .map(|si| {
            let pts = line(c[si], c[(si + 1) % 4], 17);
            let t = (pts[1] - pts[0]).normalized().unwrap();
            let inward = match si {
                0 => Vec3::new(0.0, 1.0, 0.0),
                1 => Vec3::new(-1.0, 0.0, 0.0),
                2 => Vec3::new(0.0, -1.0, 0.0),
                _ => Vec3::new(1.0, 0.0, 0.0),
            };
            let m = pts.len();
            let mut normals = vec![z; m];
            if si == 0 {
                for k in 0..m {
                    let s = k as f64 / (m - 1) as f64;
                    if s < 0.125 {
                        let ang = 6.0f64.to_radians() * (1.0 - s / 0.125);
                        normals[k] = Vec3::new(0.0, ang.sin(), ang.cos());
                    }
                }
            }
            let cross = vec![t.cross(inward).normalized().unwrap(); m];
            Side::surface(pts, normals, cross, vec![0.0; m]).unwrap()
        })
        .collect();
    let sol = square_surface(&sides, &[SquareCont::G1; 4], &SquareOptions::default()).unwrap();
    assert!(
        sol.fits[0].angle_deg > 1.0,
        "faded angle hid the corner mismatch: {}",
        sol.fits[0].angle_deg
    );
    assert!(
        sol.fits[0].angle_eased_deg < sol.fits[0].angle_deg && sol.fits[0].angle_eased_deg < 0.5,
        "eased angle should stay separate: eased {} unfaded {}",
        sol.fits[0].angle_eased_deg,
        sol.fits[0].angle_deg
    );
}

#[test]
fn loopfill_g1_angle_is_unfaded_max() {
    let sides = g1_loop_sides();
    let sol = solve_quad(&sides, &[Continuity::G1; 4], &small_opts()).unwrap();
    assert!(
        sol.side_fits[0].angle_deg > 1.0,
        "eased samples hid the tangency mismatch: {}",
        sol.side_fits[0].angle_deg
    );
    assert!(
        sol.side_fits[0].angle_eased_deg < 0.1,
        "eased angle should stay separate: {}",
        sol.side_fits[0].angle_eased_deg
    );
}

#[test]
fn loopfill_g2_curvature_is_unfaded_max() {
    let sides = g2_loop_sides();
    let sol = solve_quad(&sides, &[Continuity::G2; 4], &small_opts()).unwrap();
    assert!(
        sol.side_fits[0].curv_rel > 0.1,
        "eased samples hid the curvature mismatch: {}",
        sol.side_fits[0].curv_rel
    );
    assert!(
        sol.side_fits[0].curv_eased_rel < 0.1,
        "eased curvature should stay separate: {}",
        sol.side_fits[0].curv_eased_rel
    );
}
