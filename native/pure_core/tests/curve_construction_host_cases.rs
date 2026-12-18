//! Retired curve-construction host/computational cases moved into `pure_core` Rust tests.
//!
//! Covers interpolation, arc-length, blend, tween, catenary, coil/helix, and join-chain
//! computational assertions, exact NURBS structure (degree and rational weights), C1/C2
//! continuity, and direct C ABI refusal contracts previously exercised through Python ctypes.
use narwhal_pure_core::detmath::DetMath;

use narwhal_pure_core::arclength::narwhal_pure_core_parameters_at_lengths;
use narwhal_pure_core::blend::narwhal_pure_core_blend_bezier_points;
use narwhal_pure_core::coil::{narwhal_pure_core_catenary_plan_v2, narwhal_pure_core_coil_plan};
use narwhal_pure_core::interpolate::{
    narwhal_pure_core_interpolate, narwhal_pure_core_interpolate_helper_v1,
    narwhal_pure_core_interpolate_periodic, narwhal_pure_core_skin_control_net,
    InterpolateHelperRequest,
};
use narwhal_pure_core::joinchain::narwhal_pure_core_joinchain;
use narwhal_pure_core::tween::{narwhal_pure_core_tween_knots_v1, narwhal_pure_core_tween_plan_v1};

fn find_span_ref(n: usize, p: usize, u: f64, knots: &[f64]) -> usize {
    if u >= knots[n] {
        return n - 1;
    }
    if u <= knots[p] {
        return p;
    }
    let mut low = p;
    let mut high = n;
    let mut mid = (low + high) / 2;
    while u < knots[mid] || u >= knots[mid + 1] {
        if u < knots[mid] {
            high = mid;
        } else {
            low = mid;
        }
        mid = (low + high) / 2;
    }
    mid
}

fn basis_ref(span: usize, u: f64, p: usize, knots: &[f64]) -> Vec<f64> {
    let mut n = vec![0.0; p + 1];
    let mut left = vec![0.0; p + 1];
    let mut right = vec![0.0; p + 1];
    n[0] = 1.0;
    for j in 1..=p {
        left[j] = u - knots[span + 1 - j];
        right[j] = knots[span + j] - u;
        let mut saved = 0.0;
        for r in 0..j {
            let temp = n[r] / (right[r + 1] + left[j - r]);
            n[r] = saved + right[r + 1] * temp;
            saved = left[j - r] * temp;
        }
        n[j] = saved;
    }
    n
}

fn eval_bspline_3d(poles: &[f64], knots: &[f64], p: usize, u: f64) -> [f64; 3] {
    let n = poles.len() / 3;
    let span = find_span_ref(n, p, u, knots);
    let b = basis_ref(span, u, p, knots);
    let mut pt = [0.0; 3];
    for (j, &bj) in b.iter().enumerate() {
        let idx = (span - p + j) * 3;
        pt[0] += bj * poles[idx];
        pt[1] += bj * poles[idx + 1];
        pt[2] += bj * poles[idx + 2];
    }
    pt
}

fn eval_rational_nurbs_3d(cvs: &[f64], knots: &[f64], p: usize, u: f64) -> [f64; 3] {
    let n = cvs.len() / 4;
    let span = find_span_ref(n, p, u, knots);
    let b = basis_ref(span, u, p, knots);
    let mut num = [0.0; 3];
    let mut den = 0.0;
    for (j, &bj) in b.iter().enumerate() {
        let idx = (span - p + j) * 4;
        let w = cvs[idx + 3];
        num[0] += bj * cvs[idx];
        num[1] += bj * cvs[idx + 1];
        num[2] += bj * cvs[idx + 2];
        den += bj * w;
    }
    [num[0] / den, num[1] / den, num[2] / den]
}

fn eval_bspline_deriv_1_and_2(
    poles: &[f64],
    knots: &[f64],
    p: usize,
    u: f64,
) -> ([f64; 3], [f64; 3]) {
    let n = poles.len() / 3;
    let mut d1_poles = vec![0.0; (n - 1) * 3];
    for i in 0..n - 1 {
        let denom = knots[i + p + 1] - knots[i + 1];
        let scale = p as f64 / denom;
        for a in 0..3 {
            d1_poles[i * 3 + a] = scale * (poles[(i + 1) * 3 + a] - poles[i * 3 + a]);
        }
    }
    let d1_knots = &knots[1..knots.len() - 1];
    let d1 = eval_bspline_3d(&d1_poles, d1_knots, p - 1, u);

    let n2 = n - 1;
    let p2 = p - 1;
    let mut d2_poles = vec![0.0; (n2 - 1) * 3];
    for i in 0..n2 - 1 {
        let denom = d1_knots[i + p2 + 1] - d1_knots[i + 1];
        let scale = p2 as f64 / denom;
        for a in 0..3 {
            d2_poles[i * 3 + a] = scale * (d1_poles[(i + 1) * 3 + a] - d1_poles[i * 3 + a]);
        }
    }
    let d2_knots = &d1_knots[1..d1_knots.len() - 1];
    let d2 = eval_bspline_3d(&d2_poles, d2_knots, p2 - 1, u);
    (d1, d2)
}

fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).dpowi(2) + (a[1] - b[1]).dpowi(2) + (a[2] - b[2]).dpowi(2)).sqrt()
}

