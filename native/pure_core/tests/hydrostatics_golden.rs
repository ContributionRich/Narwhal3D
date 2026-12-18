//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for exact NURBS hydrostatics (`narwhal_pure_core::hydrostatics`).
//!
//! Covers acceptance geometries (10x4x2 box, symmetric half-box, half-submerged r=1
//! rational sphere), rotated/tilted hulls, `Longitude=X|Y` axes, fully submerged and
//! dry cases, and encoded openNURBS surface record refusal behavior.

use narwhal_pure_core::detmath::DetMath;
use narwhal_pure_core::hydrostatics::{
    compute_hydrostatics, compute_hydrostatics_from_records, HydrostaticOptions, HydrostaticsError,
    LongitudeAxis, NurbsSurfaceInput,
};
use std::f64::consts::{FRAC_1_SQRT_2, PI};

type P3 = [f64; 3];

fn bilinear_quad(p00: P3, p10: P3, p01: P3, p11: P3) -> NurbsSurfaceInput {
    let mut cvs = Vec::with_capacity(12);
    cvs.extend_from_slice(&p00);
    cvs.extend_from_slice(&p01);
    cvs.extend_from_slice(&p10);
    cvs.extend_from_slice(&p11);
    NurbsSurfaceInput {
        rational: false,
        order: [2, 2],
        count: [2, 2],
        knots: [vec![0.0, 1.0], vec![0.0, 1.0]],
        cvs,
        orientation_reversed: false,
    }
}

fn box_faces(
    x: [f64; 2],
    y: [f64; 2],
    z: [f64; 2],
    include_y0: bool,
    include_x0: bool,
) -> Vec<NurbsSurfaceInput> {
    let ([x0, x1], [y0, y1], [z0, z1]) = (x, y, z);
    let mut faces = vec![
        bilinear_quad([x0, y0, z0], [x0, y1, z0], [x1, y0, z0], [x1, y1, z0]),
        bilinear_quad([x0, y0, z1], [x1, y0, z1], [x0, y1, z1], [x1, y1, z1]),
        bilinear_quad([x0, y1, z0], [x0, y1, z1], [x1, y1, z0], [x1, y1, z1]),
        bilinear_quad([x1, y0, z0], [x1, y1, z0], [x1, y0, z1], [x1, y1, z1]),
    ];
    if include_y0 {
        faces.push(bilinear_quad(
            [x0, y0, z0],
            [x1, y0, z0],
            [x0, y0, z1],
            [x1, y0, z1],
        ));
    }
    if include_x0 {
        faces.push(bilinear_quad(
            [x0, y0, z0],
            [x0, y0, z1],
            [x0, y1, z0],
            [x0, y1, z1],
        ));
    }
    faces
}

fn rotate_y(p: P3, theta: f64) -> P3 {
    let (s, c) = theta.dsin_cos();
    [c * p[0] + s * p[2], p[1], -s * p[0] + c * p[2]]
}

fn rational_sphere(origin: P3, r: f64) -> NurbsSurfaceInput {
    let s = FRAC_1_SQRT_2;
    let circle: [(f64, f64, f64); 9] = [
        (1.0, 0.0, 1.0),
        (1.0, 1.0, s),
        (0.0, 1.0, 1.0),
        (-1.0, 1.0, s),
        (-1.0, 0.0, 1.0),
        (-1.0, -1.0, s),
        (0.0, -1.0, 1.0),
        (1.0, -1.0, s),
        (1.0, 0.0, 1.0),
    ];
    let meridian: [(f64, f64, f64); 5] = [
        (0.0, -1.0, 1.0),
        (1.0, -1.0, s),
        (1.0, 0.0, 1.0),
        (1.0, 1.0, s),
        (0.0, 1.0, 1.0),
    ];
    let mut cvs = Vec::with_capacity(9 * 5 * 4);
    for &(cx, cy, wu) in &circle {
        for &(mr, mz, wv) in &meridian {
            let w = wu * wv;
            let x = origin[0] + r * mr * cx;
            let y = origin[1] + r * mr * cy;
            let z = origin[2] + r * mz;
            cvs.extend_from_slice(&[x * w, y * w, z * w, w]);
        }
    }
    NurbsSurfaceInput {
        rational: true,
        order: [3, 3],
        count: [9, 5],
        knots: [
            vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0],
            vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0],
        ],
        cvs,
        orientation_reversed: false,
    }
}

