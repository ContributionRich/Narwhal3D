//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration acceptance tests for exact NURBS curve & surface curvature (#978).

use narwhal_pure_core::curvature::{
    curve_curvature_at, curve_curvature_nearest, surface_curvature_at, surface_curvature_nearest,
    surface_record_curvature_at, CurvatureError, NurbsSurface,
};
use narwhal_pure_core::nearest::Nurbs;
use std::f64::consts::{FRAC_1_SQRT_2, FRAC_PI_2, PI, TAU};

fn rational_circle_curve(radius: f64, center: [f64; 3]) -> (Vec<f64>, Vec<f64>) {
    let s = FRAC_1_SQRT_2;
    let pts = [
        (radius, 0.0, 1.0),
        (radius * s, radius * s, s),
        (0.0, radius, 1.0),
        (-radius * s, radius * s, s),
        (-radius, 0.0, 1.0),
        (-radius * s, -radius * s, s),
        (0.0, -radius, 1.0),
        (radius * s, -radius * s, s),
        (radius, 0.0, 1.0),
    ];
    let mut cvs = Vec::with_capacity(9 * 4);
    for &(xw, yw, w) in &pts {
        cvs.extend([xw + center[0] * w, yw + center[1] * w, center[2] * w, w]);
    }
    let knots = vec![
        0.0,
        0.0,
        FRAC_PI_2,
        FRAC_PI_2,
        PI,
        PI,
        3.0 * FRAC_PI_2,
        3.0 * FRAC_PI_2,
        TAU,
        TAU,
    ];
    (knots, cvs)
}

fn circle_knots() -> Vec<f64> {
    vec![
        0.0,
        0.0,
        FRAC_PI_2,
        FRAC_PI_2,
        PI,
        PI,
        3.0 * FRAC_PI_2,
        3.0 * FRAC_PI_2,
        TAU,
        TAU,
    ]
}

fn nurbs_sphere(radius: f64, center: [f64; 3]) -> NurbsSurface {
    let s = FRAC_1_SQRT_2;
    let ring = [
        (1.0, 0.0, 1.0),
        (s, s, s),
        (0.0, 1.0, 1.0),
        (-s, s, s),
        (-1.0, 0.0, 1.0),
        (-s, -s, s),
        (0.0, -1.0, 1.0),
        (s, -s, s),
        (1.0, 0.0, 1.0),
    ];
    let elev = [
        (0.0, -radius, 1.0),
        (radius * s, -radius * s, s),
        (radius, 0.0, 1.0),
        (radius * s, radius * s, s),
        (0.0, radius, 1.0),
    ];
    let mut cvs = Vec::with_capacity(9 * 5 * 4);
    for &(cxw, cyw, wu) in &ring {
        for &(rxy, zw, wv) in &elev {
            let w = wu * wv;
            cvs.extend([
                cxw * rxy + center[0] * w,
                cyw * rxy + center[1] * w,
                wu * zw + center[2] * w,
                w,
            ]);
        }
    }
    NurbsSurface::new(
        [3, 3],
        circle_knots(),
        vec![-FRAC_PI_2, -FRAC_PI_2, 0.0, 0.0, FRAC_PI_2, FRAC_PI_2],
        cvs,
        true,
    )
    .expect("valid NURBS sphere")
}

fn nurbs_cylinder(radius: f64, height: f64) -> NurbsSurface {
    let (knots_u, ring_cvs) = rational_circle_curve(radius, [0.0, 0.0, 0.0]);
    let mut cvs = Vec::with_capacity(9 * 2 * 4);
    for chunk in ring_cvs.chunks_exact(4) {
        let [xw, yw, _, w] = [chunk[0], chunk[1], chunk[2], chunk[3]];
        for &z in &[0.0, height] {
            cvs.extend([xw, yw, z * w, w]);
        }
    }
    NurbsSurface::new([3, 2], knots_u, vec![0.0, height], cvs, true).expect("valid NURBS cylinder")
}

#[test]
fn acceptance_circle_r4_exact_curvature_and_center() {
    let center = [1.5, -2.0, 3.0];
    let (knots, cvs) = rational_circle_curve(4.0, center);
    let curve = Nurbs::new(3, &knots, &cvs, true).expect("circle");

    for step in 0..24 {
        let t = TAU * (step as f64) / 24.0;
        let eval = curve_curvature_at(&curve, t).expect("circle curvature");
        assert!(
            (eval.radius - 4.0).abs() < 1e-10,
            "step {step}: r={}",
            eval.radius
        );
        assert!((eval.curvature - 0.25).abs() < 1e-10);
        let got_center = eval.center.expect("osculating center");
        for i in 0..3 {
            assert!(
                (got_center[i] - center[i]).abs() < 1e-10,
                "step {step} center[{i}]={} vs {}",
                got_center[i],
                center[i]
            );
        }
        let circle = eval.circle().expect("osculating circle");
        assert!((circle.radius - 4.0).abs() < 1e-10);
        // Circle lies in z = 3 plane.
        assert!((circle.normal[2].abs() - 1.0).abs() < 1e-10);
    }

    // Nearest-point evaluation from an offset cursor point.
    let (_t, near) = curve_curvature_nearest(&curve, [10.0, -2.0, 3.0], true).expect("nearest");
    assert!((near.radius - 4.0).abs() < 1e-10);
    assert!((near.point[0] - 5.5).abs() < 1e-10);
    assert!((near.point[1] + 2.0).abs() < 1e-10);
    assert!((near.point[2] - 3.0).abs() < 1e-10);
}