#[allow(clippy::too_many_arguments)]
fn call_helper(
    op: u32,
    style: u32,
    rows: u64,
    cols: u64,
    degree: i64,
    index: i64,
    param: f64,
    data: &[f64],
    cap: usize,
) -> (i32, Vec<f64>, u64, u64) {
    let req = InterpolateHelperRequest {
        operation: op,
        style,
        rows,
        columns: cols,
        degree,
        index,
        parameter: param,
        data: if data.is_empty() {
            std::ptr::null()
        } else {
            data.as_ptr()
        },
        data_len: data.len(),
    };
    let mut out = vec![123.0; cap];
    let mut used = 99u64;
    let mut detail = 99u64;
    let code = unsafe {
        narwhal_pure_core_interpolate_helper_v1(
            &req,
            if cap == 0 {
                std::ptr::null_mut()
            } else {
                out.as_mut_ptr()
            },
            cap,
            &mut used,
            &mut detail,
        )
    };
    (code, out, used, detail)
}

#[test]
fn interpolate_exact_dyadic_helpers_and_named_refusals() {
    let pts = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 3.0, 0.0, 0.0];

    let (rc, out, used, _) = call_helper(1, 1, 3, 0, 0, 0, 0.0, &pts, 3);
    assert_eq!((rc, used), (0, 3));
    assert_eq!(out, [0.0, 1.0 / 3.0, 1.0]);

    let (rc, out, used, _) = call_helper(1, 0, 3, 0, 0, 0, 0.0, &pts, 3);
    assert_eq!((rc, used), (0, 3));
    assert_eq!(out, [0.0, 0.5, 1.0]);

    let (rc, out, used, _) = call_helper(8, 1, 3, 0, 0, 0, 0.0, &pts, 4);
    assert_eq!((rc, used), (0, 4));
    assert_eq!(out, [0.0, 1.0 / 6.0, 0.5, 1.0]);

    let (rc, out, used, _) = call_helper(2, 0, 3, 0, 2, 0, 0.0, &[0.0, 0.5, 1.0], 6);
    assert_eq!((rc, used), (0, 6));
    assert_eq!(out, [0.0, 0.0, 0.0, 1.0, 1.0, 1.0]);

    let (rc, out, used, _) = call_helper(2, 0, 1, 0, 0, 0, 0.0, &[0.0], 2);
    assert_eq!((rc, used), (0, 2));
    assert_eq!(out, [0.0, 1.0]);

    let knots = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
    let (rc, out, used, _) = call_helper(3, 0, 3, 0, 2, 0, 0.5, &knots, 1);
    assert_eq!((rc, used), (0, 1));
    assert_eq!(out, [2.0]);

    let (rc, out, used, _) = call_helper(4, 0, 0, 0, 2, 2, 0.5, &knots, 3);
    assert_eq!((rc, used), (0, 3));
    assert_eq!(out, [0.25, 0.5, 0.25]);

    let mut coll_in = vec![0.0, 0.5, 1.0];
    coll_in.extend_from_slice(&knots);
    let (rc, out, used, _) = call_helper(5, 0, 3, 3, 2, 0, 0.0, &coll_in, 9);
    assert_eq!((rc, used), (0, 9));
    assert_eq!(out, [1.0, 0.0, 0.0, 0.25, 0.5, 0.25, 0.0, 0.0, 1.0]);

    let (rc, out, used, _) = call_helper(9, 0, 3, 0, 1, 0, 0.0, &[0.0, 0.5, 1.0], 5);
    assert_eq!((rc, used), (0, 5));
    assert_eq!(out, [-0.5, 0.0, 0.5, 1.0, 1.5]);

    let (rc, out, used, _) = call_helper(6, 0, 2, 0, 0, 0, 0.0, &[1.0, 0.0, 0.0, 2.0], 6);
    assert_eq!((rc, used), (0, 6));
    assert_eq!(out, [1.0, 0.0, 0.0, 2.0, 0.0, 1.0]);

    let (rc, _, used, _) = call_helper(6, 0, 0, 0, 0, 0, 0.0, &[], 0);
    assert_eq!((rc, used), (0, 0));

    let lu_solve_in = [
        1.0, 0.0, 0.0, 2.0, 0.0, 1.0, 2.0, 4.0, 6.0, 8.0, 4.0, 8.0, 12.0, 16.0,
    ];
    let (rc, out, used, _) = call_helper(7, 0, 2, 4, 0, 0, 0.0, &lu_solve_in, 8);
    assert_eq!((rc, used), (0, 8));
    assert_eq!(out, [2.0, 4.0, 6.0, 8.0, 2.0, 4.0, 6.0, 8.0]);

    let cyclic_in = [
        0.0, 0.0, 0.0, 2.0, 2.0, 2.0, 0.0, 0.0, 0.0, 2.0, 4.0, 6.0, 8.0, 10.0, 12.0,
    ];
    let (rc, out, used, _) = call_helper(10, 0, 3, 2, 0, 0, 0.0, &cyclic_in, 6);
    assert_eq!((rc, used), (0, 6));
    assert_eq!(out, [1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);

    // Named refusals leave caller-owned buffers untouched.
    let (rc, out, used, detail) = call_helper(1, 9, 3, 0, 0, 0, 0.0, &pts, 3);
    assert_eq!((rc, used, detail), (-2, 0, 0));
    assert_eq!(out, [123.0; 3]);

    let (rc, _, used, _) = call_helper(1, 1, 1, 0, 0, 0, 0.0, &pts[..3], 3);
    assert_eq!((rc, used), (-2, 0));

    let dup_open = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    let (rc, _, used, detail) = call_helper(1, 1, 3, 0, 0, 0, 0.0, &dup_open, 3);
    assert_eq!((rc, used, detail), (-5, 0, 1));

    let dup_closed = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0];
    let (rc, _, used, detail) = call_helper(8, 1, 3, 0, 0, 0, 0.0, &dup_closed, 4);
    assert_eq!((rc, used, detail), (-5, 0, 2));

    let (rc, _, used, _) = call_helper(2, 0, 2, 0, 3, 0, 0.0, &[0.0, 1.0], 6);
    assert_eq!((rc, used), (-2, 0));

    let (rc, _, used, _) = call_helper(2, 0, 3, 0, 0, 0, 0.0, &[0.0, 0.5, 1.0], 6);
    assert_eq!((rc, used), (-6, 0));

    let (rc, out, used, detail) = call_helper(6, 0, 2, 0, 0, 0, 0.0, &[1.0, 2.0, 2.0, 4.0], 8);
    assert_eq!((rc, used, detail), (-4, 0, 0));
    assert_eq!(out, [123.0; 8]);

    let zero_piv = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
    let (rc, _, used, _) = call_helper(7, 0, 2, 1, 0, 0, 0.0, &zero_piv, 2);
    assert_eq!((rc, used), (-6, 0));

    let cyc_zero = [0.0; 9]
        .into_iter()
        .chain([1.0, 1.0, 1.0])
        .collect::<Vec<_>>();
    let (rc, _, used, _) = call_helper(10, 0, 3, 1, 0, 0, 0.0, &cyc_zero, 3);
    assert_eq!((rc, used), (-6, 0));

    let cyc_sing = [0.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
    let (rc, _, used, _) = call_helper(10, 0, 3, 1, 0, 0, 0.0, &cyc_sing, 3);
    assert_eq!((rc, used), (-4, 0));
}