fn rational_half_sphere_y_pos(r: f64) -> NurbsSurfaceInput {
    let s = FRAC_1_SQRT_2;
    let semicircle: [(f64, f64, f64); 5] = [
        (1.0, 0.0, 1.0),
        (1.0, 1.0, s),
        (0.0, 1.0, 1.0),
        (-1.0, 1.0, s),
        (-1.0, 0.0, 1.0),
    ];
    let meridian: [(f64, f64, f64); 5] = [
        (0.0, -1.0, 1.0),
        (1.0, -1.0, s),
        (1.0, 0.0, 1.0),
        (1.0, 1.0, s),
        (0.0, 1.0, 1.0),
    ];
    let mut cvs = Vec::with_capacity(5 * 5 * 4);
    for &(cx, cy, wu) in &semicircle {
        for &(mr, mz, wv) in &meridian {
            let w = wu * wv;
            cvs.extend_from_slice(&[r * mr * cx * w, r * mr * cy * w, r * mz * w, w]);
        }
    }
    NurbsSurfaceInput {
        rational: true,
        order: [3, 3],
        count: [5, 5],
        knots: [
            vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0],
            vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0],
        ],
        cvs,
        orientation_reversed: false,
    }
}

#[test]
fn acceptance_box_10x4x2_waterline_z1() {
    let faces = box_faces([0.0, 10.0], [0.0, 4.0], [0.0, 2.0], true, true);
    let res = compute_hydrostatics(
        &faces,
        HydrostaticOptions {
            waterline_elevation: 1.0,
            symmetric: false,
            longitude: LongitudeAxis::X,
        },
    )
    .expect("valid box");

    assert!((res.displacement - 40.0).abs() < 1e-12);
    assert!((res.waterplane_area - 40.0).abs() < 1e-12);
    assert!((res.wetted_surface_area - 68.0).abs() < 1e-12);
    assert!((res.waterline_length - 10.0).abs() < 1e-12);
    assert!((res.waterline_beam - 4.0).abs() < 1e-12);
    assert!((res.center_of_buoyancy.unwrap()[2] - 0.5).abs() < 1e-12);
    assert!((res.center_of_flotation.unwrap()[2] - 1.0).abs() < 1e-12);
}

#[test]
fn acceptance_half_box_symmetric_x_and_y() {
    // Longitude = X: half-box [0, 10] x [0, 2] x [0, 2] mirrored across y = 0
    let half_x = box_faces([0.0, 10.0], [0.0, 2.0], [0.0, 2.0], false, true);
    let res_x = compute_hydrostatics(
        &half_x,
        HydrostaticOptions {
            waterline_elevation: 1.0,
            symmetric: true,
            longitude: LongitudeAxis::X,
        },
    )
    .expect("valid half box X");
    assert!((res_x.displacement - 40.0).abs() < 1e-12);
    assert!((res_x.waterplane_area - 40.0).abs() < 1e-12);
    assert!((res_x.wetted_surface_area - 68.0).abs() < 1e-12);
    assert!((res_x.waterline_length - 10.0).abs() < 1e-12);
    assert!((res_x.waterline_beam - 4.0).abs() < 1e-12);
    assert!(res_x.center_of_buoyancy.unwrap()[1].abs() < 1e-12);
    assert!(res_x.center_of_flotation.unwrap()[1].abs() < 1e-12);

    // Longitude = Y: half-box [0, 2] x [0, 10] x [0, 2] mirrored across x = 0
    let half_y = box_faces([0.0, 2.0], [0.0, 10.0], [0.0, 2.0], true, false);
    let res_y = compute_hydrostatics(
        &half_y,
        HydrostaticOptions {
            waterline_elevation: 1.0,
            symmetric: true,
            longitude: LongitudeAxis::Y,
        },
    )
    .expect("valid half box Y");
    assert!((res_y.displacement - 40.0).abs() < 1e-12);
    assert!((res_y.waterplane_area - 40.0).abs() < 1e-12);
    assert!((res_y.wetted_surface_area - 68.0).abs() < 1e-12);
    assert!((res_y.waterline_length - 10.0).abs() < 1e-12);
    assert!((res_y.waterline_beam - 4.0).abs() < 1e-12);
    assert!(res_y.center_of_buoyancy.unwrap()[0].abs() < 1e-12);
    assert!((res_y.center_of_buoyancy.unwrap()[1] - 5.0).abs() < 1e-12);
}

