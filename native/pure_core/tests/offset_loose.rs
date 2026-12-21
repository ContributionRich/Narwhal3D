//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Integration tests for Issue #501 (`Offset Loose=Yes`: Greville edit-point
//! offset preserving exact NURBS degree, knot vector, CV count, and weights,
//! exact rational circle offset, and unjoined polyline segments).

use narwhal_pure_core::curve_offset::{curve_offset, Nc, Options, CAP_NONE, KIND_NURBS};
use narwhal_pure_core::detmath::DetMath;
use narwhal_pure_core::nearest::Nurbs;
use narwhal_pure_core::offset_corners::{offset_loose_polyline, OffsetSegment, Vec3, CORNER_SHARP};
use narwhal_pure_core::offset_loose::{
    greville_abscissae, offset_loose_nurbs, OffsetLooseError, MAX_LOOSE_CVS,
};

const Z: [f64; 3] = [0.0, 0.0, 1.0];

/// `Loose=Yes` through the command's own route; the result keeps the degree and knots.
fn loose(
    cvs: &[f64],
    knots: &[f64],
    degree: usize,
    rational: bool,
    normal: [f64; 3],
    distance: f64,
) -> Result<Vec<f64>, String> {
    let c = Nc {
        kind: KIND_NURBS,
        degree,
        rational,
        knots: knots.to_vec(),
        cvs: cvs.to_vec(),
    };
    let o = Options {
        corner: CORNER_SHARP,
        cap: CAP_NONE,
        loose: true,
        trim: true,
        tolerance: 1e-3,
    };
    let r = curve_offset(&c, distance, normal, &o)?;
    assert_eq!((r.objects.len(), r.objects[0].len()), (1, 1));
    let out = &r.objects[0][0];
    assert_eq!((out.degree, out.rational), (degree, rational));
    assert_eq!(out.knots, knots);
    Ok(out.cvs.clone())
}

fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

fn unit_in_plane_normal(tan: [f64; 3], n: [f64; 3]) -> [f64; 3] {
    let c = [
        n[1] * tan[2] - n[2] * tan[1],
        n[2] * tan[0] - n[0] * tan[2],
        n[0] * tan[1] - n[1] * tan[0],
    ];
    let m = (c[0] * c[0] + c[1] * c[1] + c[2] * c[2]).sqrt();
    [c[0] / m, c[1] / m, c[2] / m]
}

#[test]
fn issue_501_degree3_7cv_nurbs_offset_2_preserves_structure_and_greville_edit_points() {
    let pts = [
        [0.0, 0.0, 0.0],
        [1.2, 2.4, 0.0],
        [2.8, 3.1, 0.0],
        [4.5, 1.4, 0.0],
        [6.0, -0.8, 0.0],
        [7.8, 0.6, 0.0],
        [9.5, 2.2, 0.0],
    ];
    let weights = [1.0, 1.4, 0.85, 1.7, 1.1, 0.9, 1.0];
    let nonrational_cvs: Vec<f64> = pts.iter().flat_map(|p| [p[0], p[1], p[2], 1.0]).collect();
    let rational_cvs: Vec<f64> = pts
        .iter()
        .zip(weights.iter())
        .flat_map(|(p, &w)| [p[0] * w, p[1] * w, p[2] * w, w])
        .collect();
    // Non-uniform openNURBS knot vector for degree 3, 7 CVs (length 7 + 3 - 1 = 9).
    let knots = [-1.0, -1.0, -1.0, -0.2, 0.7, 2.1, 3.5, 3.5, 3.5];

    for (rational, cvs) in [(false, &nonrational_cvs), (true, &rational_cvs)] {
        for distance in [2.0, -2.0] {
            let out_cvs = loose(cvs, &knots, 3, rational, Z, distance).expect("valid offset");
            assert_eq!(out_cvs.len(), cvs.len());
            assert_eq!(out_cvs.len() / 4, 7);

            // Weights preserved verbatim.
            for (i, chunk) in out_cvs.chunks_exact(4).enumerate() {
                let expected_w = if rational { weights[i] } else { 1.0 };
                assert!((chunk[3] - expected_w).abs() < 1e-15);
            }

            let src = Nurbs::new(4, &knots, cvs, rational).expect("valid source");
            let dst = Nurbs::new(4, &knots, &out_cvs, rational).expect("valid result");
            assert_eq!(src.degree_and_knots(), dst.degree_and_knots());

            let greville = greville_abscissae(&knots, 7, 3).expect("greville");
            for &g in &greville {
                let [e_in, d1] = src.point_and_tangent(g);
                let n_in = unit_in_plane_normal(d1, Z);
                let expected = [
                    e_in[0] + distance * n_in[0],
                    e_in[1] + distance * n_in[1],
                    e_in[2] + distance * n_in[2],
                ];
                let e_out = dst.point(g);
                assert!(
                    dist3(e_out, expected) < 1e-9,
                    "rational={rational}, d={distance}, g={g}: got {e_out:?}, expected {expected:?}"
                );
            }
        }
    }
}