#[test]
fn interpolate_open_periodic_and_skin_exact_nurbs_and_refusals() {
    let wave = [
        [0.0, 0.0, 0.0],
        [1.0, 2.0, 0.0],
        [3.0, -1.0, 0.0],
        [5.0, 3.0, 0.0],
        [8.0, 0.0, 0.0],
        [10.0, 2.0, 1.0],
    ];
    let wave_flat: Vec<f64> = wave.iter().flatten().copied().collect();
    for style in 0..=2u8 {
        let mut poles = vec![0.0; wave.len() * 3];
        let mut knots = vec![0.0; wave.len() + 4];
        let (mut deg, mut nc, mut nk) = (0u64, 0u64, 0u64);
        let rc = unsafe {
            narwhal_pure_core_interpolate(
                wave_flat.as_ptr(),
                wave.len(),
                3,
                style,
                poles.as_mut_ptr(),
                poles.len(),
                knots.as_mut_ptr(),
                knots.len(),
                &mut deg,
                &mut nc,
                &mut nk,
            )
        };
        assert_eq!(rc, 0, "open wave style {style}");
        assert_eq!(deg, 3, "smooth degree-3 NURBS, not polyline");
        assert_eq!(nc as usize, wave.len());
        assert_eq!(nk as usize, wave.len() + deg as usize + 1);
        let (rc_u, us, _, _) = call_helper(
            1,
            u32::from(style),
            wave.len() as u64,
            0,
            0,
            0,
            0.0,
            &wave_flat,
            wave.len(),
        );
        assert_eq!(rc_u, 0);
        for (u, &target) in us.iter().zip(&wave) {
            let p = eval_bspline_3d(
                &poles[..(nc as usize) * 3],
                &knots[..nk as usize],
                deg as usize,
                *u,
            );
            assert!(dist3(p, target) < 1e-12, "style {style} missed point");
        }
    }

    let ring = [
        [0.0, 0.0, 0.0],
        [4.0, 1.0, 0.0],
        [7.0, 5.0, 1.0],
        [3.0, 9.0, 0.0],
        [-2.0, 6.0, 2.0],
        [-3.0, 2.0, 0.0],
    ];
    let ring_flat: Vec<f64> = ring.iter().flatten().copied().collect();
    for style in 0..=2u8 {
        let mut poles = vec![0.0; (ring.len() + 3) * 3];
        let mut knots = vec![0.0; ring.len() + 7];
        let (mut nc, mut nk) = (0u64, 0u64);
        let rc = unsafe {
            narwhal_pure_core_interpolate_periodic(
                ring_flat.as_ptr(),
                ring.len(),
                style,
                poles.as_mut_ptr(),
                poles.len(),
                knots.as_mut_ptr(),
                knots.len(),
                &mut nc,
                &mut nk,
            )
        };
        assert_eq!(rc, 0, "periodic ring style {style}");
        assert_eq!(nc as usize, ring.len() + 3);
        assert_eq!(nk as usize, ring.len() + 7);
        let (rc_u, us, _, _) = call_helper(
            8,
            u32::from(style),
            ring.len() as u64,
            0,
            0,
            0,
            0.0,
            &ring_flat,
            ring.len() + 1,
        );
        assert_eq!(rc_u, 0);
        let np = (nc as usize) * 3;
        let nk_u = nk as usize;
        for (u, &target) in us[..ring.len()].iter().zip(&ring) {
            let p = eval_bspline_3d(&poles[..np], &knots[..nk_u], 3, *u);
            assert!(dist3(p, target) < 1e-12, "periodic style {style} missed");
        }
        let p0 = eval_bspline_3d(&poles[..np], &knots[..nk_u], 3, 0.0);
        let p1 = eval_bspline_3d(&poles[..np], &knots[..nk_u], 3, 1.0);
        assert!(dist3(p0, p1) < 1e-12, "seam closure");
        let (d1_0, d2_0) = eval_bspline_deriv_1_and_2(&poles[..np], &knots[..nk_u], 3, 0.0);
        let (d1_1, d2_1) = eval_bspline_deriv_1_and_2(&poles[..np], &knots[..nk_u], 3, 1.0);
        for (a, b) in [(d1_0, d1_1), (d2_0, d2_1)] {
            let norm = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt().max(1.0);
            assert!(dist3(a, b) / norm < 1e-7, "periodic seam C1/C2 continuity");
        }
    }

    // Small sizes and ABI refusals.
    let small = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 3.0, 0.0, 0.0];
    let mut poles = vec![0.0; 18];
    let mut knots = vec![0.0; 10];
    let (mut deg, mut nc, mut nk) = (0u64, 0u64, 0u64);
    assert_eq!(
        unsafe {
            narwhal_pure_core_interpolate(
                small.as_ptr(),
                2,
                3,
                1,
                poles.as_mut_ptr(),
                poles.len(),
                knots.as_mut_ptr(),
                knots.len(),
                &mut deg,
                &mut nc,
                &mut nk,
            )
        },
        0
    );
    assert_eq!(deg, 1);

    // Even degree, single point, bad style, NaN, repeated periodic start all refused.
    assert_eq!(
        unsafe {
            narwhal_pure_core_interpolate(
                wave_flat.as_ptr(),
                wave.len(),
                2,
                1,
                poles.as_mut_ptr(),
                poles.len(),
                knots.as_mut_ptr(),
                knots.len(),
                &mut deg,
                &mut nc,
                &mut nk,
            )
        },
        -2
    );
    assert_eq!(
        unsafe {
            narwhal_pure_core_interpolate(
                small.as_ptr(),
                1,
                3,
                1,
                poles.as_mut_ptr(),
                poles.len(),
                knots.as_mut_ptr(),
                knots.len(),
                &mut deg,
                &mut nc,
                &mut nk,
            )
        },
        -2
    );
    assert_eq!(
        unsafe {
            narwhal_pure_core_interpolate(
                small.as_ptr(),
                3,
                3,
                9,
                poles.as_mut_ptr(),
                poles.len(),
                knots.as_mut_ptr(),
                knots.len(),
                &mut deg,
                &mut nc,
                &mut nk,
            )
        },
        -2
    );
    let nan_pts = [f64::NAN, 0.0, 0.0, 1.0, 0.0, 0.0, 2.0, 0.0, 0.0];
    assert_eq!(
        unsafe {
            narwhal_pure_core_interpolate(
                nan_pts.as_ptr(),
                3,
                3,
                1,
                poles.as_mut_ptr(),
                poles.len(),
                knots.as_mut_ptr(),
                knots.len(),
                &mut deg,
                &mut nc,
                &mut nk,
            )
        },
        -2
    );
    let repeat_first = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0];
    assert_eq!(
        unsafe {
            narwhal_pure_core_interpolate_periodic(
                repeat_first.as_ptr(),
                3,
                1,
                poles.as_mut_ptr(),
                poles.len(),
                knots.as_mut_ptr(),
                knots.len(),
                &mut nc,
                &mut nk,
            )
        },
        -2
    );
    assert_eq!(
        unsafe {
            narwhal_pure_core_interpolate_periodic(
                small.as_ptr(),
                2,
                1,
                poles.as_mut_ptr(),
                poles.len(),
                knots.as_mut_ptr(),
                knots.len(),
                &mut nc,
                &mut nk,
            )
        },
        -2
    );
    assert_eq!(
        unsafe {
            narwhal_pure_core_skin_control_net(
                small.as_ptr(),
                1,
                1,
                3,
                1,
                poles.as_mut_ptr(),
                poles.len(),
                knots.as_mut_ptr(),
                knots.len(),
                &mut deg,
                &mut nc,
                &mut nk,
            )
        },
        -2
    );
}

