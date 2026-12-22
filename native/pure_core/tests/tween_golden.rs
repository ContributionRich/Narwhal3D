//! Original forced-CPython Tween answers, including valid SDK rational circles.
use narwhal_pure_core::nearest::Nurbs;
use narwhal_pure_core::tween::{
    narwhal_pure_core_tween_controls as legacy, narwhal_pure_core_tween_knots_v1 as knots,
    narwhal_pure_core_tween_lengths_v1 as lengths, narwhal_pure_core_tween_plan_v1 as plan,
    narwhal_pure_core_tween_refit_nurbs_v2, narwhal_pure_core_tween_samples_v1,
};
fn values(s: &str) -> Vec<f64> {
    s.split(',')
        .map(|s| f64::from_bits(u64::from_str_radix(s, 16).unwrap()))
        .collect()
}
#[test]
fn original_bit_exact_plans() {
    let rows: Vec<_> = include_str!("fixtures/tween_original23.txt")
        .lines()
        .collect();
    assert_eq!(rows.len(), 19);
    for (case, row) in rows.iter().enumerate() {
        let f: Vec<_> = row.split('|').collect();
        assert_eq!(f.len(), 6);
        let mode: u32 = f[0].parse().unwrap();
        let number: usize = f[1].parse().unwrap();
        let flags: u32 = f[2].parse().unwrap();
        let a = values(f[3]);
        let b = values(f[4]);
        let expected = values(f[5]);
        let width = if mode == 2 { 3 } else { 4 };
        let mut out = vec![f64::NAN; expected.len()];
        let mut used = u64::MAX;
        let rc = unsafe {
            plan(
                a.as_ptr(),
                b.as_ptr(),
                a.len() / width,
                number,
                mode,
                flags,
                out.as_mut_ptr(),
                out.len(),
                &mut used,
            )
        };
        assert_eq!(rc, 0, "case {case}");
        assert_eq!(used, expected.len() as u64);
        assert_eq!(
            out.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
            expected.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
            "case {case}"
        );
        if mode == 0 && flags == 0 {
            let mut old = vec![0.; expected.len()];
            let mut used = 0;
            assert_eq!(
                unsafe {
                    legacy(
                        a.as_ptr(),
                        b.as_ptr(),
                        a.len() / 4,
                        number,
                        old.as_mut_ptr(),
                        old.len(),
                        &mut used,
                    )
                },
                0
            );
            assert_eq!(
                old.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
                expected.iter().map(|x| x.to_bits()).collect::<Vec<_>>()
            );
        }
    }
}
#[test]
fn errors_are_atomic_and_typed() {
    let good = [0., 1., 2., 1.];
    let cases = [
        ([0., 0., 0., 0.], good, 0, 3, -10),
        ([f64::NAN, 0., 0., 1.], good, 0, 0, -12),
        ([f64::MAX, 0., 0., 1.], [-f64::MAX, 0., 0., 1.], 0, 0, -11),
        ([0., 0., 0., 1.], [0., 0., 0., -1.], 0, 3, -11),
        (
            [f64::MAX, 0., 0., 1.],
            [f64::MAX, 0., 0., f64::MAX],
            0,
            3,
            -11,
        ),
    ];
    for (a, b, mode, flags, error) in cases {
        let mut out = [13.; 4];
        let mut used = 777;
        assert_eq!(
            unsafe {
                plan(
                    a.as_ptr(),
                    b.as_ptr(),
                    1,
                    1,
                    mode,
                    flags,
                    out.as_mut_ptr(),
                    4,
                    &mut used,
                )
            },
            error
        );
        assert_eq!(out, [13.; 4]);
        assert_eq!(used, 777);
    }
    // Overflow in a later row must not publish an earlier valid row.
    let a = [5., 0., 0., 1.];
    let b = [0., 0., 0., f64::MAX];
    let mut out = [13.; 12];
    let mut used = 777;
    assert_eq!(
        unsafe {
            plan(
                a.as_ptr(),
                b.as_ptr(),
                1,
                3,
                0,
                3,
                out.as_mut_ptr(),
                12,
                &mut used,
            )
        },
        -11
    );
    assert_eq!(out, [13.; 12]);
    assert_eq!(used, 777);
    for (count, num, mode, cap, expected) in [
        (1, 1, 0, 3, -3),
        (0, 1, 0, 4, -2),
        (1, 0, 0, 4, -2),
        (1, 1, 99, 4, -2),
        (usize::MAX, 1, 0, 4, -13),
        (1, usize::MAX, 0, 4, -13),
        (1, 12_500_001, 0, 4, -13),
    ] {
        let mut out = [13.; 4];
        let mut used = 777;
        assert_eq!(
            unsafe {
                plan(
                    good.as_ptr(),
                    good.as_ptr(),
                    count,
                    num,
                    mode,
                    0,
                    out.as_mut_ptr(),
                    cap,
                    &mut used,
                )
            },
            expected
        );
        assert_eq!(out, [13.; 4]);
        assert_eq!(used, 777);
    }
    let mut out = [13.; 4];
    let mut used = 777;
    assert_eq!(
        unsafe {
            plan(
                std::ptr::null(),
                good.as_ptr(),
                1,
                1,
                0,
                0,
                out.as_mut_ptr(),
                4,
                &mut used,
            )
        },
        -1
    );
    assert_eq!(used, 777);
    assert_eq!(out, [13.; 4]);
    assert_eq!(
        unsafe {
            plan(
                good.as_ptr(),
                good.as_ptr(),
                1,
                1,
                0,
                0,
                out.as_mut_ptr(),
                4,
                std::ptr::null_mut(),
            )
        },
        -1
    );
}
#[test]
fn knots_and_lengths_boundaries() {
    assert_eq!(
        unsafe { knots([0., 0.5, 1.].as_ptr(), [0., 0.5 + 1e-11, 1.].as_ptr(), 3) },
        0
    );
    assert_eq!(
        unsafe { knots([0., 0.5, 1.].as_ptr(), [0., 0.6, 1.].as_ptr(), 3) },
        -20
    );
    assert_eq!(unsafe { knots([f64::NAN].as_ptr(), [0.].as_ptr(), 1) }, -12);
    let mut out = [13.; 3];
    let mut used = 777;
    assert_eq!(
        unsafe { lengths(f64::MAX, 3, out.as_mut_ptr(), 3, &mut used) },
        -11
    );
    assert_eq!(out, [13.; 3]);
    assert_eq!(used, 777);
    assert_eq!(
        unsafe { lengths(1., 3, out.as_mut_ptr(), 2, &mut used) },
        -3
    );
    assert_eq!(used, 777);
    assert_eq!(unsafe { lengths(1., 3, out.as_mut_ptr(), 3, &mut used) }, 0);
    assert_eq!(out, [0., 0.5, 1.]);
    assert_eq!(used, 3);
}
#[test]
fn original_sample_target_bits() {
    let rows: Vec<_> = include_str!("fixtures/tween_lengths23.txt")
        .lines()
        .collect();
    assert_eq!(rows.len(), 4);
    for row in rows {
        let f: Vec<_> = row.split('|').collect();
        let total = values(f[0])[0];
        let n: usize = f[1].parse().unwrap();
        let expected = values(f[2]);
        let mut out = vec![0.; n];
        let mut used = u64::MAX;
        assert_eq!(
            unsafe { lengths(total, n, out.as_mut_ptr(), n, &mut used) },
            0
        );
        assert_eq!(used, n as u64);
        assert_eq!(
            out.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
            expected.iter().map(|x| x.to_bits()).collect::<Vec<_>>()
        );
    }
}