#[test]
fn issue_501_rational_degree2_9cv_circle_offset_1_is_exact_over_1000_samples() {
    let r = 5.0;
    let center = [3.0, -2.0, 1.5];
    let s2 = std::f64::consts::FRAC_1_SQRT_2;
    let offsets = [
        [r, 0.0, 0.0, 1.0],
        [r, r, 0.0, s2],
        [0.0, r, 0.0, 1.0],
        [-r, r, 0.0, s2],
        [-r, 0.0, 0.0, 1.0],
        [-r, -r, 0.0, s2],
        [0.0, -r, 0.0, 1.0],
        [r, -r, 0.0, s2],
        [r, 0.0, 0.0, 1.0],
    ];
    let cvs: Vec<f64> = offsets
        .iter()
        .flat_map(|p| {
            let w = p[3];
            [
                (center[0] + p[0]) * w,
                (center[1] + p[1]) * w,
                (center[2] + p[2]) * w,
                w,
            ]
        })
        .collect();
    // Custom domain [0, 4] to prove knots are preserved identically (not rebuilt as [0, 2*pi]).
    let knots = [0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0];

    // Outward offset (+1) using (0, 0, -1) for CCW XY circle, and inward (-1) using (0, 0, 1).
    for (normal, dist, expected_r) in [([0.0, 0.0, -1.0], 1.0, r + 1.0), (Z, 1.0, r - 1.0)] {
        let out_cvs = loose(&cvs, &knots, 2, true, normal, dist).expect("circle");
        assert_eq!(out_cvs.len(), 9 * 4);
        for (i, chunk) in out_cvs.chunks_exact(4).enumerate() {
            assert!((chunk[3] - offsets[i][3]).abs() < 1e-15);
        }

        let dst = Nurbs::new(3, &knots, &out_cvs, true).expect("valid offset circle");
        assert_eq!(dst.degree_and_knots(), (2, knots.as_slice()));

        let (t0, t1) = dst.domain();
        for i in 0..=1000 {
            let u = t0 + (t1 - t0) * (i as f64) / 1000.0;
            let p = dst.point(u);
            assert!(
                (p[2] - center[2]).abs() < 1e-12,
                "sample {i} drifted out of plane"
            );
            let rad = ((p[0] - center[0]).dpowi(2) + (p[1] - center[1]).dpowi(2)).sqrt();
            assert!(
                (rad - expected_r).abs() < 1e-9,
                "sample {i} at u={u}: radius={rad}, expected {expected_r}"
            );
        }
    }
}

#[test]
fn issue_501_l_polyline_10x10_returns_two_unjoined_lines() {
    let verts = [
        Vec3(0.0, 0.0, 0.0),
        Vec3(10.0, 0.0, 0.0),
        Vec3(10.0, 10.0, 0.0),
    ];
    let segs = offset_loose_polyline(&verts, Vec3(0.0, 0.0, 1.0), -1.0, false).expect("loose L");
    assert_eq!(segs.len(), 2);
    match (&segs[0], &segs[1]) {
        (OffsetSegment::Line(a0, b0), OffsetSegment::Line(a1, b1)) => {
            assert!((a0.0 - 0.0).abs() < 1e-12 && (a0.1 + 1.0).abs() < 1e-12);
            assert!((b0.0 - 10.0).abs() < 1e-12 && (b0.1 + 1.0).abs() < 1e-12);
            assert!((a1.0 - 11.0).abs() < 1e-12 && (a1.1 - 0.0).abs() < 1e-12);
            assert!((b1.0 - 11.0).abs() < 1e-12 && (b1.1 - 10.0).abs() < 1e-12);
            // Corner stays broken: end of seg 0 does not meet start of seg 1.
            let gap = ((b0.0 - a1.0).dpowi(2) + (b0.1 - a1.1).dpowi(2)).sqrt();
            assert!((gap - std::f64::consts::SQRT_2).abs() < 1e-12);
        }
        _ => panic!("expected two unjoined Line segments"),
    }
}