#[test]
fn arclength_exact_rational_circle_and_out_of_range_refusals() {
    // Exact degree-2 rational NURBS circle: center (1, 2, 0), radius 5.
    let r = 5.0_f64;
    let cx = 1.0_f64;
    let cy = 2.0_f64;
    let w = std::f64::consts::FRAC_1_SQRT_2;
    let pts = [
        (cx + r, cy, 0.0, 1.0),
        (cx + r, cy + r, 0.0, w),
        (cx, cy + r, 0.0, 1.0),
        (cx - r, cy + r, 0.0, w),
        (cx - r, cy, 0.0, 1.0),
        (cx - r, cy - r, 0.0, w),
        (cx, cy - r, 0.0, 1.0),
        (cx + r, cy - r, 0.0, w),
        (cx + r, cy, 0.0, 1.0),
    ];
    // Homogeneous coordinates (x*w, y*w, z*w, w).
    let mut cvs = Vec::with_capacity(9 * 4);
    for (x, y, z, wt) in pts {
        cvs.extend_from_slice(&[x * wt, y * wt, z * wt, wt]);
    }
    // Assert non-unit rational weights are present (exact rational circle, never polyline).
    assert!((cvs[7] - w).abs() < 1e-15);
    assert!((cvs[3] - 1.0).abs() < 1e-15);

    // openNURBS knot vector for order 3, 9 CVs has length order + cv_count - 2 = 10.
    let knots_on = [0.0, 0.0, 0.25, 0.25, 0.5, 0.5, 0.75, 0.75, 1.0, 1.0];
    let knots_full = [
        0.0, 0.0, 0.0, 0.25, 0.25, 0.5, 0.5, 0.75, 0.75, 1.0, 1.0, 1.0,
    ];
    let table_knots = [0.25, 0.5, 0.75];
    let total = 2.0 * std::f64::consts::PI * r;
    let cum = [0.0, total * 0.25, total * 0.5, total * 0.75, total];
    // 8-point Gauss-Legendre on [-1, 1].
    let nodes = [
        -0.960_289_856_497_536_3,
        -0.796_666_477_413_626_7,
        -0.525_532_409_916_329,
        -0.183_434_642_495_649_8,
        0.183_434_642_495_649_8,
        0.525_532_409_916_329,
        0.796_666_477_413_626_7,
        0.960_289_856_497_536_3,
    ];
    let weights = [
        0.101_228_536_290_376_26,
        0.222_381_034_453_374_47,
        0.313_706_645_877_887_3,
        0.362_683_783_378_362,
        0.362_683_783_378_362,
        0.313_706_645_877_887_3,
        0.222_381_034_453_374_47,
        0.101_228_536_290_376_26,
    ];

    let query = [total * 0.125, total * 0.31, total * 0.5, total * 0.77];
    let mut out_params = [f64::NAN; 4];
    let mut out_status = [99u8; 4];
    let rc = unsafe {
        narwhal_pure_core_parameters_at_lengths(
            3,
            knots_on.as_ptr(),
            knots_on.len(),
            cvs.as_ptr(),
            9,
            1,
            0.0,
            1.0,
            table_knots.as_ptr(),
            table_knots.len(),
            cum.as_ptr(),
            total,
            nodes.as_ptr(),
            weights.as_ptr(),
            nodes.len(),
            1e-9,
            query.as_ptr(),
            query.len(),
            out_params.as_mut_ptr(),
            out_status.as_mut_ptr(),
        )
    };
    assert_eq!(rc, 0);
    assert_eq!(out_status, [0, 0, 0, 0]);
    for (&s, &t) in query.iter().zip(&out_params) {
        let p = eval_rational_nurbs_3d(&cvs, &knots_full, 2, t);
        let theta = s / r;
        let expected = [cx + r * theta.dcos(), cy + r * theta.dsin(), 0.0];
        assert!(
            dist3(p, expected) < 1e-8,
            "rational circle arc-length mismatch at s={s}: got {p:?}, want {expected:?}"
        );
    }

    // Out-of-range lengths (-1, total+1, total*2) report fallback/refusal status (non-zero).
    let bad_lengths = [-1.0, total + 1.0, total * 2.0, f64::NAN];
    let mut bad_params = [123.0; 4];
    let mut bad_status = [99u8; 4];
    let rc_bad = unsafe {
        narwhal_pure_core_parameters_at_lengths(
            3,
            knots_on.as_ptr(),
            knots_on.len(),
            cvs.as_ptr(),
            9,
            1,
            0.0,
            1.0,
            table_knots.as_ptr(),
            table_knots.len(),
            cum.as_ptr(),
            total,
            nodes.as_ptr(),
            weights.as_ptr(),
            nodes.len(),
            1e-9,
            bad_lengths.as_ptr(),
            bad_lengths.len(),
            bad_params.as_mut_ptr(),
            bad_status.as_mut_ptr(),
        )
    };
    assert_eq!(rc_bad, 0);
    assert!(bad_status.iter().all(|&s| s != 0));
}

