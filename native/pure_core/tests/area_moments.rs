//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for exact area moments of inertia, principal moments/axes,
//! radii of gyration, polar moment, cumulative parallel-axis combination, and
//! C ABI bounds/overlap soundness in `narwhal_pure_core::area_moments`.

use narwhal_pure_core::area_moments::{
    combine_area_moments, mesh_area_moments, narwhal_pure_core_combine_area_moments_v1,
    narwhal_pure_core_mesh_area_moments_v1, narwhal_pure_core_nurbs_surface_area_moments_v1,
    narwhal_pure_core_planar_nurbs_area_moments_v1, planar_curve_record_area_moments,
    planar_nurbs_area_moments, surface_area_moments, surface_record_area_moments,
    surfaces_area_moments, AreaMoments, AreaMomentsError, NurbsCurveSpec, NurbsSurfaceSpec,
    ERR_INPUT, ERR_NULL, MAX_TOTAL_RECORDS, NO_REGION, OK, P3, RESULT_LEN,
};
use narwhal_pure_core::detmath::DetMath;
use std::f64::consts::{FRAC_1_SQRT_2, PI};
use std::mem::MaybeUninit;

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

fn bilinear_quad(p00: P3, p10: P3, p01: P3, p11: P3) -> NurbsSurfaceSpec {
    let mut cvs = Vec::with_capacity(12);
    cvs.extend_from_slice(&p00);
    cvs.extend_from_slice(&p01);
    cvs.extend_from_slice(&p10);
    cvs.extend_from_slice(&p11);
    NurbsSurfaceSpec {
        rational: false,
        order: [2, 2],
        count: [2, 2],
        knots: [vec![0.0, 1.0], vec![0.0, 1.0]],
        cvs,
    }
}

fn rational_circle_curve(r: f64, center: P3) -> NurbsCurveSpec {
    let s = FRAC_1_SQRT_2;
    let ring = [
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
    let mut cvs = Vec::with_capacity(9 * 4);
    for &(cx, cy, w) in &ring {
        cvs.extend_from_slice(&[
            (center[0] + r * cx) * w,
            (center[1] + r * cy) * w,
            center[2] * w,
            w,
        ]);
    }
    NurbsCurveSpec {
        rational: true,
        order: 3,
        knots: vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0],
        cvs,
    }
}

fn rational_disc_surface(r: f64, center: P3) -> NurbsSurfaceSpec {
    let s = FRAC_1_SQRT_2;
    let ring = [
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
    let mut cvs = Vec::with_capacity(9 * 2 * 4);
    for &(cx, cy, w) in &ring {
        cvs.extend_from_slice(&[center[0] * w, center[1] * w, center[2] * w, w]);
        cvs.extend_from_slice(&[
            (center[0] + r * cx) * w,
            (center[1] + r * cy) * w,
            center[2] * w,
            w,
        ]);
    }
    NurbsSurfaceSpec {
        rational: true,
        order: [3, 2],
        count: [9, 2],
        knots: [
            vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0],
            vec![0.0, 1.0],
        ],
        cvs,
    }
}

fn rational_cylinder_wall(r: f64, h: f64) -> NurbsSurfaceSpec {
    let s = FRAC_1_SQRT_2;
    let ring = [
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
    let mut cvs = Vec::with_capacity(9 * 2 * 4);
    for &(cx, cy, w) in &ring {
        let x = r * cx;
        let y = r * cy;
        cvs.extend_from_slice(&[x * w, y * w, 0.0, w]);
        cvs.extend_from_slice(&[x * w, y * w, h * w, w]);
    }
    NurbsSurfaceSpec {
        rational: true,
        order: [3, 2],
        count: [9, 2],
        knots: [
            vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0],
            vec![0.0, 1.0],
        ],
        cvs,
    }
}

