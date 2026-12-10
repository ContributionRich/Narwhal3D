// SPDX-License-Identifier: GPL-3.0-or-later
//! Boundary parity and FFI safety tests for retired osnap NumPy paths (#75).

use std::mem::MaybeUninit;

#[test]
fn fused_aabb_reach_matches_two_step_screen_rects_and_reach() {
    let matrices: [[f64; 16]; 3] = [
        // Identity orthographic
        [
            1.0, 0.0, 0.0, 0.0, //
            0.0, 1.0, 0.0, 0.0, //
            0.0, 0.0, 1.0, 0.0, //
            0.0, 0.0, 0.0, 1.0, //
        ],
        // Perspective w = z
        [
            1.0, 0.0, 0.0, 0.0, //
            0.0, 1.0, 0.0, 0.0, //
            0.0, 0.0, 1.0, 0.0, //
            0.0, 0.0, 1.0, 0.0, //
        ],
        // Skewed perspective
        [
            1.2, 0.1, 0.0, 0.2, //
            0.0, 1.1, 0.1, -0.1, //
            0.0, 0.0, 1.0, 0.0, //
            0.15, -0.05, 0.2, 1.0, //
        ],
    ];
    let lower: [f64; 18] = [
        -1.0, -1.0, 1.0, // front full
        -1.0, -1.0, -2.0, // behind eye (for w=z)
        -1.0, -1.0, -1.0, // eye-straddling (for w=z)
        0.0, 0.0, 1.0, // small front box
        -0.5, -0.5, 0.5, // overlapping center
        5.0, 5.0, 2.0, // far offscreen
    ];
    let upper: [f64; 18] = [
        1.0, 1.0, 1.0, //
        1.0, 1.0, -1.0, //
        1.0, 1.0, 1.0, //
        0.1, 0.1, 1.0, //
        0.5, 0.5, 1.5, //
        6.0, 6.0, 3.0, //
    ];
    let box_count = 6usize;
    let width = 800.0;
    let height = 600.0;

    for matrix in &matrices {
        let mut rects = vec![f64::NAN; box_count * 4];
        let mut unbounded = vec![255_u8; box_count];
        let mut all_behind = vec![255_u8; box_count];
        let rc = unsafe {
            narwhal_selection_core::narwhal_screen_rects_from_aabbs_f64(
                matrix.as_ptr(),
                lower.as_ptr(),
                upper.as_ptr(),
                box_count,
                width,
                height,
                rects.as_mut_ptr(),
                unbounded.as_mut_ptr(),
                all_behind.as_mut_ptr(),
            )
        };
        assert_eq!(rc, 0);

        let x0: Vec<f64> = (0..box_count).map(|i| rects[i * 4]).collect();
        let y0: Vec<f64> = (0..box_count).map(|i| rects[i * 4 + 1]).collect();
        let x1: Vec<f64> = (0..box_count).map(|i| rects[i * 4 + 2]).collect();
        let y1: Vec<f64> = (0..box_count).map(|i| rects[i * 4 + 3]).collect();
        let has_extent = vec![1_u8; box_count];

        for mouse in [
            [400.0, 300.0],
            [0.0, 0.0],
            [415.0, 300.0],
            [799.0, 599.0],
            [-50.0, 300.0],
        ] {
            for (radius, margin) in [(0.0, 0.0), (1.0, 4.0), (10.0, 4.0), (24.0, 4.0)] {
                let mut two_step = vec![u64::MAX; box_count];
                let mut two_count = u64::MAX;
                let r1 = unsafe {
                    narwhal_selection_core::narwhal_reached_screen_rect_indices_f64(
                        x0.as_ptr(),
                        y0.as_ptr(),
                        x1.as_ptr(),
                        y1.as_ptr(),
                        unbounded.as_ptr(),
                        all_behind.as_ptr(),
                        has_extent.as_ptr(),
                        box_count,
                        mouse.as_ptr(),
                        radius,
                        margin,
                        two_step.as_mut_ptr(),
                        box_count,
                        &mut two_count,
                    )
                };
                assert_eq!(r1, 0);

                let mut fused = vec![MaybeUninit::<u64>::uninit(); box_count];
                let mut fused_count = MaybeUninit::<u64>::uninit();
                let r2 = unsafe {
                    narwhal_selection_core::narwhal_reached_aabb_indices_f64(
                        matrix.as_ptr(),
                        lower.as_ptr(),
                        upper.as_ptr(),
                        box_count,
                        width,
                        height,
                        mouse.as_ptr(),
                        radius,
                        margin,
                        fused.as_mut_ptr().cast(),
                        box_count,
                        fused_count.as_mut_ptr(),
                    )
                };
                assert_eq!(r2, 0);
                let fc = unsafe { fused_count.assume_init() } as usize;
                let fused_vec: Vec<u64> =
                    (0..fc).map(|i| unsafe { fused[i].assume_init() }).collect();
                assert_eq!(fused_vec, two_step[..two_count as usize]);
            }
        }
    }
}

