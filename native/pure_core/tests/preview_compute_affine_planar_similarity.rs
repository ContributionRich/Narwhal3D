//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Literal controls for `planar_similarity_affine16`: the similarity that equals a
//! (possibly non-uniform) affine map on one plane, so planar geometry takes the exact
//! similarity transform path instead of a general rebuild.

use narwhal_pure_core::preview_compute_affine_coordination::{
    is_similarity_affine16, narwhal_pure_core_affine_planar_similarity_v1,
    planar_similarity_affine16, STATUS_INVALID_INPUT, STATUS_INVALID_POINTER,
    STATUS_NOT_PLANAR_SIMILARITY, STATUS_OK,
};

fn apply(m: &[f64; 16], p: [f64; 3]) -> [f64; 3] {
    [
        m[0] * p[0] + m[1] * p[1] + m[2] * p[2] + m[3],
        m[4] * p[0] + m[5] * p[1] + m[6] * p[2] + m[7],
        m[8] * p[0] + m[9] * p[1] + m[10] * p[2] + m[11],
    ]
}

fn linear(m: &[f64; 16], v: [f64; 3]) -> [f64; 3] {
    [
        m[0] * v[0] + m[1] * v[1] + m[2] * v[2],
        m[4] * v[0] + m[5] * v[1] + m[6] * v[2],
        m[8] * v[0] + m[9] * v[1] + m[10] * v[2],
    ]
}

fn close3(a: [f64; 3], b: [f64; 3], tol: f64) {
    for i in 0..3 {
        assert!((a[i] - b[i]).abs() <= tol, "{a:?} != {b:?}");
    }
}

/// a 1-D scale by `k` along unit `d` about point `c` (the gumball's scale handle)
fn scale_1d(k: f64, d: [f64; 3], c: [f64; 3]) -> [f64; 16] {
    let mut m = [0.0; 16];
    for r in 0..3 {
        for col in 0..3 {
            let id = if r == col { 1.0 } else { 0.0 };
            m[r * 4 + col] = id + (k - 1.0) * d[r] * d[col];
        }
    }
    for r in 0..3 {
        let lc = m[r * 4] * c[0] + m[r * 4 + 1] * c[1] + m[r * 4 + 2] * c[2];
        m[r * 4 + 3] = c[r] - lc;
    }
    m[15] = 1.0;
    m
}

/// points spread over the plane through `o` spanned by `e1`, `e2`
fn plane_points(o: [f64; 3], e1: [f64; 3], e2: [f64; 3]) -> Vec<[f64; 3]> {
    let mut out = Vec::new();
    for (s, t) in [(0.0, 0.0), (7.5, -3.0), (-12.25, 4.0), (100.0, 33.0)] {
        out.push([
            o[0] + s * e1[0] + t * e2[0],
            o[1] + s * e1[1] + t * e2[1],
            o[2] + s * e1[2] + t * e2[2],
        ]);
    }
    out
}

fn assert_agrees_on_plane(m: &[f64; 16], s: &[f64; 16], o: [f64; 3], e1: [f64; 3], e2: [f64; 3]) {
    assert_eq!(is_similarity_affine16(s), Ok(true));
    for p in plane_points(o, e1, e2) {
        close3(apply(s, p), apply(m, p), 1e-11);
    }
}

#[test]
fn scale_along_normal_about_a_point_on_the_plane_is_identity_on_it() {
    // the measured case: a planar face in y = 2.6329... scaled 0.71819 along y
    let o = [-9.0, 2.632_968_187_332_154, 4.0];
    let m = scale_1d(
        0.718_19,
        [0.0, 1.0, 0.0],
        [-9.5, 2.632_968_187_332_154, 5.0],
    );
    assert_eq!(is_similarity_affine16(&m), Ok(false));
    let s = planar_similarity_affine16(&m, &o, &[0.0, 1.0, 0.0])
        .unwrap()
        .expect("similar on the plane");
    assert_agrees_on_plane(&m, &s, o, [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]);
    close3(linear(&s, [0.0, 1.0, 0.0]), [0.0, 1.0, 0.0], 1e-15);
    close3(
        apply(&s, [3.0, 2.632_968_187_332_154, -1.0]),
        [3.0, 2.632_968_187_332_154, -1.0],
        1e-14,
    );
}

#[test]
fn scale_along_normal_about_an_off_plane_point_is_a_translation() {
    let o = [0.0, 2.0, 0.0];
    let m = scale_1d(0.5, [0.0, 1.0, 0.0], [0.0, 0.0, 0.0]);
    let s = planar_similarity_affine16(&m, &o, &[0.0, -3.0, 0.0])
        .unwrap()
        .unwrap();
    assert_agrees_on_plane(&m, &s, o, [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]);
    close3(apply(&s, [5.0, 2.0, 7.0]), [5.0, 1.0, 7.0], 1e-15);
}