#[test]
fn unit_square_xy_moments_exact_within_1e_12() {
    let sq = bilinear_quad(
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [1.0, 1.0, 0.0],
    );
    let m = surface_area_moments(&sq).unwrap();
    assert!((m.area - 1.0).abs() < 1e-12);
    assert!((m.centroid[0] - 0.5).abs() < 1e-12);
    assert!((m.centroid[1] - 0.5).abs() < 1e-12);
    assert!(m.centroid[2].abs() < 1e-12);

    assert!((m.centroid_moments[0] - 1.0 / 12.0).abs() < 1e-12);
    assert!((m.centroid_moments[1] - 1.0 / 12.0).abs() < 1e-12);
    assert!((m.centroid_moments[2] - 1.0 / 6.0).abs() < 1e-12);
    assert!(m.centroid_products[0].abs() < 1e-12);
    assert!((m.polar_moment - 1.0 / 6.0).abs() < 1e-12);

    assert!((m.world_moments[0] - 1.0 / 3.0).abs() < 1e-12);
    assert!((m.world_moments[1] - 1.0 / 3.0).abs() < 1e-12);
    assert!((m.world_moments[2] - 2.0 / 3.0).abs() < 1e-12);
    assert!((m.world_products[0] - 0.25).abs() < 1e-12);

    assert!((m.principal_moments[0] - 1.0 / 12.0).abs() < 1e-12);
    assert!((m.principal_moments[1] - 1.0 / 12.0).abs() < 1e-12);
    assert!((m.principal_moments[2] - 1.0 / 6.0).abs() < 1e-12);
    assert!((m.principal_radii_of_gyration[0] - (1.0 / 12.0_f64).sqrt()).abs() < 1e-12);
    assert!((m.principal_radii_of_gyration[2] - (1.0 / 6.0_f64).sqrt()).abs() < 1e-12);
    assert!(m.area_err < 1e-12);
    assert!(m.centroid_moments_err.iter().all(|&e| e < 1e-12));
}

#[test]
fn rational_disc_r1_moments_within_1e_9() {
    let disc_curve =
        planar_nurbs_area_moments(&rational_circle_curve(1.0, [0.0, 0.0, 0.0])).unwrap();
    let disc_srf = surface_area_moments(&rational_disc_surface(1.0, [0.0, 0.0, 0.0])).unwrap();

    for (label, m) in [("curve", disc_curve), ("surface", disc_srf)] {
        assert!(
            (m.area - PI).abs() <= 1e-9,
            "{label} area={} want {PI}",
            m.area
        );
        assert!(
            (m.centroid_moments[0] - PI / 4.0).abs() <= 1e-9,
            "{label} Ixx_c={} want {}",
            m.centroid_moments[0],
            PI / 4.0
        );
        assert!(
            (m.centroid_moments[1] - PI / 4.0).abs() <= 1e-9,
            "{label} Iyy_c={} want {}",
            m.centroid_moments[1],
            PI / 4.0
        );
        assert!(
            (m.centroid_moments[2] - PI / 2.0).abs() <= 1e-9,
            "{label} Izz_c={} want {}",
            m.centroid_moments[2],
            PI / 2.0
        );
        assert!(
            (m.polar_moment - PI / 2.0).abs() <= 1e-9,
            "{label} polar={} want {}",
            m.polar_moment,
            PI / 2.0
        );
        assert!(
            (m.principal_radii_of_gyration[0] - 0.5).abs() <= 1e-9,
            "{label} k1={}",
            m.principal_radii_of_gyration[0]
        );
        assert!(
            (m.principal_radii_of_gyration[2] - FRAC_1_SQRT_2).abs() <= 1e-9,
            "{label} k3={}",
            m.principal_radii_of_gyration[2]
        );
    }
}