/// One curve in openNURBS form: order, knots, homogeneous control points.
struct Source(usize, Vec<f64>, Vec<f64>);

/// Bezier-like clamped curve through unit-weight controls with the given knots.
fn plain(order: usize, knots: &[f64], points: &[[f64; 3]]) -> Source {
    let cvs = points.iter().flat_map(|p| [p[0], p[1], p[2], 1.0]);
    Source(order, knots.to_vec(), cvs.collect())
}

/// The exact nine-point rational circle about the z axis, starting on +x.
fn circle(radius: f64, z: f64) -> Source {
    let w = std::f64::consts::FRAC_1_SQRT_2;
    let corners = [
        (1., 0.),
        (1., 1.),
        (0., 1.),
        (-1., 1.),
        (-1., 0.),
        (-1., -1.),
        (0., -1.),
        (1., -1.),
        (1., 0.),
    ];
    let cvs = corners.iter().enumerate().flat_map(|(i, &(x, y))| {
        let w = if i % 2 == 1 { w } else { 1.0 };
        [x * radius * w, y * radius * w, z * w, w]
    });
    Source(
        3,
        vec![0., 0., 1., 1., 2., 2., 3., 3., 4., 4.],
        cvs.collect(),
    )
}

fn sampled(a: &Source, b: &Source, number: usize, count: usize) -> Result<Vec<[f64; 3]>, i32> {
    let rational = |s: &Source| s.2.iter().skip(3).step_by(4).any(|&w| w != 1.0) as u8;
    let (mut out, mut used) = (vec![99.0; 64], 77_u64);
    let code = unsafe {
        narwhal_pure_core_tween_samples_v1(
            a.0,
            rational(a),
            a.1.as_ptr(),
            a.1.len(),
            a.2.as_ptr(),
            a.2.len() / 4,
            b.0,
            rational(b),
            b.1.as_ptr(),
            b.1.len(),
            b.2.as_ptr(),
            b.2.len() / 4,
            number,
            count,
            1e-9,
            out.as_mut_ptr(),
            out.len(),
            &mut used,
        )
    };
    if code != 0 {
        assert!(
            used == 77 && out.iter().all(|&v| v == 99.0),
            "a refusal wrote output"
        );
        return Err(code);
    }
    assert_eq!(used as usize, number * count * 3);
    out.truncate(used as usize);
    Ok(out.chunks_exact(3).map(|p| [p[0], p[1], p[2]]).collect())
}