#[test]
fn empty_inputs_and_min_distances2_zero_count_succeed() {
    let identity = [
        1.0, 0.0, 0.0, 0.0, //
        0.0, 1.0, 0.0, 0.0, //
        0.0, 0.0, 1.0, 0.0, //
        0.0, 0.0, 0.0, 1.0, //
    ];
    let mouse = [400.0, 300.0];
    let mut out_count = u64::MAX;
    let rc = unsafe {
        narwhal_selection_core::narwhal_reached_aabb_indices_f64(
            identity.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            800.0,
            600.0,
            mouse.as_ptr(),
            10.0,
            4.0,
            std::ptr::null_mut(),
            0,
            &mut out_count,
        )
    };
    assert_eq!((rc, out_count), (0, 0));

    let rc2 = unsafe {
        narwhal_selection_core::narwhal_min_screen_rect_distances2_f64(
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            mouse.as_ptr(),
            1,
            std::ptr::null_mut(),
        )
    };
    assert_eq!(rc2, 0);
}

#[test]
fn reach_handles_underflow_overflow_and_nonfinite_front_corner() {
    let identity = [
        1.0, 0.0, 0.0, 0.0, //
        0.0, 1.0, 0.0, 0.0, //
        0.0, 0.0, 1.0, 0.0, //
        0.0, 0.0, 0.0, 1.0, //
    ];
    // 1. Sub-pixel gap (1e-200) with reach=0 must NOT underflow to 0 <= 0.
    let x0 = [0.0_f64, 0.0_f64];
    let y0 = [0.0_f64, 0.0_f64];
    let x1 = [10.0_f64, 1.0e200_f64];
    let y1 = [10.0_f64, 1.0e200_f64];
    let u = [0_u8, 0_u8];
    let b = [0_u8, 0_u8];
    let h = [1_u8, 1_u8];
    let tiny_miss_mouse = [10.0 + 1.0e-200_f64, 5.0_f64];
    // wait: 10.0 + 1e-200 rounds to 10.0 in f64; put box edge at 0 and mouse at 1e-200!
    let x0_tiny = [1.0e-200_f64];
    let y0_tiny = [0.0_f64];
    let x1_tiny = [10.0_f64];
    let y1_tiny = [10.0_f64];
    let mut out = [u64::MAX; 2];
    let mut count = u64::MAX;
    let rc_tiny = unsafe {
        narwhal_selection_core::narwhal_reached_screen_rect_indices_f64(
            x0_tiny.as_ptr(),
            y0_tiny.as_ptr(),
            x1_tiny.as_ptr(),
            y1_tiny.as_ptr(),
            u.as_ptr(),
            b.as_ptr(),
            h.as_ptr(),
            1,
            [0.0_f64, 5.0_f64].as_ptr(),
            0.0,
            0.0,
            out.as_mut_ptr(),
            2,
            &mut count,
        )
    };
    assert_eq!((rc_tiny, count), (0, 0));
    let _ = tiny_miss_mouse;

    // 2. Overflow: dx = 1e200, dy = 1e200 => distance ~ 1.414e200 > reach 1e200.
    let rc_huge = unsafe {
        narwhal_selection_core::narwhal_reached_screen_rect_indices_f64(
            [0.0_f64].as_ptr(),
            [0.0_f64].as_ptr(),
            [0.0_f64].as_ptr(),
            [0.0_f64].as_ptr(),
            u.as_ptr(),
            b.as_ptr(),
            h.as_ptr(),
            1,
            [1.0e200_f64, 1.0e200_f64].as_ptr(),
            1.0e200,
            0.0,
            out.as_mut_ptr(),
            2,
            &mut count,
        )
    };
    assert_eq!((rc_huge, count), (0, 0));
    let _ = (x0, y0, x1, y1);

    // 3. Front corner dividing by tiny w producing non-finite pixels marks box unbounded.
    let tiny_w_matrix = [
        1.0e200, 0.0, 0.0, 0.0, //
        0.0, 1.0, 0.0, 0.0, //
        0.0, 0.0, 1.0, 0.0, //
        0.0, 0.0, 0.0, 1.0e-200, //
    ];
    let mut rect = [f64::NAN; 4];
    let mut unbounded = [255_u8];
    let mut behind = [255_u8];
    let rc_inf = unsafe {
        narwhal_selection_core::narwhal_screen_rects_from_aabbs_f64(
            tiny_w_matrix.as_ptr(),
            [0.0, 0.0, 0.0].as_ptr(),
            [1.0, 1.0, 1.0].as_ptr(),
            1,
            800.0,
            600.0,
            rect.as_mut_ptr(),
            unbounded.as_mut_ptr(),
            behind.as_mut_ptr(),
        )
    };
    assert_eq!((rc_inf, unbounded[0], behind[0]), (0, 1, 0));

    // 4. Scaled subtraction when reach overflows: (-1e308, 0) to (1e308, 0) <= 1.1e308 + 1.1e308.
    let rc_scaled = unsafe {
        narwhal_selection_core::narwhal_reached_screen_rect_indices_f64(
            [-1.0e308_f64].as_ptr(),
            [0.0_f64].as_ptr(),
            [-1.0e308_f64].as_ptr(),
            [0.0_f64].as_ptr(),
            u.as_ptr(),
            b.as_ptr(),
            h.as_ptr(),
            1,
            [1.0e308_f64, 0.0_f64].as_ptr(),
            1.1e308,
            1.1e308,
            out.as_mut_ptr(),
            2,
            &mut count,
        )
    };
    assert_eq!((rc_scaled, count), (0, 1));

    // 5. w=0 box is unbounded (not clearly behind), while w<0 box is clearly behind.
    let w_is_z = [
        1.0, 0.0, 0.0, 0.0, //
        0.0, 1.0, 0.0, 0.0, //
        0.0, 0.0, 1.0, 0.0, //
        0.0, 0.0, 1.0, 0.0, //
    ];
    let mut rects_w0 = [f64::NAN; 8];
    let mut unb_w0 = [255_u8; 2];
    let mut beh_w0 = [255_u8; 2];
    let rc_w0 = unsafe {
        narwhal_selection_core::narwhal_screen_rects_from_aabbs_f64(
            w_is_z.as_ptr(),
            [-1.0, -1.0, 0.0, -1.0, -1.0, -2.0].as_ptr(),
            [1.0, 1.0, 0.0, 1.0, 1.0, -1.0].as_ptr(),
            2,
            800.0,
            600.0,
            rects_w0.as_mut_ptr(),
            unb_w0.as_mut_ptr(),
            beh_w0.as_mut_ptr(),
        )
    };
    assert_eq!((rc_w0, unb_w0, beh_w0), (0, [1, 1], [0, 1]));
    let _ = identity;
}