#[test]
fn cylinder_wall_moments_compare_closed_form_within_1e_9() {
    let r = 3.0;
    let h = 8.0;
    let cyl = rational_cylinder_wall(r, h);
    let m = surface_area_moments(&cyl).unwrap();

    let exact_area = 2.0 * PI * r * h;
    let exact_ixx_c = exact_area * (0.5 * r * r + h * h / 12.0);
    let exact_izz_c = exact_area * r * r;
    let exact_polar = exact_area * (r * r + h * h / 12.0);

    assert!((m.area - exact_area).abs() <= 1e-9);
    assert!(m.centroid[0].abs() <= 1e-9);
    assert!(m.centroid[1].abs() <= 1e-9);
    assert!((m.centroid[2] - 0.5 * h).abs() <= 1e-9);

    assert!(
        (m.centroid_moments[0] - exact_ixx_c).abs() <= 1e-9,
        "Ixx_c={} want {exact_ixx_c}",
        m.centroid_moments[0]
    );
    assert!(
        (m.centroid_moments[1] - exact_ixx_c).abs() <= 1e-9,
        "Iyy_c={} want {exact_ixx_c}",
        m.centroid_moments[1]
    );
    assert!(
        (m.centroid_moments[2] - exact_izz_c).abs() <= 1e-9,
        "Izz_c={} want {exact_izz_c}",
        m.centroid_moments[2]
    );
    assert!((m.polar_moment - exact_polar).abs() <= 1e-9);

    let mut expected_principal = [exact_ixx_c, exact_ixx_c, exact_izz_c];
    expected_principal.sort_by(f64::total_cmp);
    for (got, want) in m.principal_moments.iter().zip(expected_principal) {
        assert!((got - want).abs() <= 1e-9);
    }
    for (got, want) in m.principal_radii_of_gyration.iter().zip(expected_principal) {
        assert!((got - (want / exact_area).sqrt()).abs() <= 1e-9);
    }
    // World moments via parallel-axis shift for centroid = (0, 0, h/2):
    // Ixx_w = Ixx_c + A * (h/2)^2, Izz_w = Izz_c.
    let expected_ixx_w = exact_ixx_c + exact_area * (0.5 * h).dpowi(2);
    assert!((m.world_moments[0] - expected_ixx_w).abs() <= 1e-9);
    assert!((m.world_moments[2] - exact_izz_c).abs() <= 1e-9);
}

#[test]
fn translated_rotated_rectangle_preserves_precision_and_principal_axes() {
    // 4 x 2 rectangle in local (u, v), rotated 30 deg in XY, tilted 25 deg around X,
    // and translated to (1e5, -5e4, 2.5e4).
    let a = 4.0;
    let b = 2.0;
    let theta = 30.0_f64.to_radians();
    let phi = 25.0_f64.to_radians();
    let shift = [100_000.0, -50_000.0, 25_000.0];

    let xform = |u: f64, v: f64| -> P3 {
        let xr = u * theta.dcos() - v * theta.dsin();
        let yr = u * theta.dsin() + v * theta.dcos();
        [
            shift[0] + xr,
            shift[1] + yr * phi.dcos(),
            shift[2] + yr * phi.dsin(),
        ]
    };

    let p00 = xform(-0.5 * a, -0.5 * b);
    let p10 = xform(0.5 * a, -0.5 * b);
    let p01 = xform(-0.5 * a, 0.5 * b);
    let p11 = xform(0.5 * a, 0.5 * b);
    let rect = bilinear_quad(p00, p10, p01, p11);
    let m = surface_area_moments(&rect).unwrap();

    // True area of the f64 corner coordinates (1e5 shift has ~1.5e-11 ULP per coordinate).
    let edge_u = [p10[0] - p00[0], p10[1] - p00[1], p10[2] - p00[2]];
    let edge_v = [p01[0] - p00[0], p01[1] - p00[1], p01[2] - p00[2]];
    let corner_area = (dot(cross(edge_u, edge_v), cross(edge_u, edge_v))).sqrt();
    assert!((m.area - corner_area).abs() < 1e-12);
    assert!((m.area - a * b).abs() < 1e-10);
    for (got, want) in m.centroid.iter().zip(shift) {
        assert!((got - want).abs() < 1e-9);
    }

    // Principal moments of a x b rectangle: a*b^3/12, b*a^3/12, a*b*(a^2+b^2)/12.
    let i1 = a * b.dpowi(3) / 12.0;
    let i2 = b * a.dpowi(3) / 12.0;
    let i3 = i1 + i2;
    assert!((m.principal_moments[0] - i1).abs() < 1e-9);
    assert!((m.principal_moments[1] - i2).abs() < 1e-9);
    assert!((m.principal_moments[2] - i3).abs() < 1e-9);

    // Orthonormality and right-handedness of principal axes.
    for i in 0..3 {
        assert!((dot(m.principal_axes[i], m.principal_axes[i]) - 1.0).abs() < 1e-12);
        for j in (i + 1)..3 {
            assert!(dot(m.principal_axes[i], m.principal_axes[j]).abs() < 1e-12);
        }
    }
    assert!(
        dot(
            cross(m.principal_axes[0], m.principal_axes[1]),
            m.principal_axes[2]
        ) > 1.0 - 1e-12
    );

    // Verify J_c * e_k = I_k * e_k.
    let jc = [
        [
            m.centroid_moments[0],
            -m.centroid_products[0],
            -m.centroid_products[2],
        ],
        [
            -m.centroid_products[0],
            m.centroid_moments[1],
            -m.centroid_products[1],
        ],
        [
            -m.centroid_products[2],
            -m.centroid_products[1],
            m.centroid_moments[2],
        ],
    ];
    for (k, &lambda) in m.principal_moments.iter().enumerate() {
        let e = m.principal_axes[k];
        for row in 0..3 {
            let je = dot(jc[row], e);
            assert!((je - lambda * e[row]).abs() < 1e-9);
        }
    }
}