#[test]
fn blend_exact_nurbs_degree_and_abi_refusals() {
    for k0 in 0..=4u32 {
        for k1 in 0..=4u32 {
            let p0: Vec<f64> = (0..=k0)
                .flat_map(|i| {
                    if i == 0 {
                        [0.0, 0.0, 0.0]
                    } else {
                        [0.0, i as f64, 0.0]
                    }
                })
                .collect();
            let p1: Vec<f64> = (0..=k1)
                .flat_map(|i| {
                    if i == 0 {
                        [10.0, 0.0, 0.0]
                    } else {
                        [0.0, i as f64, 0.0]
                    }
                })
                .collect();
            let expected_pts = (k0 + k1 + 2) as usize;
            let mut out = [f64::NAN; 30];
            let rc = unsafe {
                narwhal_pure_core_blend_bezier_points(
                    p0.as_ptr(),
                    p0.len(),
                    p1.as_ptr(),
                    p1.len(),
                    k0,
                    k1,
                    1.0,
                    1.0,
                    out.as_mut_ptr(),
                    out.len(),
                )
            };
            assert_eq!(rc, 0, "blend ({k0},{k1}) failed");
            // Bezier degree = k0 + k1 + 1, control points = degree + 1.
            assert!(out[..expected_pts * 3].iter().all(|v| v.is_finite()));
            assert_eq!(&out[..3], &[0.0, 0.0, 0.0]);
            assert_eq!(
                &out[(expected_pts - 1) * 3..expected_pts * 3],
                &[10.0, 0.0, 0.0]
            );
        }
    }

    // Refusals: k=5 (beyond G4), wrong length, short list, non-finite at G2 and G0.
    let good = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    let bad_len = [0.0, 0.0, 0.0, 1.0];
    let short = [0.0, 0.0, 0.0];
    let bad_nan = [0.0, f64::NAN, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
    let good2 = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 2.0, 0.0];
    type BlendRefusalCase<'a> = (&'a [f64], &'a [f64], u32, u32, f64, f64);
    let cases: &[BlendRefusalCase<'_>] = &[
        (&good, &good, 5, 1, 1.0, 1.0),
        (&good, &good, 1, 5, 1.0, 1.0),
        (&bad_len, &good, 1, 1, 1.0, 1.0),
        (&short, &good, 1, 1, 1.0, 1.0),
        (&bad_nan, &good2, 2, 2, 1.0, 1.0),
        (&bad_nan[..3], &short, 0, 0, 1.0, 1.0),
        (&good, &good, 1, 1, f64::NAN, 1.0),
        (&good, &good, 1, 1, 1.0, f64::INFINITY),
    ];
    for &(a, b, k0, k1, l0, l1) in cases {
        let mut out = [77.0; 30];
        let rc = unsafe {
            narwhal_pure_core_blend_bezier_points(
                a.as_ptr(),
                a.len(),
                b.as_ptr(),
                b.len(),
                k0,
                k1,
                l0,
                l1,
                out.as_mut_ptr(),
                out.len(),
            )
        };
        assert_ne!(rc, 0, "expected refusal for k=({k0},{k1})");
        assert!(out.iter().all(|&v| v == 77.0));
    }
}