/// The control points and knots of the refitted middle tween.
type Refit = (Vec<[f64; 3]>, Vec<f64>);
fn refit(a: &Source, b: &Source, tolerance: f64) -> Result<Refit, i32> {
    let (mut ctrl, mut knots) = (vec![0.0; 256 * 3], vec![0.0; 258]);
    let (mut cv_count, mut knot_count) = (77, 77);
    let code = unsafe {
        narwhal_pure_core_tween_refit_nurbs_v2(
            a.0,
            0,
            a.1.as_ptr(),
            a.1.len(),
            a.2.as_ptr(),
            a.2.len() / 4,
            b.0,
            0,
            b.1.as_ptr(),
            b.1.len(),
            b.2.as_ptr(),
            b.2.len() / 4,
            1,
            3,
            tolerance,
            0,
            200,
            0.01,
            ctrl.as_mut_ptr(),
            ctrl.len(),
            knots.as_mut_ptr(),
            knots.len(),
            &mut cv_count,
            &mut knot_count,
        )
    };
    if code != 0 {
        assert_eq!((cv_count, knot_count), (77, 77));
        return Err(code);
    }
    let points = ctrl[..cv_count * 3].chunks_exact(3);
    knots.truncate(knot_count);
    Ok((points.map(|p| [p[0], p[1], p[2]]).collect(), knots))
}

/// That tween at the start, middle and end of its domain.
fn refitted(a: &Source, b: &Source, tolerance: f64) -> Result<[[f64; 3]; 3], i32> {
    let (points, knots) = refit(a, b, tolerance)?;
    let fit = plain(4, &knots, &points);
    let curve = Nurbs::new(4, &fit.1, &fit.2, false).expect("a clamped cubic");
    let (t0, t1) = curve.domain();
    Ok([t0, 0.5 * (t0 + t1), t1].map(|t| curve.point(t)))
}

fn assert_points(got: &[[f64; 3]], want: &[[f64; 3]], tolerance: f64) {
    assert_eq!(got.len(), want.len());
    for (g, w) in got.iter().zip(want) {
        let near = (0..3).all(|i| (g[i] - w[i]).abs() <= tolerance);
        assert!(near, "{got:?}, not {want:?}");
    }
}