#[test]
fn cumulative_multi_object_selection_parallel_axis_theorem() {
    // Part 1: NURBS surface square [0, 2] x [0, 2] at z = 0 (area = 4, centroid = (1, 1, 0))
    let p1 = surface_area_moments(&bilinear_quad(
        [0.0, 0.0, 0.0],
        [2.0, 0.0, 0.0],
        [0.0, 2.0, 0.0],
        [2.0, 2.0, 0.0],
    ))
    .unwrap();
    // Part 2: Closed planar rational circle r = 1 centered at (5, 0, 0) (area = pi)
    let p2 = planar_nurbs_area_moments(&rational_circle_curve(1.0, [5.0, 0.0, 0.0])).unwrap();
    // Part 3: Triangle mesh rectangle [0, 2] x [3, 5] at z = 4 (area = 4, centroid = (1, 4, 4))
    let verts = [
        [0.0, 3.0, 4.0],
        [2.0, 3.0, 4.0],
        [2.0, 5.0, 4.0],
        [0.0, 5.0, 4.0],
    ];
    let tris = [[0, 1, 2], [0, 2, 3]];
    let p3 = mesh_area_moments(&verts, &tris).unwrap();

    let combined = combine_area_moments(&[p1, p2, p3]).unwrap();
    let total_area = 4.0 + PI + 4.0;
    assert!((combined.area - total_area).abs() < 1e-10);

    let cx = (4.0 * 1.0 + PI * 5.0 + 4.0 * 1.0) / total_area;
    let cy = (4.0 * 1.0 + PI * 0.0 + 4.0 * 4.0) / total_area;
    let cz = (4.0 * 0.0 + PI * 0.0 + 4.0 * 4.0) / total_area;
    assert!((combined.centroid[0] - cx).abs() < 1e-10);
    assert!((combined.centroid[1] - cy).abs() < 1e-10);
    assert!((combined.centroid[2] - cz).abs() < 1e-10);

    // Independent world Izz = sum (Izz_c_i + A_i * (cx_i^2 + cy_i^2)).
    let izz_w_want = (4.0 * 4.0 / 6.0 + 4.0 * (1.0 + 1.0))
        + (PI / 2.0 + PI * 25.0)
        + (4.0 * 4.0 / 6.0 + 4.0 * (1.0 + 16.0));
    assert!((combined.world_moments[2] - izz_w_want).abs() < 1e-9);

    // Verify parallel-axis identity: Izz_w == Izz_c + A * (cx^2 + cy^2).
    let izz_c_from_world = combined.world_moments[2] - total_area * (cx * cx + cy * cy);
    assert!((combined.centroid_moments[2] - izz_c_from_world).abs() < 1e-9);
}