#[test]
fn tween_exact_rational_weights_and_abi_refusals() {
    // Rational degree-2 circles of radii 2 and 6; midpoint tween must be exact radius 4.
    let w = std::f64::consts::FRAC_1_SQRT_2;
    let circle_cvs = |r: f64| -> Vec<f64> {
        let pts = [
            (r, 0.0, 0.0, 1.0),
            (r, r, 0.0, w),
            (0.0, r, 0.0, 1.0),
            (-r, r, 0.0, w),
            (-r, 0.0, 0.0, 1.0),
            (-r, -r, 0.0, w),
            (0.0, -r, 0.0, 1.0),
            (r, -r, 0.0, w),
            (r, 0.0, 0.0, 1.0),
        ];
        pts.into_iter()
            .flat_map(|(x, y, z, wt)| [x * wt, y * wt, z * wt, wt])
            .collect()
    };
    let a = circle_cvs(2.0);
    let b = circle_cvs(6.0);
    let mut out = vec![0.0; 9 * 4];
    let mut used = 0u64;
    let rc = unsafe {
        narwhal_pure_core_tween_plan_v1(
            a.as_ptr(),
            b.as_ptr(),
            9,
            1,
            0,
            3,
            out.as_mut_ptr(),
            out.len(),
            &mut used,
        )
    };
    assert_eq!((rc, used), (0, 36));
    let expected = circle_cvs(4.0);
    for (i, (&got, &want)) in out.iter().zip(&expected).enumerate() {
        assert!((got - want).abs() < 1e-12, "rational tween component {i}");
    }
    // Check rational weights preserved strictly (w = 1 at even indices, sqrt(2)/2 at odd).
    for i in 0..9 {
        let wt = out[i * 4 + 3];
        let want_w = if i % 2 == 0 { 1.0 } else { w };
        assert!((wt - want_w).abs() < 1e-12);
    }

    // Mismatched knot refusal.
    assert_eq!(
        unsafe {
            narwhal_pure_core_tween_knots_v1([0.0, 0.5, 1.0].as_ptr(), [0.0, 0.6, 1.0].as_ptr(), 3)
        },
        -20
    );
}