/// Every expected point here is worked out by hand, at the start, half length and end.
#[test]
fn tweens_of_lines_circles_and_splines_match_hand_values() {
    // A straight 4 long whose middle parameter is at x = 1, so half its length (x = 2) is not
    // half its domain; and a straight 8 long. Halfway: x = (0+0)/2, (2+4)/2, (4+8)/2, y = 1.
    let short = plain(
        2,
        &[0., 1., 2.],
        &[[0., 0., 0.], [1., 0., 0.], [4., 0., 0.]],
    );
    let long = plain(2, &[0., 1.], &[[0., 2., 0.], [8., 2., 0.]]);
    let lines = [[0., 1., 0.], [3., 1., 0.], [6., 1., 0.]];
    assert_points(&sampled(&short, &long, 1, 3).unwrap(), &lines, 1e-9);
    assert_points(&refitted(&short, &long, 1e-4).unwrap(), &lines, 1e-4);
    // Three tweens stand at a quarter, a half and three quarters of the way.
    let quarters = [
        [0., 0.5, 0.],
        [2.5, 0.5, 0.],
        [5., 0.5, 0.],
        [0., 1., 0.],
        [3., 1., 0.],
        [6., 1., 0.],
        [0., 1.5, 0.],
        [3.5, 1.5, 0.],
        [7., 1.5, 0.],
    ];
    assert_points(&sampled(&short, &long, 3, 3).unwrap(), &quarters, 1e-9);

    // Circles of radius 2 (z = 0) and 6 (z = 4): halfway is radius 4 at z = 2, by quarters.
    let ring = [
        [4., 0., 2.],
        [0., 4., 2.],
        [-4., 0., 2.],
        [0., -4., 2.],
        [4., 0., 2.],
    ];
    assert_points(
        &sampled(&circle(2., 0.), &circle(6., 4.), 1, 5).unwrap(),
        &ring,
        1e-9,
    );

    // Two mirror-symmetric cubics, so half length is at t = 1/2, where a cubic Bezier is
    // (p0 + 3 p1 + 3 p2 + p3) / 8: (2, 2.25) and (4, 5.5). Halfway between: (3, 3.875).
    let ends = [0., 0., 0., 1., 1., 1.];
    let hump = plain(
        4,
        &ends,
        &[[0., 0., 0.], [1., 3., 0.], [3., 3., 0.], [4., 0., 0.]],
    );
    let dip = plain(
        4,
        &ends,
        &[[0., 10., 0.], [2., 4., 0.], [6., 4., 0.], [8., 10., 0.]],
    );
    let splines = [[0., 5., 0.], [3., 3.875, 0.], [6., 5., 0.]];
    assert_points(&sampled(&hump, &dip, 1, 3).unwrap(), &splines, 1e-9);
    assert_points(&refitted(&hump, &dip, 1e-3).unwrap(), &splines, 1e-3);

    // Not by hand: the refit the retired Python (`tween.refit_tweens`) gave for these cubics,
    // captured before it was deleted. It is the fit to 200 equal-length points of each.
    let captured = [
        [0.0, 5.0, 0.0],
        [0.38802491865646455, 4.611170898578622, 0.0],
        [1.3559835484422085, 4.04885676508058, 0.0],
        [3.0, 3.7885875904705877, 0.0],
        [4.644016451557789, 4.04885676508058, 0.0],
        [5.611975081343538, 4.611170898578622, 0.0],
        [6.0, 5.0, 0.0],
    ];
    let (points, knots) = refit(&hump, &dip, 1e-3).unwrap();
    assert_points(&points, &captured, 1e-10);
    assert_eq!(knots, [0., 0., 0., 0.25, 0.5, 0.75, 1., 1., 1.]);
}

#[test]
fn sampled_and_refitted_tweens_refuse_bad_requests_untouched() {
    let line = plain(2, &[0., 1.], &[[0., 0., 0.], [1., 0., 0.]]);
    let broken = plain(2, &[0., 1.], &[[0., 0., 0.], [f64::NAN, 0., 0.]]);
    for (number, count) in [(0, 5), (1, 0), (1, 1), (1, 10_000)] {
        assert_eq!(sampled(&line, &line, number, count), Err(-23));
    }
    assert_eq!(sampled(&line, &line, usize::MAX, 5), Err(-13));
    assert_eq!(sampled(&line, &line, 5, 5), Err(-3)); // 75 values into room for 64
    assert_eq!(sampled(&line, &broken, 1, 5), Err(-12));
    for tolerance in [0.0, -1.0, f64::NAN] {
        assert_eq!(refitted(&line, &line, tolerance), Err(-24));
    }
    assert_eq!(refitted(&broken, &line, 0.01), Err(-12));
}