#[test]
fn polysurface_and_encoded_curve_record_and_refusals() {
    // Two opposite faces of a 1x1x1 cube at z = 0 and z = 1.
    let f0 = bilinear_quad(
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        [1.0, 1.0, 0.0],
    );
    let f1 = bilinear_quad(
        [0.0, 0.0, 1.0],
        [1.0, 0.0, 1.0],
        [0.0, 1.0, 1.0],
        [1.0, 1.0, 1.0],
    );
    let poly = surfaces_area_moments(&[f0, f1]).unwrap();
    assert!((poly.area - 2.0).abs() < 1e-12);
    assert!((poly.centroid[2] - 0.5).abs() < 1e-12);
    // Izz_c = 2 * (1/6) = 1/3; Ixx_c = 2 * (1/12 + 1 * 0.25) = 2/3.
    assert!((poly.centroid_moments[2] - 1.0 / 3.0).abs() < 1e-12);
    assert!((poly.centroid_moments[0] - 2.0 / 3.0).abs() < 1e-12);

    // Closed planar curve [0,2]x[0,3] rectangle at z = 1.
    let rect_curve = NurbsCurveSpec {
        rational: false,
        order: 2,
        knots: vec![0.0, 1.0, 2.0, 3.0, 4.0],
        cvs: vec![
            0.0, 0.0, 1.0, 2.0, 0.0, 1.0, 2.0, 3.0, 1.0, 0.0, 3.0, 1.0, 0.0, 0.0, 1.0,
        ],
    };
    let rect_m = planar_nurbs_area_moments(&rect_curve).unwrap();
    assert!((rect_m.area - 6.0).abs() < 1e-12);
    assert!((rect_m.centroid_moments[0] - 2.0 * 27.0 / 12.0).abs() < 1e-12);
    assert!((rect_m.centroid_moments[1] - 3.0 * 8.0 / 12.0).abs() < 1e-12);
    assert!(matches!(
        planar_curve_record_area_moments(b"bad"),
        Err(AreaMomentsError::InvalidInput(_))
    ));

    // Open curve and non-planar curve are refused.
    let open = NurbsCurveSpec {
        rational: false,
        order: 2,
        knots: vec![0.0, 1.0, 2.0],
        cvs: vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 0.0],
    };
    assert!(matches!(
        planar_nurbs_area_moments(&open),
        Err(AreaMomentsError::NoRegion(_))
    ));
    let saddle = NurbsCurveSpec {
        rational: false,
        order: 2,
        knots: vec![0.0, 1.0, 2.0, 3.0, 4.0],
        cvs: vec![
            0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 2.0, 2.0, 1.0, 0.0, 2.0, 0.0, 0.0, 0.0, 0.0,
        ],
    };
    assert!(matches!(
        planar_nurbs_area_moments(&saddle),
        Err(AreaMomentsError::NoRegion(_))
    ));

    // Zero-area mesh and invalid surface record refused.
    assert!(matches!(
        mesh_area_moments(
            &[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]],
            &[[0, 1, 2]]
        ),
        Err(AreaMomentsError::NoRegion(_))
    ));
    assert!(matches!(
        surface_record_area_moments(b"bad"),
        Err(AreaMomentsError::InvalidInput(_))
    ));
}