#[test]
fn acceptance_sphere_r1_half_submerged_and_symmetric_half_sphere() {
    let sphere = rational_sphere([0.0, 0.0, 0.0], 1.0);
    let res = compute_hydrostatics(
        &[sphere],
        HydrostaticOptions {
            waterline_elevation: 0.0,
            symmetric: false,
            longitude: LongitudeAxis::X,
        },
    )
    .expect("valid sphere");
    assert!((res.displacement - (2.0 * PI / 3.0)).abs() <= 1e-9);
    assert!((res.wetted_surface_area - (2.0 * PI)).abs() <= 1e-9);
    assert!((res.waterplane_area - PI).abs() <= 1e-9);
    let cob = res.center_of_buoyancy.unwrap();
    assert!(cob[0].abs() <= 1e-9 && cob[1].abs() <= 1e-9);
    assert!((cob[2] - (-3.0 / 8.0)).abs() <= 1e-9);

    let half_sphere = rational_half_sphere_y_pos(1.0);
    let sym = compute_hydrostatics(
        &[half_sphere],
        HydrostaticOptions {
            waterline_elevation: 0.0,
            symmetric: true,
            longitude: LongitudeAxis::X,
        },
    )
    .expect("valid half sphere");
    assert!((sym.displacement - (2.0 * PI / 3.0)).abs() <= 1e-9);
    assert!((sym.wetted_surface_area - (2.0 * PI)).abs() <= 1e-9);
    assert!((sym.waterplane_area - PI).abs() <= 1e-9);
    assert!((sym.waterline_length - 2.0).abs() <= 1e-9);
    assert!((sym.waterline_beam - 2.0).abs() <= 1e-9);
    assert!((sym.center_of_buoyancy.unwrap()[2] - (-3.0 / 8.0)).abs() <= 1e-9);
}

#[test]
fn pitched_prism_box_exact_diagonal_waterline_cut() {
    // Unit cube [-1, 1] x [-1, 1] x [-1, 1] rotated by 20 degrees around Y, cut at z = 0.
    // By symmetry around the origin, displacement = 4.0, wetted area = 12.0,
    // waterplane is a rectangle of size (2 / cos(20 deg)) x 2, area = 4 / cos(20 deg),
    // center of flotation = (0, 0, 0).
    let theta = 20.0_f64.to_radians();
    let mut faces = box_faces([-1.0, 1.0], [-1.0, 1.0], [-1.0, 1.0], true, true);
    for face in &mut faces {
        for chunk in face.cvs.chunks_exact_mut(3) {
            let p = rotate_y([chunk[0], chunk[1], chunk[2]], theta);
            chunk[0] = p[0];
            chunk[1] = p[1];
            chunk[2] = p[2];
        }
    }

    let res = compute_hydrostatics(
        &faces,
        HydrostaticOptions {
            waterline_elevation: 0.0,
            symmetric: false,
            longitude: LongitudeAxis::X,
        },
    )
    .expect("valid tilted cube");

    let expected_len = 2.0 / theta.dcos();
    let expected_wp = 4.0 / theta.dcos();
    assert!((res.displacement - 4.0).abs() < 1e-11);
    assert!((res.wetted_surface_area - 12.0).abs() < 1e-11);
    assert!((res.waterplane_area - expected_wp).abs() < 1e-11);
    assert!((res.waterline_length - expected_len).abs() < 1e-11);
    assert!((res.waterline_beam - 2.0).abs() < 1e-11);
    let cof = res.center_of_flotation.unwrap();
    assert!(cof[0].abs() < 1e-11 && cof[1].abs() < 1e-11 && cof[2].abs() < 1e-11);
}

#[test]
fn fully_submerged_flush_and_dry_cases() {
    let faces = box_faces([0.0, 10.0], [0.0, 4.0], [0.0, 1.0], true, true);

    // Flush at z = 1.0
    let flush = compute_hydrostatics(
        &faces,
        HydrostaticOptions {
            waterline_elevation: 1.0,
            symmetric: false,
            longitude: LongitudeAxis::X,
        },
    )
    .unwrap();
    assert!((flush.displacement - 40.0).abs() < 1e-12);
    assert!((flush.wetted_surface_area - 68.0).abs() < 1e-12);
    assert!((flush.waterplane_area - 40.0).abs() < 1e-12);

    // Fully submerged at z = 5.0
    let deep = compute_hydrostatics(
        &faces,
        HydrostaticOptions {
            waterline_elevation: 5.0,
            symmetric: false,
            longitude: LongitudeAxis::X,
        },
    )
    .unwrap();
    assert!((deep.displacement - 40.0).abs() < 1e-12);
    assert!((deep.wetted_surface_area - 108.0).abs() < 1e-12);
    assert!(deep.waterplane_area.abs() < 1e-12);
    assert!(deep.center_of_flotation.is_none());
    assert!((deep.center_of_buoyancy.unwrap()[2] - 0.5).abs() < 1e-12);

    // Completely dry at z = -1.0
    let dry = compute_hydrostatics(
        &faces,
        HydrostaticOptions {
            waterline_elevation: -1.0,
            symmetric: false,
            longitude: LongitudeAxis::X,
        },
    )
    .unwrap();
    assert_eq!(dry.displacement, 0.0);
    assert_eq!(dry.wetted_surface_area, 0.0);
    assert_eq!(dry.waterplane_area, 0.0);
    assert!(dry.center_of_buoyancy.is_none());
    assert!(dry.center_of_flotation.is_none());
    assert_eq!(dry.waterline_length, 0.0);
    assert_eq!(dry.waterline_beam, 0.0);
}