#[test]
fn periodic_closed_cubic_nurbs_preserves_knots_and_seam_closure() {
    let m = 14usize;
    let p = 3usize;
    let n = m + p;
    let mut cvs = Vec::with_capacity(n * 4);
    for i in 0..m {
        let ang = std::f64::consts::TAU * (i as f64) / (m as f64);
        let rad = 4.0 + 0.35 * (3.0 * ang).dcos();
        cvs.extend_from_slice(&[rad * ang.dcos(), rad * ang.dsin(), 0.0, 1.0]);
    }
    for j in 0..p {
        let base = 4 * j;
        let wrapped = [cvs[base], cvs[base + 1], cvs[base + 2], cvs[base + 3]];
        cvs.extend_from_slice(&wrapped);
    }
    // openNURBS periodic uniform knots for m=14, p=3 (length n + p - 1 = 19): -2..=16.
    let knots: Vec<f64> = (-2..=(m as isize + 2)).map(|k| k as f64).collect();
    assert_eq!(knots.len(), n + p - 1);

    let dist = -0.5;
    let out_cvs = loose(&cvs, &knots, p, false, Z, dist).expect("periodic offset");
    assert_eq!(out_cvs.len(), n * 4);
    for j in 0..p {
        assert_eq!(
            &out_cvs[4 * j..4 * j + 4],
            &out_cvs[4 * (m + j)..4 * (m + j) + 4]
        );
    }

    let src = Nurbs::new(4, &knots, &cvs, false).expect("src");
    let dst = Nurbs::new(4, &knots, &out_cvs, false).expect("dst");
    let (t0, t1) = dst.domain();
    assert!(dist3(dst.point(t0), dst.point(t1)) < 1e-12);

    let greville = greville_abscissae(&knots, n, p).expect("greville");
    for &g in &greville {
        if g >= t0 && g <= t1 {
            let [e_in, d1] = src.point_and_tangent(g);
            let n_in = unit_in_plane_normal(d1, Z);
            let expected = [
                e_in[0] + dist * n_in[0],
                e_in[1] + dist * n_in[1],
                e_in[2] + dist * n_in[2],
            ];
            assert!(dist3(dst.point(g), expected) < 1e-9);
        }
    }
}

/// A closed curve with a clamped seam that is smooth there stays closed.
#[test]
fn a_clamped_closed_curve_stays_closed() {
    let p = [
        [0.0, 0.0],
        [2.0, 0.0],
        [5.0, 3.0],
        [0.0, 7.0],
        [-5.0, 3.0],
        [-3.0, 0.0],
        [0.0, 0.0],
    ];
    let cvs: Vec<f64> = p.iter().flat_map(|p| [p[0], p[1], 0.0, 1.0]).collect();
    let knots = [0.0, 0.0, 0.0, 1.0, 2.0, 3.0, 4.0, 4.0, 4.0];
    let out = loose(&cvs, &knots, 3, false, Z, -0.5).unwrap();
    let c = Nurbs::new(4, &knots, &out, false).unwrap();
    let (start, end) = (c.point(0.0), c.point(4.0));
    assert!(dist3(start, end) < 1e-12);
    assert!(dist3(start, [0.0, -0.5, 0.0]) < 1e-12);
}

#[test]
fn unusable_input_is_refused_by_name() {
    let knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
    let bad_weight = [
        0.0, 0.0, 0.0, 1.0, 1.0, 2.0, 0.0, 0.0, 3.0, 2.0, 0.0, 1.0, 4.0, 0.0, 0.0, 1.0,
    ];
    let good = [
        0.0, 0.0, 0.0, 1.0, 1.0, 2.0, 0.0, 1.0, 3.0, 2.0, 0.0, 1.0, 4.0, 0.0, 0.0, 1.0,
    ];
    for (r, e) in [
        (
            offset_loose_nurbs(&bad_weight, &knots, 3, true, Z, 1.0),
            OffsetLooseError::InvalidInput,
        ),
        (
            offset_loose_nurbs(&good, &knots, 3, false, [0.0; 3], 1.0),
            OffsetLooseError::ZeroNormal,
        ),
        (
            offset_loose_nurbs(&good, &knots, 3, false, Z, f64::NAN),
            OffsetLooseError::InvalidInput,
        ),
    ] {
        assert_eq!(r, Err(e));
        assert!(e.message().starts_with("Offset: Loose"));
    }
}

/// The size limit reaches the command as its own message.
#[test]
fn a_curve_over_the_control_point_limit_is_refused_by_name() {
    let n = MAX_LOOSE_CVS + 1;
    let cvs: Vec<f64> = (0..n)
        .flat_map(|i| [i as f64, (i % 2) as f64, 0.0, 1.0])
        .collect();
    let mut knots = vec![0.0; 3];
    knots.extend((1..n - 3).map(|k| k as f64));
    knots.extend([(n - 3) as f64; 3]);
    let e = loose(&cvs, &knots, 3, false, Z, 0.1).unwrap_err();
    assert_eq!(e, OffsetLooseError::TooManyControlPoints.message());
}