#[test]
fn c_abi_all_exports_and_error_guards() {
    let disc = rational_circle_curve(1.0, [0.0, 0.0, 0.0]);
    let mut out_curve = MaybeUninit::<[f64; RESULT_LEN]>::uninit();
    let code = unsafe {
        narwhal_pure_core_planar_nurbs_area_moments_v1(
            disc.order,
            disc.knots.as_ptr(),
            disc.knots.len(),
            disc.cvs.as_ptr(),
            disc.cvs.len() / 4,
            1,
            out_curve.as_mut_ptr().cast(),
        )
    };
    assert_eq!(code, OK);
    let m_curve = AreaMoments::from_array(&unsafe { out_curve.assume_init() }).unwrap();
    assert!((m_curve.polar_moment - PI / 2.0).abs() <= 1e-9);

    let verts = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 0.0];
    let tris = [0u32, 1, 2, 0, 2, 3];
    let mut out_mesh = MaybeUninit::<[f64; RESULT_LEN]>::uninit();
    let code = unsafe {
        narwhal_pure_core_mesh_area_moments_v1(
            verts.as_ptr(),
            4,
            tris.as_ptr(),
            2,
            out_mesh.as_mut_ptr().cast(),
        )
    };
    assert_eq!(code, OK);
    let m_mesh = AreaMoments::from_array(&unsafe { out_mesh.assume_init() }).unwrap();
    assert!((m_mesh.centroid_moments[2] - 1.0 / 6.0).abs() < 1e-12);

    let mut both = Vec::with_capacity(RESULT_LEN * 2);
    both.extend_from_slice(&m_curve.to_array());
    both.extend_from_slice(&m_mesh.to_array());
    let mut out_comb = MaybeUninit::<[f64; RESULT_LEN]>::uninit();
    let code = unsafe {
        narwhal_pure_core_combine_area_moments_v1(both.as_ptr(), 2, out_comb.as_mut_ptr().cast())
    };
    assert_eq!(code, OK);
    let m_comb = AreaMoments::from_array(&unsafe { out_comb.assume_init() }).unwrap();
    assert!((m_comb.area - (PI + 1.0)).abs() <= 1e-9);

    // Null & bad inputs leave sentinel untouched.
    let mut sentinel = [123.0_f64; RESULT_LEN];
    assert_eq!(
        unsafe {
            narwhal_pure_core_combine_area_moments_v1(std::ptr::null(), 0, sentinel.as_mut_ptr())
        },
        NO_REGION
    );
    assert_eq!(
        unsafe {
            narwhal_pure_core_nurbs_surface_area_moments_v1(
                2,
                2,
                std::ptr::null(),
                2,
                std::ptr::null(),
                2,
                std::ptr::null(),
                2,
                2,
                0,
                sentinel.as_mut_ptr(),
            )
        },
        ERR_NULL
    );
    assert_eq!(
        unsafe {
            narwhal_pure_core_combine_area_moments_v1(
                both.as_ptr(),
                MAX_TOTAL_RECORDS + 1,
                sentinel.as_mut_ptr(),
            )
        },
        ERR_INPUT
    );
    assert!(sentinel.iter().all(|&v| v == 123.0));
}