#[test]
fn encoded_record_unrecognised_returns_none() {
    let junk = [0u8; 16];
    let res = compute_hydrostatics_from_records(&[(&junk, false)], HydrostaticOptions::default())
        .expect("unrecognised record returns Ok(None)");
    assert!(res.is_none());

    assert_eq!(
        compute_hydrostatics_from_records(&[], HydrostaticOptions::default()),
        Err(HydrostaticsError::EmptyInput)
    );
}

#[test]
fn tiny_domain_translated_elevation_distinct_knots_and_non_monotonic_graph() {
    // 1. Tiny domain [0, 1e-16] vertical unit face below z = 0.25
    let tiny_domain = NurbsSurfaceInput {
        rational: false,
        order: [2, 2],
        count: [2, 2],
        knots: [vec![0.0, 1.0], vec![0.0, 1e-16]],
        cvs: vec![
            0.0, 0.0, 0.0, // (0,0)
            0.0, 0.0, 1.0, // (0,1)
            1.0, 0.0, 0.0, // (1,0)
            1.0, 0.0, 1.0, // (1,1)
        ],
        orientation_reversed: false,
    };
    let tiny_res = compute_hydrostatics(
        &[tiny_domain],
        HydrostaticOptions {
            waterline_elevation: 0.25,
            symmetric: false,
            longitude: LongitudeAxis::X,
        },
    )
    .unwrap();
    assert!((tiny_res.wetted_surface_area - 0.25).abs() < 1e-12);

    // 2. Box translated to z = 1e12 with waterline 1e12 + 0.75
    let z_off = 1e12;
    let high_box = box_faces([0.0, 10.0], [0.0, 4.0], [z_off, z_off + 0.5], true, true);
    let high_res = compute_hydrostatics(
        &high_box,
        HydrostaticOptions {
            waterline_elevation: z_off + 0.75,
            symmetric: false,
            longitude: LongitudeAxis::X,
        },
    )
    .unwrap();
    assert!((high_res.displacement - 20.0).abs() < 1e-9);
    assert!((high_res.wetted_surface_area - 94.0).abs() < 1e-9);

    // 3. Closely spaced distinct knots [0, 0.5, 0.5 + 5e-13, 1]
    let knot_strip = NurbsSurfaceInput {
        rational: false,
        order: [2, 2],
        count: [4, 2],
        knots: [vec![0.0, 0.5, 0.5 + 5e-13, 1.0], vec![0.0, 1.0]],
        cvs: vec![
            0.0, 0.0, -1.0, 0.0, 1.0, -1.0, // row 0
            1.0, 0.0, -1.0, 1.0, 1.0, -1.0, // row 1
            2.0, 0.0, -1.0, 2.0, 1.0, -1.0, // row 2
            3.0, 0.0, -1.0, 3.0, 1.0, -1.0, // row 3
        ],
        orientation_reversed: false,
    };
    let strip_res = compute_hydrostatics(
        &[knot_strip],
        HydrostaticOptions {
            waterline_elevation: 0.0,
            symmetric: false,
            longitude: LongitudeAxis::X,
        },
    )
    .unwrap();
    assert!((strip_res.wetted_surface_area - 3.0).abs() < 1e-12);

    // 4. Non-monotonic cubic graph z(v) = (v - 0.05)(v - 0.10)(v - 0.15) at z_wl = 0
    //    Bezier control points in power->Bernstein basis for p(v) on [0, 1]:
    //    p(v) = v^3 - 0.3 v^2 + 0.0275 v - 0.00075
    //    Bernstein coeffs: b0 = -0.00075, b1 = b0 + 0.0275/3, b2 = b1 + 0.0275/3 - 0.3/3, b3 = 0.72675
    let z_vals = [
        -0.00075,
        -0.00075 + 0.0275 / 3.0,
        -0.00075 + 2.0 * 0.0275 / 3.0 - 0.3 / 3.0,
        1.0 - 0.3 + 0.0275 - 0.00075,
    ];
    let mut cubic_cvs = Vec::new();
    for &u in &[0.0, 1.0] {
        for (j, &z) in z_vals.iter().enumerate() {
            cubic_cvs.extend_from_slice(&[u, (j as f64) / 3.0, z]);
        }
    }
    let non_mono = NurbsSurfaceInput {
        rational: false,
        order: [2, 4],
        count: [2, 4],
        knots: [vec![0.0, 1.0], vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0]],
        cvs: cubic_cvs,
        orientation_reversed: false,
    };
    let nm_res = compute_hydrostatics(
        &[non_mono],
        HydrostaticOptions {
            waterline_elevation: 0.0,
            symmetric: false,
            longitude: LongitudeAxis::X,
        },
    )
    .unwrap();
    // Wetted intervals are [0, 0.05] and [0.10, 0.15]; exact arc length > 0.10
    assert!(nm_res.wetted_surface_area > 0.099 && nm_res.wetted_surface_area < 0.101);
    assert!((nm_res.waterline_length - 1.0).abs() < 1e-12);
    assert!((nm_res.waterline_beam - 0.10).abs() < 1e-9);

    // 5. Curved wall x(u) = 1 - (u - 0.5)^2 with midpoint derivative zero
    //    Power: x(u) = 0.75 + u - u^2 -> Bernstein on [0,1]: b0 = 0.75, b1 = 1.25, b2 = 0.75
    let mut quad_cvs = Vec::new();
    for &x in &[0.75, 1.25, 0.75] {
        quad_cvs.extend_from_slice(&[x, 0.0, -1.0]);
        quad_cvs.extend_from_slice(&[x, 0.0, 1.0]);
    }
    let wall = NurbsSurfaceInput {
        rational: false,
        order: [3, 2],
        count: [3, 2],
        knots: [vec![0.0, 0.0, 1.0, 1.0], vec![0.0, 1.0]],
        cvs: quad_cvs,
        orientation_reversed: false,
    };
    let wall_res = compute_hydrostatics(
        &[wall],
        HydrostaticOptions {
            waterline_elevation: 0.0,
            symmetric: false,
            longitude: LongitudeAxis::X,
        },
    )
    .unwrap();
    // x spans [0.75, 1.0] -> waterline_length = 0.25
    assert!((wall_res.waterline_length - 0.25).abs() < 1e-12);
}