#[test]
fn acceptance_sphere_r2_exact_principal_gaussian_and_mean() {
    let sphere = nurbs_sphere(2.0, [-1.0, 2.5, 0.5]);
    for &u in &[0.2, 1.4, 2.9, 4.7, 5.8] {
        for &v in &[-1.1, -0.35, 0.0, 0.45, 1.05] {
            let eval = surface_curvature_at(&sphere, u, v).expect("sphere curvature");
            assert!((eval.k1.abs() - 0.5).abs() < 1e-10, "k1={}", eval.k1);
            assert!((eval.k2.abs() - 0.5).abs() < 1e-10, "k2={}", eval.k2);
            assert!((eval.gaussian - 0.25).abs() < 1e-10, "K={}", eval.gaussian);
            assert!((eval.mean.abs() - 0.5).abs() < 1e-10, "H={}", eval.mean);
        }
    }

    let (_u, _v, near) =
        surface_curvature_nearest(&sphere, [-1.0, 10.0, 0.5], true, false).expect("nearest");
    assert!((near.k1.abs() - 0.5).abs() < 1e-9);
    assert!((near.k2.abs() - 0.5).abs() < 1e-9);
    assert!((near.gaussian - 0.25).abs() < 1e-9);
    let circles = near.circles();
    assert_eq!(circles.len(), 2);
    for c in circles {
        assert!((c.radius - 2.0).abs() < 1e-9);
        assert!((c.center[0] + 1.0).abs() < 1e-9);
        assert!((c.center[1] - 2.5).abs() < 1e-9);
        assert!((c.center[2] - 0.5).abs() < 1e-9);
    }
}

#[test]
fn acceptance_cylinder_r3_exact_principal_and_gaussian() {
    let cyl = nurbs_cylinder(3.0, 8.0);
    for &u in &[0.0, 0.8, 2.1, 3.7, 5.2] {
        for &z in &[0.5, 4.0, 7.5] {
            let eval = surface_curvature_at(&cyl, u, z).expect("cylinder curvature");
            assert!(
                (eval.k1.abs() - (1.0 / 3.0)).abs() < 1e-10,
                "k1={}",
                eval.k1
            );
            assert!(eval.k2.abs() < 1e-10, "k2={}", eval.k2);
            assert!(eval.gaussian.abs() < 1e-10, "K={}", eval.gaussian);
            assert!(
                (eval.mean.abs() - (1.0 / 6.0)).abs() < 1e-10,
                "H={}",
                eval.mean
            );
            let circles = eval.circles();
            assert_eq!(circles.len(), 1);
            assert!((circles[0].radius - 3.0).abs() < 1e-10);
            assert!(circles[0].center[0].abs() < 1e-10);
            assert!(circles[0].center[1].abs() < 1e-10);
            assert!((circles[0].center[2] - z).abs() < 1e-10);
        }
    }
}

#[test]
fn saddle_and_planar_surface_differential_geometry() {
    // Saddle z = 0.25 * (u^2 - v^2) on [-2, 2]^2: at (0, 0),
    // Su = (1, 0, 0), Sv = (0, 1, 0), n = (0, 0, 1),
    // Suu = (0, 0, 0.5), Suv = (0, 0, 0), Svv = (0, 0, -0.5) => k1 = 0.5, k2 = -0.5, K = -0.25, H = 0.
    let u_vals = [-2.0, 0.0, 2.0];
    let v_vals = [-2.0, 0.0, 2.0];
    let zu = [1.0, -1.0, 1.0];
    let zv = [-1.0, 1.0, -1.0];
    let mut cvs = Vec::with_capacity(27);
    for i in 0..3 {
        for j in 0..3 {
            cvs.extend([u_vals[i], v_vals[j], zu[i] + zv[j]]);
        }
    }
    let saddle = NurbsSurface::new(
        [3, 3],
        vec![-2.0, -2.0, 2.0, 2.0],
        vec![-2.0, -2.0, 2.0, 2.0],
        cvs,
        false,
    )
    .expect("saddle");
    let c = surface_curvature_at(&saddle, 0.0, 0.0).expect("saddle curvature");
    assert!((c.k1 - 0.5).abs() < 1e-12);
    assert!((c.k2 + 0.5).abs() < 1e-12);
    assert!((c.gaussian + 0.25).abs() < 1e-12);
    assert!(c.mean.abs() < 1e-12);

    // Planar surface has zero curvature everywhere and emits no curvature circles.
    let plane = NurbsSurface::new(
        [2, 2],
        vec![0.0, 4.0],
        vec![0.0, 6.0],
        vec![0.0, 0.0, 0.0, 0.0, 6.0, 0.0, 4.0, 0.0, 0.0, 4.0, 6.0, 0.0],
        false,
    )
    .expect("plane");
    let p = surface_curvature_at(&plane, 2.0, 3.0).expect("plane curvature");
    assert!(p.k1.abs() < 1e-12);
    assert!(p.k2.abs() < 1e-12);
    assert!(p.gaussian.abs() < 1e-12);
    assert!(p.mean.abs() < 1e-12);
    assert!(p.circles().is_empty());

    assert_eq!(
        surface_curvature_at(&plane, 5.0, 3.0),
        Err(CurvatureError::ParameterOutOfDomain)
    );
    assert_eq!(
        surface_record_curvature_at(b"not a surface record", 0.0, 0.0),
        Err(CurvatureError::InvalidGeometry)
    );
}