#[test]
fn small_scale_large_shift_warped_rational_and_short_span_edge_cases() {
    // 1. Scale-relative Jacobi & axes for tiny 4e-4 x 2e-4 rectangle rotated 45 degrees in XY.
    let (w, h) = (4e-4_f64, 2e-4_f64);
    let theta = PI / 4.0;
    let rot = |x: f64, y: f64| -> P3 {
        [
            x * theta.dcos() - y * theta.dsin(),
            x * theta.dsin() + y * theta.dcos(),
            0.0,
        ]
    };
    let small_rect = bilinear_quad(
        rot(-0.5 * w, -0.5 * h),
        rot(0.5 * w, -0.5 * h),
        rot(-0.5 * w, 0.5 * h),
        rot(0.5 * w, 0.5 * h),
    );
    let ms = surface_area_moments(&small_rect).unwrap();
    let area_small = w * h;
    let i1_want = area_small * h * h / 12.0;
    let i2_want = area_small * w * w / 12.0;
    assert!((ms.principal_moments[0] - i1_want).abs() <= i1_want * 1e-9);
    assert!((ms.principal_moments[1] - i2_want).abs() <= i2_want * 1e-9);
    assert!(ms.principal_axes_err[0] < 1e-6);
    assert!(ms.principal_axes_err[1] < 1e-6);
    assert!(dot(ms.principal_axes[0], [theta.dcos(), theta.dsin(), 0.0]).abs() > 1.0 - 1e-9);

    // 2. Large translation T = 2^52 keeps triangle & two-face parallel-axis moments exact.
    let big = (1u64 << 52) as f64;
    let tri_shifted = mesh_area_moments(
        &[[big, 0.0, 0.0], [big + 1.0, 0.0, 0.0], [big, 1.0, 0.0]],
        &[[0, 1, 2]],
    )
    .unwrap();
    // Triangle (0,0)-(1,0)-(0,1) has area 0.5 and centroidal Sxx = Syy = 1/36 -> Ixx_c = 1/36.
    assert!((tri_shifted.centroid_moments[0] - 1.0 / 36.0).abs() < 1e-12);
    assert!((tri_shifted.centroid_moments[1] - 1.0 / 36.0).abs() < 1e-12);
    assert!((tri_shifted.centroid_moments[2] - 1.0 / 18.0).abs() < 1e-12);

    // Two unit squares at x=[big, big+1] and x=[big+1, big+2] -> dx = +/- 0.5 -> Iyy_c = 2*(1/12 + 0.25) = 2/3.
    let face_a = surface_area_moments(&bilinear_quad(
        [big, 0.0, 0.0],
        [big + 1.0, 0.0, 0.0],
        [big, 1.0, 0.0],
        [big + 1.0, 1.0, 0.0],
    ))
    .unwrap();
    let face_b = surface_area_moments(&bilinear_quad(
        [big + 1.0, 0.0, 0.0],
        [big + 2.0, 0.0, 0.0],
        [big + 1.0, 1.0, 0.0],
        [big + 2.0, 1.0, 0.0],
    ))
    .unwrap();
    let paired = combine_area_moments(&[face_a, face_b]).unwrap();
    assert!((paired.centroid_moments[1] - 2.0 / 3.0).abs() < 1e-12);

    // 3. Warped bilinear surface refines past 4-point error.
    let warped = bilinear_quad(
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [0.0, -0.5, 0.001],
        [1.0, 0.5, 0.001],
    );
    let mw = surface_area_moments(&warped).unwrap();
    // ∬ sqrt(1 + (u - 0.5)^2 + ...) ≈ 0.25000833... (far from 4-point 0.26064).
    assert!(mw.area < 0.251 && mw.area > 0.249);

    // 4. Steep rational weight ratio (w=1e-9 at u=0, w=1 at u=1) over unit square.
    let w0 = 1e-9_f64;
    let steep = NurbsSurfaceSpec {
        rational: true,
        order: [2, 2],
        count: [2, 2],
        knots: [vec![0.0, 1.0], vec![0.0, 1.0]],
        cvs: vec![
            0.0, 0.0, 0.0, w0, // (u=0, v=0)
            0.0, w0, 0.0, w0, // (u=0, v=1)
            1.0, 0.0, 0.0, 1.0, // (u=1, v=0)
            1.0, 1.0, 0.0, 1.0, // (u=1, v=1)
        ],
    };
    let mr = surface_area_moments(&steep).unwrap();
    assert!((mr.area - 1.0).abs() < 1e-9);
    assert!((mr.centroid_moments[0] - 1.0 / 12.0).abs() < 1e-9);
    assert!((mr.centroid_moments[1] - 1.0 / 12.0).abs() < 1e-9);

    // 5. Short parameter spans [0, 1e-13, 1] and non-uniform curve knots [0, 0.001, 0.002, 0.003, 1].
    let short_span_srf = NurbsSurfaceSpec {
        rational: false,
        order: [2, 2],
        count: [3, 2],
        knots: [vec![0.0, 1e-13, 1.0], vec![0.0, 1.0]],
        cvs: vec![
            0.0, 0.0, 0.0, 0.0, 1.0, 0.0, // u=0
            0.5, 0.0, 0.0, 0.5, 1.0, 0.0, // u=1e-13 carries half of [0,1]x[0,1]
            1.0, 0.0, 0.0, 1.0, 1.0, 0.0, // u=1
        ],
    };
    let ms_short = surface_area_moments(&short_span_srf).unwrap();
    assert!((ms_short.area - 1.0).abs() < 1e-12);

    let skewed_sq_curve = NurbsCurveSpec {
        rational: false,
        order: 2,
        knots: vec![0.0, 0.001, 0.002, 0.003, 1.0],
        cvs: vec![
            0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0,
        ],
    };
    let mc_skew = planar_nurbs_area_moments(&skewed_sq_curve).unwrap();
    assert!((mc_skew.area - 1.0).abs() < 1e-12);

    // 6. Negative error estimate is rejected cleanly.
    let mut bad_arr = ms_short.to_array();
    bad_arr[43] = -1.0; // centroid_products_err[0]
    assert!(AreaMoments::from_array(&bad_arr).is_none());
    let mut bad_struct = ms_short;
    bad_struct.centroid_products_err[0] = -1.0;
    assert!(matches!(
        combine_area_moments(&[bad_struct]),
        Err(AreaMomentsError::InvalidInput(_))
    ));
}