#[test]
fn unresolved_interior_contour_fails_closed() {
    // z(u,v) = (u - 1/3)^2 + (v - 1/3)^2 - 1e-10 on [0, 1]^2 has a tiny interior
    // disk < 0 that never crosses cell edges down to depth 12.
    let f = |u: f64, v: f64| (u - 1.0 / 3.0).dpowi(2) + (v - 1.0 / 3.0).dpowi(2) - 1e-10;
    // Quadratic Bernstein representation on [0, 1]^2:
    // z(s, t) = sum_{i,j in 0..=2} b_{ij} B_i^2(s) B_j^2(t)
    // For g(u) = (u - c)^2 = c^2 (1-u)^2 + 2*(c^2 - c) u(1-u) + (1-c)^2 u^2
    // -> 1D Bernstein coeffs [c^2, c(c-1), (1-c)^2]; plus 1e-10 subtracted everywhere.
    let c = 1.0_f64 / 3.0;
    let bx = [c * c, c * (c - 1.0), (1.0 - c) * (1.0 - c)];
    let mut cvs = Vec::new();
    for i in 0..3 {
        for j in 0..3 {
            let z = bx[i] + bx[j] - 1e-10;
            let _ = f;
            cvs.extend_from_slice(&[i as f64 * 0.5, j as f64 * 0.5, z]);
        }
    }
    let patch = NurbsSurfaceInput {
        rational: false,
        order: [3, 3],
        count: [3, 3],
        knots: [vec![0.0, 0.0, 1.0, 1.0], vec![0.0, 0.0, 1.0, 1.0]],
        cvs,
        orientation_reversed: false,
    };
    let err = compute_hydrostatics(
        &[patch],
        HydrostaticOptions {
            waterline_elevation: 0.0,
            symmetric: false,
            longitude: LongitudeAxis::X,
        },
    )
    .unwrap_err();
    assert_eq!(err, HydrostaticsError::EvaluationFailed);
}