#[test]
fn catenary_analytic_cosh_locus_c1_continuity_and_unresolved_refusals() {
    let a = 3.0_f64;
    let half = 5.0_f64;
    let tolerance = 0.0001_f64;
    let sag = a * ((half / a).dcosh() - 1.0);
    let p0 = [-half, 0.0, 0.0];
    let p1 = [half, 0.0, 0.0];
    let dir = [0.0, -1.0, 0.0];
    let through = [0.0, -sag, 0.0];
    let mut poles = vec![123.0; 1155];
    let mut knots = vec![456.0; 387];
    let (mut np, mut nk, mut ns, mut dev, mut reason) = (0u64, 0u64, 0u64, 0.0, 99u32);
    let rc = unsafe {
        narwhal_pure_core_catenary_plan_v2(
            p0.as_ptr(),
            p1.as_ptr(),
            dir.as_ptr(),
            through.as_ptr(),
            tolerance,
            poles.as_mut_ptr(),
            poles.len(),
            knots.as_mut_ptr(),
            knots.len(),
            &mut np,
            &mut nk,
            &mut ns,
            &mut dev,
            &mut reason,
        )
    };
    assert_eq!((rc, reason), (0, 0));
    let np = np as usize;
    let nk = nk as usize;
    let ns = ns as usize;
    assert_eq!(np, 3 * (3 * ns + 1));
    assert_eq!(nk, 3 * ns + 3);
    assert!(dev <= tolerance);

    // openNURBS knots have degree duplicates at ends; pad 1 extra endpoint knot for full B-spline vector.
    let mut full_knots = Vec::with_capacity(nk + 2);
    full_knots.push(knots[0]);
    full_knots.extend_from_slice(&knots[..nk]);
    full_knots.push(knots[nk - 1]);

    let mut max_err = 0.0_f64;
    for i in 0..=2000 {
        let u = i as f64 / 2000.0;
        let x = -half + 2.0 * half * u;
        let y = a * ((x / a).dcosh() - (half / a).dcosh());
        let actual = eval_bspline_3d(&poles[..np], &full_knots, 3, u);
        max_err = max_err.max(dist3(actual, [x, y, 0.0]));
    }
    assert!(max_err <= tolerance && max_err <= dev * 1.02);

    // C1 continuity across every internal knot.
    let mut unique_knots: Vec<f64> = knots[..nk].to_vec();
    unique_knots.dedup();
    for &k in &unique_knots[1..unique_knots.len() - 1] {
        let (left, _) = eval_bspline_deriv_1_and_2(&poles[..np], &full_knots, 3, k - 1e-8);
        let (right, _) = eval_bspline_deriv_1_and_2(&poles[..np], &full_knots, 3, k + 1e-8);
        let ll = dist3(left, [0.0; 3]);
        let rl = dist3(right, [0.0; 3]);
        let dot = (left[0] * right[0] + left[1] * right[1] + left[2] * right[2]) / (ll * rl);
        assert!(dot > 1.0 - 1e-8 && (ll - rl).abs() / ll.max(rl) < 1e-6);
    }

    // Unresolved tolerance (1e-30) refuses with code -4, reason 5, buffers untouched.
    let mut poles_bad = vec![123.0; 1155];
    let mut knots_bad = vec![456.0; 387];
    let (mut np2, mut nk2, mut ns2, mut dev2, mut reason2) = (99u64, 99u64, 99u64, 99.0, 99u32);
    let rc_unres = unsafe {
        narwhal_pure_core_catenary_plan_v2(
            p0.as_ptr(),
            p1.as_ptr(),
            dir.as_ptr(),
            [0.0, -2.0, 0.0].as_ptr(),
            1e-30,
            poles_bad.as_mut_ptr(),
            poles_bad.len(),
            knots_bad.as_mut_ptr(),
            knots_bad.len(),
            &mut np2,
            &mut nk2,
            &mut ns2,
            &mut dev2,
            &mut reason2,
        )
    };
    assert_eq!(
        (rc_unres, reason2, np2, nk2, ns2, dev2),
        (-4, 5, 0, 0, 0, 0.0)
    );
    assert!(poles_bad.iter().all(|&v| v == 123.0) && knots_bad.iter().all(|&v| v == 456.0));
}

#[test]
fn coil_analytic_helix_c1_continuity_flat_spiral_and_loose_spans() {
    let start = [0.0, 0.0, 0.0];
    let end = [0.0, 0.0, 10.0];
    let radial = [1.0, 0.0, 0.0];
    let mut poles = vec![123.0; 6000];
    let mut knots = vec![456.0; 2002];
    let (mut np, mut nk, mut ns, mut dev) = (0u64, 0u64, 0u64, 0.0);
    let rc = unsafe {
        narwhal_pure_core_coil_plan(
            start.as_ptr(),
            end.as_ptr(),
            radial.as_ptr(),
            2.0,
            2.0,
            3.0,
            0,
            0.001,
            0,
            poles.as_mut_ptr(),
            poles.len(),
            knots.as_mut_ptr(),
            knots.len(),
            &mut np,
            &mut nk,
            &mut ns,
            &mut dev,
        )
    };
    assert_eq!(rc, 0);
    let np_u = np as usize;
    let nk_u = nk as usize;
    let mut full_knots = Vec::with_capacity(nk_u + 2);
    full_knots.push(knots[0]);
    full_knots.extend_from_slice(&knots[..nk_u]);
    full_knots.push(knots[nk_u - 1]);

    let p_start = eval_bspline_3d(&poles[..np_u], &full_knots, 3, 0.0);
    let p_end = eval_bspline_3d(&poles[..np_u], &full_knots, 3, 1.0);
    assert!(dist3(p_start, p_end) > 9.9);

    let mut max_err = 0.0_f64;
    for i in 0..=2000 {
        let u = i as f64 / 2000.0;
        let theta = std::f64::consts::TAU * 3.0 * u;
        let expected = [2.0 * theta.dcos(), 2.0 * theta.dsin(), 10.0 * u];
        let actual = eval_bspline_3d(&poles[..np_u], &full_knots, 3, u);
        max_err = max_err.max(dist3(actual, expected));
    }
    assert!(max_err <= 0.001 && max_err <= dev * 1.02);

    let mut unique_knots: Vec<f64> = knots[..nk_u].to_vec();
    unique_knots.dedup();
    for &k in &unique_knots[1..unique_knots.len() - 1] {
        let eps = 1e-8_f64.min(k * 0.1).min((1.0 - k) * 0.1);
        let (left, _) = eval_bspline_deriv_1_and_2(&poles[..np_u], &full_knots, 3, k - eps);
        let (right, _) = eval_bspline_deriv_1_and_2(&poles[..np_u], &full_knots, 3, k + eps);
        let ll = dist3(left, [0.0; 3]);
        let rl = dist3(right, [0.0; 3]);
        let dot = (left[0] * right[0] + left[1] * right[1] + left[2] * right[2]) / (ll * rl);
        assert!(dot > 1.0 - 1e-8 && (ll - rl).abs() / ll.max(rl) < 1e-6);
    }

    // Flat spiral has exact zero axial rise.
    let rc_flat = unsafe {
        narwhal_pure_core_coil_plan(
            [0.0, 0.0, 0.0].as_ptr(),
            [0.0, 0.0, 5.0].as_ptr(),
            [1.0, 0.0, 0.0].as_ptr(),
            1.0,
            4.0,
            2.0,
            0,
            0.01,
            1,
            poles.as_mut_ptr(),
            poles.len(),
            knots.as_mut_ptr(),
            knots.len(),
            &mut np,
            &mut nk,
            &mut ns,
            &mut dev,
        )
    };
    assert_eq!(rc_flat, 0);
    for z in poles[..np as usize].iter().skip(2).step_by(3) {
        assert!(z.abs() < 1e-12, "flat spiral z must be 0, got {z}");
    }

    // Loose tolerance (0.01, 3 turns) uses 18 spans and 55 control points.
    let rc_loose = unsafe {
        narwhal_pure_core_coil_plan(
            start.as_ptr(),
            end.as_ptr(),
            radial.as_ptr(),
            2.0,
            2.0,
            3.0,
            0,
            0.01,
            0,
            poles.as_mut_ptr(),
            poles.len(),
            knots.as_mut_ptr(),
            knots.len(),
            &mut np,
            &mut nk,
            &mut ns,
            &mut dev,
        )
    };
    assert_eq!((rc_loose, ns, np / 3), (0, 18, 55));

    // Degenerate zero axis refuses with -2.
    let mut bad_p = vec![77.0; 12];
    let mut bad_k = vec![88.0; 12];
    let rc_deg = unsafe {
        narwhal_pure_core_coil_plan(
            start.as_ptr(),
            start.as_ptr(),
            radial.as_ptr(),
            1.0,
            1.0,
            1.0,
            0,
            0.01,
            0,
            bad_p.as_mut_ptr(),
            bad_p.len(),
            bad_k.as_mut_ptr(),
            bad_k.len(),
            &mut np,
            &mut nk,
            &mut ns,
            &mut dev,
        )
    };
    assert_eq!((rc_deg, np, nk, ns, dev), (-2, 0, 0, 0, 0.0));
    assert!(bad_p.iter().all(|&v| v == 77.0) && bad_k.iter().all(|&v| v == 88.0));
}