#[test]
fn closed_form_straddling_and_bounded_aabb_projection_and_reach() {
    // Perspective matrix with w = z, width = 800, height = 600:
    // px = 400 + 400 * (x / z), py = 300 + 300 * (y / z) for z > 0.
    let w_is_z = [
        1.0, 0.0, 0.0, 0.0, //
        0.0, 1.0, 0.0, 0.0, //
        0.0, 0.0, 1.0, 0.0, //
        0.0, 0.0, 1.0, 0.0, //
    ];
    // Row 0: bounded asymmetric box at z = 2:
    //   x in [-0.5, 0.75] -> x/z in [-0.25, 0.375] -> px in [300.0, 550.0]
    //   y in [-0.25, 0.5] -> y/z in [-0.125, 0.25] -> py in [262.5, 375.0]
    // Row 1: wholly behind eye (z in [-2, -1]):
    //   no front corners -> [inf, inf, -inf, -inf], unbounded = 1, all_behind = 1
    // Row 2: eye-straddling asymmetric box (z in [-1, 2]):
    //   4 corners at z = -1 are behind (unbounded = 1, all_behind = 0),
    //   4 front corners at z = 2 project to [300.0, 262.5, 550.0, 375.0].
    let lower = [
        -0.5, -0.25, 2.0, //
        -1.0, -1.0, -2.0, //
        -0.5, -0.25, -1.0, //
    ];
    let upper = [
        0.75, 0.5, 2.0, //
        1.0, 1.0, -1.0, //
        0.75, 0.5, 2.0, //
    ];
    let mut rects = [f64::NAN; 12];
    let mut unbounded = [255_u8; 3];
    let mut all_behind = [255_u8; 3];
    let rc = unsafe {
        narwhal_selection_core::narwhal_screen_rects_from_aabbs_f64(
            w_is_z.as_ptr(),
            lower.as_ptr(),
            upper.as_ptr(),
            3,
            800.0,
            600.0,
            rects.as_mut_ptr(),
            unbounded.as_mut_ptr(),
            all_behind.as_mut_ptr(),
        )
    };
    assert_eq!(rc, 0);
    assert_eq!(unbounded, [0, 1, 1]);
    assert_eq!(all_behind, [0, 1, 0]);
    assert_eq!(&rects[0..4], &[300.0, 262.5, 550.0, 375.0]);
    assert_eq!(
        &rects[4..8],
        &[
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY
        ]
    );
    assert_eq!(&rects[8..12], &[300.0, 262.5, 550.0, 375.0]);

    // 3-4-5 diagonal reach boundary against Row 0's lower-left corner (300.0, 262.5):
    // Mouse at (297.0, 258.5) => dx = 3.0, dy = 4.0 => exact distance = 5.0.
    // Row 1 is all_behind => excluded; Row 2 is eye-straddling => always included.
    let mouse = [297.0, 258.5];
    let mut out = [u64::MAX; 3];
    let mut count = u64::MAX;
    let rc_hit = unsafe {
        narwhal_selection_core::narwhal_reached_aabb_indices_f64(
            w_is_z.as_ptr(),
            lower.as_ptr(),
            upper.as_ptr(),
            3,
            800.0,
            600.0,
            mouse.as_ptr(),
            2.0,
            3.0,
            out.as_mut_ptr(),
            3,
            &mut count,
        )
    };
    assert_eq!(rc_hit, 0);
    assert_eq!(&out[..count as usize], &[0, 2]);

    // 1 ULP below exact distance 5.0 excludes Row 0 while keeping straddling Row 2.
    let rc_miss = unsafe {
        narwhal_selection_core::narwhal_reached_aabb_indices_f64(
            w_is_z.as_ptr(),
            lower.as_ptr(),
            upper.as_ptr(),
            3,
            800.0,
            600.0,
            mouse.as_ptr(),
            5.0_f64.next_down(),
            0.0,
            out.as_mut_ptr(),
            3,
            &mut count,
        )
    };
    assert_eq!(rc_miss, 0);
    assert_eq!(&out[..count as usize], &[2]);
}