#[test]
fn tangent_and_flush_decimal_coordinate_hulls_have_no_dead_zone() {
    // 1. Sphere tangent from above: 1.2 - 1.0 - 0.2 = -5.55e-17 in IEEE-754 f64
    let sphere_above = rational_sphere([0.0, 0.0, 1.2], 1.0);
    let res_above = compute_hydrostatics(
        &[sphere_above],
        HydrostaticOptions {
            waterline_elevation: 0.2,
            symmetric: false,
            longitude: LongitudeAxis::X,
        },
    )
    .expect("tangent-above sphere must not hit dead zone");
    assert_eq!(res_above.displacement, 0.0);
    assert_eq!(res_above.wetted_surface_area, 0.0);
    assert_eq!(res_above.waterplane_area, 0.0);
    assert!(res_above.center_of_buoyancy.is_none());

    // 2. Sphere tangent from below: -0.7 + 1.0 - 0.3 = +5.55e-17 in IEEE-754 f64
    let sphere_below = rational_sphere([0.0, 0.0, -0.7], 1.0);
    let res_below = compute_hydrostatics(
        &[sphere_below],
        HydrostaticOptions {
            waterline_elevation: 0.3,
            symmetric: false,
            longitude: LongitudeAxis::X,
        },
    )
    .expect("tangent-below sphere must not hit dead zone");
    assert!((res_below.displacement - (4.0 * PI / 3.0)).abs() <= 1e-9);
    assert!((res_below.wetted_surface_area - (4.0 * PI)).abs() <= 1e-9);
    assert!(res_below.waterplane_area.abs() <= 1e-9);
    let cob = res_below.center_of_buoyancy.unwrap();
    assert!((cob[2] - (-0.7)).abs() <= 1e-9);

    // 3. Flush decimal box [-0.7, 0.3] at waterline 0.3
    let flush_top = box_faces([0.0, 10.0], [0.0, 4.0], [-0.7, 0.3], true, true);
    let res_flush_top = compute_hydrostatics(
        &flush_top,
        HydrostaticOptions {
            waterline_elevation: 0.3,
            symmetric: false,
            longitude: LongitudeAxis::X,
        },
    )
    .expect("flush-top decimal box must succeed");
    assert!((res_flush_top.displacement - 40.0).abs() < 1e-12);
    assert!((res_flush_top.wetted_surface_area - 68.0).abs() < 1e-12);
    assert!((res_flush_top.waterplane_area - 40.0).abs() < 1e-12);
    assert!((res_flush_top.center_of_buoyancy.unwrap()[2] - (-0.2)).abs() < 1e-12);
    assert!((res_flush_top.center_of_flotation.unwrap()[2] - 0.3).abs() < 1e-12);

    // 4. Flush decimal box [0.2, 1.2] at waterline 0.2 (dry)
    let flush_bot = box_faces([0.0, 10.0], [0.0, 4.0], [0.2, 1.2], true, true);
    let res_flush_bot = compute_hydrostatics(
        &flush_bot,
        HydrostaticOptions {
            waterline_elevation: 0.2,
            symmetric: false,
            longitude: LongitudeAxis::X,
        },
    )
    .expect("flush-bottom decimal box must succeed");
    assert_eq!(res_flush_bot.displacement, 0.0);
    assert_eq!(res_flush_bot.wetted_surface_area, 0.0);
    assert_eq!(res_flush_bot.waterplane_area, 0.0);

    // 5. Grazing endpoint with +5e-17 rounding noise on lower edge while rest of edge is negative
    let grazing_edge_face = bilinear_quad(
        [0.0, 0.0, -0.5],
        [0.0, 0.0, 0.5],
        [1.0, 0.0, 5e-17],
        [1.0, 0.0, 1.0],
    );
    let res_grazing = compute_hydrostatics(
        &[grazing_edge_face],
        HydrostaticOptions {
            waterline_elevation: 0.0,
            symmetric: false,
            longitude: LongitudeAxis::X,
        },
    )
    .expect("grazing endpoint within round_eps must not fail solve_root_1d");
    // Trapezoid u in [0, 1] with v*(0)=0.5, v*(1)=0.0 -> area = 0.25
    assert!((res_grazing.wetted_surface_area - 0.25).abs() < 1e-12);
}