#[test]
fn tilted_plane_scaled_along_its_normal_and_uniform_in_plane_scale() {
    let r3 = 1.0 / 3.0_f64.sqrt();
    let n = [r3, r3, r3];
    let e1 = [
        std::f64::consts::FRAC_1_SQRT_2,
        -std::f64::consts::FRAC_1_SQRT_2,
        0.0,
    ];
    let e2 = [
        n[1] * e1[2] - n[2] * e1[1],
        n[2] * e1[0] - n[0] * e1[2],
        n[0] * e1[1] - n[1] * e1[0],
    ];
    let o = [1.0, 2.0, 3.0];
    let m = scale_1d(3.25, n, [4.0, -1.0, 0.5]);
    let s = planar_similarity_affine16(&m, &o, &n).unwrap().unwrap();
    assert_agrees_on_plane(&m, &s, o, e1, e2);
    // uniform 2 inside the plane, 0.25 across it: a similarity of ratio 2 on the plane
    let mut m2 = scale_1d(0.125, n, o);
    for r in 0..3 {
        for c in 0..4 {
            m2[r * 4 + c] *= 2.0;
        }
    }
    let s2 = planar_similarity_affine16(&m2, &o, &n).unwrap().unwrap();
    assert_agrees_on_plane(&m2, &s2, o, e1, e2);
}

#[test]
fn a_mirror_keeps_the_maps_orientation() {
    // reflect through y = 0 composed with a 0.5 squash in y: det < 0
    let m = scale_1d(-0.5, [0.0, 1.0, 0.0], [0.0, 0.0, 0.0]);
    let s = planar_similarity_affine16(&m, &[0.0, 0.0, 0.0], &[0.0, 1.0, 0.0])
        .unwrap()
        .unwrap();
    assert_agrees_on_plane(&m, &s, [0.0; 3], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]);
    // the face normal flips, exactly as under `m`
    close3(linear(&s, [0.0, 1.0, 0.0]), [0.0, -1.0, 0.0], 1e-15);
}

#[test]
fn in_plane_non_uniform_and_degenerate_maps_are_declined() {
    let o = [0.0, 2.0, 0.0];
    let ny = [0.0, 1.0, 0.0];
    // x-scale of a y-plane changes its shape: not a similarity on it
    let m = scale_1d(2.0, [1.0, 0.0, 0.0], [0.0, 0.0, 0.0]);
    assert_eq!(planar_similarity_affine16(&m, &o, &ny), Ok(None));
    // a scale by 0 along the normal collapses it: orientation undefined
    let z = scale_1d(0.0, ny, o);
    assert_eq!(planar_similarity_affine16(&z, &o, &ny), Ok(None));
    // a shear inside the plane
    let mut sh = scale_1d(1.0, ny, o);
    sh[2] = 0.3;
    assert_eq!(planar_similarity_affine16(&sh, &o, &ny), Ok(None));
    assert_eq!(
        planar_similarity_affine16(&m, &o, &[0.0, 0.0, 0.0]),
        Err(STATUS_INVALID_INPUT)
    );
    assert_eq!(
        planar_similarity_affine16(&m, &[f64::NAN, 0.0, 0.0], &ny),
        Err(STATUS_INVALID_INPUT)
    );
}

#[test]
fn c_abi_statuses_and_transactional_output() {
    let m = scale_1d(0.7, [0.0, 1.0, 0.0], [0.0, 2.0, 0.0]);
    let plane = [0.0, 2.0, 0.0, 0.0, 1.0, 0.0];
    let mut out = [9.0_f64; 16];
    let code = unsafe {
        narwhal_pure_core_affine_planar_similarity_v1(m.as_ptr(), plane.as_ptr(), out.as_mut_ptr())
    };
    assert_eq!(code, STATUS_OK);
    assert_eq!(
        Some(out),
        planar_similarity_affine16(&m, &[0.0, 2.0, 0.0], &[0.0, 1.0, 0.0]).unwrap()
    );

    let x = scale_1d(2.0, [1.0, 0.0, 0.0], [0.0, 0.0, 0.0]);
    let mut out = [9.0_f64; 16];
    let code = unsafe {
        narwhal_pure_core_affine_planar_similarity_v1(x.as_ptr(), plane.as_ptr(), out.as_mut_ptr())
    };
    assert_eq!(code, STATUS_NOT_PLANAR_SIMILARITY);
    assert_eq!(out, [9.0; 16]);

    let bad = [0.0, 2.0, 0.0, 0.0, 0.0, 0.0];
    let code = unsafe {
        narwhal_pure_core_affine_planar_similarity_v1(m.as_ptr(), bad.as_ptr(), out.as_mut_ptr())
    };
    assert_eq!(code, STATUS_INVALID_INPUT);
    assert_eq!(out, [9.0; 16]);

    let code = unsafe {
        narwhal_pure_core_affine_planar_similarity_v1(
            std::ptr::null(),
            plane.as_ptr(),
            out.as_mut_ptr(),
        )
    };
    assert_eq!(code, STATUS_INVALID_POINTER);
    let code = unsafe {
        narwhal_pure_core_affine_planar_similarity_v1(
            m.as_ptr(),
            plane.as_ptr(),
            std::ptr::null_mut(),
        )
    };
    assert_eq!(code, STATUS_INVALID_POINTER);
}