#[test]
fn reached_screen_rect_pins_exact_squared_distance_boundary_from_numpy_capture() {
    // Expected values frozen from pre-deletion `narwhal3d/osnap.py::rects_reach`
    // in `tests/data/osnap_aabb_numpy_capture.json` (`sq_vs_hypot_sqrt13` and
    // `sq_vs_hypot_sqrt13_up`).
    // For dx = 2.0, dy = 3.0, r = sqrt(13.0) = 3.605551275463989_f64:
    //   dx*dx + dy*dy = 13.0 > r*r = 12.999999999999998 -> EXCLUDED under squared rule
    //   (whereas hypot(2.0, 3.0) <= r would return true).
    // Stepping r up by 1 ULP includes the rectangle.
    let capture = include_str!("data/osnap_aabb_numpy_capture.json");
    assert!(capture.contains("\"sq_vs_hypot_sqrt13\""));
    assert!(capture.contains("\"sq_vs_hypot_sqrt13_up\""));

    let x0 = [100.0_f64];
    let y0 = [200.0_f64];
    let x1 = [150.0_f64];
    let y1 = [250.0_f64];
    let unbounded = [0_u8];
    let all_behind = [0_u8];
    let has_extent = [1_u8];
    let mouse = [152.0_f64, 253.0_f64];
    let r = 13.0_f64.sqrt();
    let mut out = [u64::MAX; 1];
    let mut count = u64::MAX;

    let rc_exact = unsafe {
        narwhal_selection_core::narwhal_reached_screen_rect_indices_f64(
            x0.as_ptr(),
            y0.as_ptr(),
            x1.as_ptr(),
            y1.as_ptr(),
            unbounded.as_ptr(),
            all_behind.as_ptr(),
            has_extent.as_ptr(),
            1,
            mouse.as_ptr(),
            r,
            0.0,
            out.as_mut_ptr(),
            1,
            &mut count,
        )
    };
    assert_eq!(rc_exact, 0);
    assert_eq!(count, 0, "dx*dx + dy*dy <= r*r excludes r = sqrt(13.0)");

    let rc_up = unsafe {
        narwhal_selection_core::narwhal_reached_screen_rect_indices_f64(
            x0.as_ptr(),
            y0.as_ptr(),
            x1.as_ptr(),
            y1.as_ptr(),
            unbounded.as_ptr(),
            all_behind.as_ptr(),
            has_extent.as_ptr(),
            1,
            mouse.as_ptr(),
            r.next_up(),
            0.0,
            out.as_mut_ptr(),
            1,
            &mut count,
        )
    };
    assert_eq!(rc_up, 0);
    assert_eq!(&out[..count as usize], &[0]);
}