#[test]
fn joinchain_abi_numeric_refusals_and_witness_boundary() {
    let run_jc = |starts: &[f64], ends: &[f64], tol: f64| -> (i32, usize, Vec<u8>) {
        let n = starts.len() / 3;
        let cap = n.max(1);
        let mut off = vec![0i64; cap];
        let mut len = vec![0i64; cap];
        let mut closed = vec![0u8; cap];
        let mut sx = vec![0.0; cap];
        let mut sy = vec![0.0; cap];
        let mut sz = vec![0.0; cap];
        let mut ex = vec![0.0; cap];
        let mut ey = vec![0.0; cap];
        let mut ez = vec![0.0; cap];
        let mut mseg = vec![0i64; cap];
        let mut mrev = vec![0u8; cap];
        let mut nc = 0i64;
        let mut nm = 0i64;
        let rc = unsafe {
            narwhal_pure_core_joinchain(
                n as i64,
                starts.as_ptr(),
                ends.as_ptr(),
                tol,
                off.as_mut_ptr(),
                len.as_mut_ptr(),
                closed.as_mut_ptr(),
                sx.as_mut_ptr(),
                sy.as_mut_ptr(),
                sz.as_mut_ptr(),
                ex.as_mut_ptr(),
                ey.as_mut_ptr(),
                ez.as_mut_ptr(),
                mseg.as_mut_ptr(),
                mrev.as_mut_ptr(),
                &mut nc,
                &mut nm,
            )
        };
        let ncu = nc.max(0) as usize;
        (rc, ncu, closed[..ncu.min(cap)].to_vec())
    };

    let ordered2_s = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    let ordered2_e = [1.0, 0.0, 0.0, 2.0, 0.0, 0.0];
    for tol in [
        -1.0,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::from_bits(1),
    ] {
        assert_ne!(run_jc(&ordered2_s, &ordered2_e, tol).0, 0);
    }
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_ne!(run_jc(&[bad, 0.0, 0.0], &[1.0, 0.0, 0.0], 1e-5).0, 0);
        assert_ne!(run_jc(&[0.0, 0.0, 0.0], &[0.0, bad, 0.0], 1e-5).0, 0);
    }
    assert_ne!(run_jc(&[1e100, 0.0, 0.0], &[1e100, 1.0, 0.0], 1e-5).0, 0);

    // Exact-tolerance witness boundary (exact IEEE-754 CPython math.dist((0,0,0), d)).
    let d = [
        -0.470_239_667_003_895_1,
        -0.506_744_984_612_033_1,
        0.122_736_268_326_301_58,
    ];
    let tol = f64::from_bits(0x3fe6_77cf_982a_d8ea);
    let ws = [-10.0, -10.0, -10.0, d[0], d[1], d[2]];
    let we = [0.0, 0.0, 0.0, 10.0, 10.0, 10.0];
    for (thr, want_chains) in [(tol.next_down(), 2usize), (tol, 1), (tol.next_up(), 1)] {
        let (rc, nc, closed) = run_jc(&ws, &we, thr);
        assert_eq!((rc, nc), (0, want_chains));
        assert!(closed.iter().all(|&c| c == 0));
    }
}
