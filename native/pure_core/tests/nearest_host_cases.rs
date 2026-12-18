//! Native nearest-point, polyline-nearest, batch, and callback contract cases
//! retired from `spike/test_polyline_nearest.py`,
//! `spike/test_pure_core_nearest_batch_gate.py`,
//! `spike/test_pure_core_polyline_nearest_gate.py`, `spike/test_nearest25_owned.py`,
//! and `spike/test_native_nearest.py`.
use narwhal_pure_core::detmath::DetMath;
use narwhal_pure_core::nearest::{
    narwhal_pure_core_nearest_on_callbacks_v1, narwhal_pure_core_nearest_on_nurbs,
    narwhal_pure_core_nearest_on_nurbs_many, narwhal_pure_core_nearest_on_polyline,
};
use std::ffi::c_void;

// Valid openNURBS ON_PolylineCurve binary record: closed rectangle
// (-0.0,-0.0,0)-(3,-0.0,0)-(3,2,0)-(-0.0,2,0)-(-0.0,-0.0,0), domain [0, 4].
const RECT_RECORD_HEX: &str = "fa7f0200e900000000000000fbff02001400000000000000e6d4d74e47e9d311bfe50010830122f04e9cbbdbfcff0200b1000000000000001005000000000000000000008000000000000000800000000000000000000000000000084000000000000000800000000000000000000000000000084000000000000000400000000000000000000000000000008000000000000000400000000000000000000000000000008000000000000000800000000000000000050000000000000000000000000000000000f03f000000000000004000000000000008400000000000001040030000009c6d8dcaff7f02800000000000000000";

// Valid openNURBS ON_PolylineCurve binary record: 2-point open segment
// (1,1,1)-(-2,0.5,3), domain [0.25, 0.75].
const TWO_POINT_RECORD_HEX: &str = "fa7f02008900000000000000fbff02001400000000000000e6d4d74e47e9d311bfe50010830122f04e9cbbdbfcff020051000000000000001002000000000000000000f03f000000000000f03f000000000000f03f00000000000000c0000000000000e03f000000000000084002000000000000000000d03f000000000000e83f0300000033c9ee79ff7f02800000000000000000";

fn decode_hex(hex: &str) -> Vec<u8> {
    assert_eq!(hex.len() % 2, 0);
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).dpowi(2) + (a[1] - b[1]).dpowi(2) + (a[2] - b[2]).dpowi(2)).sqrt()
}

#[test]
fn polyline_nearest_abi_malformed_input_safety() {
    let good = decode_hex(RECT_RECORD_HEX);
    let target = [0.0_f64, 0.0, 0.0];
    let nan_target = [0.0_f64, f64::NAN, 0.0];
    let garbage = vec![0xA5_u8; good.len()];

    let mut out = [999.0_f64; 10];
    let mut end = [77_u8; 2];

    struct PolylineCase<'a> {
        name: &'a str,
        rec: *const u8,
        rec_len: usize,
        closed: u8,
        tgt: *const f64,
        count: usize,
        out_ptr: *mut f64,
        want: i32,
    }
    let cases = [
        PolylineCase {
            name: "empty record",
            rec: [].as_ptr(),
            rec_len: 0,
            closed: 0,
            tgt: target.as_ptr(),
            count: 1,
            out_ptr: out.as_mut_ptr(),
            want: 1,
        },
        PolylineCase {
            name: "null record with length",
            rec: std::ptr::null(),
            rec_len: 64,
            closed: 0,
            tgt: target.as_ptr(),
            count: 1,
            out_ptr: out.as_mut_ptr(),
            want: -1,
        },
        PolylineCase {
            name: "truncated record",
            rec: good.as_ptr(),
            rec_len: good.len() - 1,
            closed: 0,
            tgt: target.as_ptr(),
            count: 1,
            out_ptr: out.as_mut_ptr(),
            want: 1,
        },
        PolylineCase {
            name: "garbage bytes",
            rec: garbage.as_ptr(),
            rec_len: garbage.len(),
            closed: 0,
            tgt: target.as_ptr(),
            count: 1,
            out_ptr: out.as_mut_ptr(),
            want: 1,
        },
        PolylineCase {
            name: "NaN target",
            rec: good.as_ptr(),
            rec_len: good.len(),
            closed: 0,
            tgt: nan_target.as_ptr(),
            count: 1,
            out_ptr: out.as_mut_ptr(),
            want: -2,
        },
        PolylineCase {
            name: "closed flag 2",
            rec: good.as_ptr(),
            rec_len: good.len(),
            closed: 2,
            tgt: target.as_ptr(),
            count: 1,
            out_ptr: out.as_mut_ptr(),
            want: -2,
        },
        PolylineCase {
            name: "target count past limit",
            rec: good.as_ptr(),
            rec_len: good.len(),
            closed: 0,
            tgt: target.as_ptr(),
            count: 100_001,
            out_ptr: out.as_mut_ptr(),
            want: -2,
        },
        PolylineCase {
            name: "no output",
            rec: good.as_ptr(),
            rec_len: good.len(),
            closed: 0,
            tgt: target.as_ptr(),
            count: 1,
            out_ptr: std::ptr::null_mut(),
            want: -1,
        },
    ];

    for c in cases {
        out.fill(999.0);
        end.fill(77);
        let code = unsafe {
            narwhal_pure_core_nearest_on_polyline(
                c.rec,
                c.rec_len,
                c.closed,
                c.tgt,
                c.count,
                c.out_ptr,
                end.as_mut_ptr(),
            )
        };
        assert_eq!(code, c.want, "case {}", c.name);
        assert_eq!(out, [999.0; 10], "case {} wrote output", c.name);
        assert_eq!(end, [77; 2], "case {} wrote end flag", c.name);
    }
}

#[test]
fn polyline_nearest_closed_form_and_batch_parity() {
    let rect = decode_hex(RECT_RECORD_HEX);
    let targets: [[f64; 3]; 4] = [
        [1.5, -1.0, 0.0], // midpoint of bottom edge (0,0)-(3,0) at t=0.5
        [3.4, 1.0, 0.0],  // midpoint of right edge (3,0)-(3,2) at t=1.5
        [3.0, 2.0, 0.0],  // exact corner at t=2.0
        [-1.0, 1.0, 0.0], // midpoint of left edge (0,2)-(0,0) at t=3.5
    ];
    let expected: [(f64, [f64; 3], f64, u8); 4] = [
        (0.5, [1.5, 0.0, 0.0], 1.0, 0),
        (1.5, [3.0, 1.0, 0.0], 0.4, 0),
        (2.0, [3.0, 2.0, 0.0], 0.0, 0),
        (3.5, [0.0, 1.0, 0.0], 1.0, 0),
    ];

    let flat_targets: Vec<f64> = targets.iter().flatten().copied().collect();
    let mut batch_out = vec![0.0_f64; targets.len() * 5];
    let mut batch_end = vec![99_u8; targets.len()];
    let code = unsafe {
        narwhal_pure_core_nearest_on_polyline(
            rect.as_ptr(),
            rect.len(),
            1,
            flat_targets.as_ptr(),
            targets.len(),
            batch_out.as_mut_ptr(),
            batch_end.as_mut_ptr(),
        )
    };
    assert_eq!(code, 0);

    for (i, (want_t, want_pt, want_d, want_end)) in expected.iter().enumerate() {
        let mut single_out = [0.0_f64; 5];
        let mut single_end = 99_u8;
        let scode = unsafe {
            narwhal_pure_core_nearest_on_polyline(
                rect.as_ptr(),
                rect.len(),
                1,
                targets[i].as_ptr(),
                1,
                single_out.as_mut_ptr(),
                &mut single_end,
            )
        };
        assert_eq!(scode, 0);
        // Single and batch calls must be bit-identical.
        assert_eq!(
            single_out.map(f64::to_bits),
            [
                batch_out[i * 5].to_bits(),
                batch_out[i * 5 + 1].to_bits(),
                batch_out[i * 5 + 2].to_bits(),
                batch_out[i * 5 + 3].to_bits(),
                batch_out[i * 5 + 4].to_bits(),
            ]
        );
        assert_eq!(single_end, batch_end[i]);
        assert!(
            (single_out[0] - want_t).abs() < 1e-12,
            "row {i}: {single_out:?}"
        );
        assert!(
            dist3([single_out[1], single_out[2], single_out[3]], *want_pt) < 1e-12,
            "row {i}: {single_out:?}"
        );
        assert!(
            (single_out[4] - want_d).abs() < 1e-12,
            "row {i}: {single_out:?}"
        );
        assert_eq!(single_end, *want_end, "row {i}");
    }

    // Open 2-point segment: off-end target sets at_end=1, interior sets at_end=0.
    let seg = decode_hex(TWO_POINT_RECORD_HEX);
    let mut out = [0.0_f64; 5];
    let mut end = 0_u8;
    let far_start = [10.0, 10.0, 0.0];
    let code = unsafe {
        narwhal_pure_core_nearest_on_polyline(
            seg.as_ptr(),
            seg.len(),
            0,
            far_start.as_ptr(),
            1,
            out.as_mut_ptr(),
            &mut end,
        )
    };
    assert_eq!(code, 0);
    assert_eq!(out[0], 0.25);
    assert_eq!(end, 1);
}

#[test]
fn nurbs_nearest_batch_matches_single_and_analytic_closed_form() {
    // Exact cubic from test_pure_core_nearest_batch_gate.py: (0,0,0), (1,2,0), (3,2,0), (4,0,0)
    let knots = [0.0_f64, 0.0, 0.0, 1.0, 1.0, 1.0];
    let cvs = [
        0.0_f64, 0.0, 0.0, 1.0, 1.0, 2.0, 0.0, 1.0, 3.0, 2.0, 0.0, 1.0, 4.0, 0.0, 0.0, 1.0,
    ];
    let targets = [2.0_f64, 1.0, 0.0, -2.0, 0.0, 0.0, 6.0, 0.0, 0.0];
    let mut batch_out = [0.0_f64; 15];
    let mut batch_end = [99_u8; 3];
    let bcode = unsafe {
        narwhal_pure_core_nearest_on_nurbs_many(
            4,
            knots.as_ptr(),
            knots.len(),
            cvs.as_ptr(),
            4,
            0,
            0,
            targets.as_ptr(),
            3,
            batch_out.as_mut_ptr(),
            batch_end.as_mut_ptr(),
        )
    };
    assert_eq!(bcode, 0);
    for i in 0..3 {
        let mut single_out = [0.0_f64; 5];
        let mut single_end = 99_u8;
        let scode = unsafe {
            narwhal_pure_core_nearest_on_nurbs(
                4,
                knots.as_ptr(),
                knots.len(),
                cvs.as_ptr(),
                4,
                0,
                0,
                targets[i * 3..].as_ptr(),
                single_out.as_mut_ptr(),
                &mut single_end,
            )
        };
        assert_eq!(scode, 0);
        assert_eq!(
            single_out.map(f64::to_bits),
            [
                batch_out[i * 5].to_bits(),
                batch_out[i * 5 + 1].to_bits(),
                batch_out[i * 5 + 2].to_bits(),
                batch_out[i * 5 + 3].to_bits(),
                batch_out[i * 5 + 4].to_bits(),
            ]
        );
        assert_eq!(single_end, batch_end[i]);
    }
    // Symmetric midpoint of Bezier (0,0),(1,2),(3,2),(4,0) at t=0.5 is (2, 1.5, 0), dist 0.5 from (2,1,0).
    assert!((batch_out[0] - 0.5).abs() < 1e-12);
    assert!(dist3([batch_out[1], batch_out[2], batch_out[3]], [2.0, 1.5, 0.0]) < 1e-12);
    assert!((batch_out[4] - 0.5).abs() < 1e-12);
    assert_eq!(batch_end[0], 0);
    assert_eq!(batch_end[1], 1);
    assert_eq!(batch_end[2], 1);

    // Uneven linear cubic from test_native_nearest.py: (0,0,0), (1,0,0), (2,0,0), (10,0,0)
    let lin_cvs = [
        0.0_f64, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 2.0, 0.0, 0.0, 1.0, 10.0, 0.0, 0.0, 1.0,
    ];
    let mut out = [0.0_f64; 5];
    let mut end = 0_u8;
    assert_eq!(
        unsafe {
            narwhal_pure_core_nearest_on_nurbs(
                4,
                knots.as_ptr(),
                knots.len(),
                lin_cvs.as_ptr(),
                4,
                0,
                0,
                [4.0, 3.0, 0.0].as_ptr(),
                out.as_mut_ptr(),
                &mut end,
            )
        },
        0
    );
    assert!(dist3([out[1], out[2], out[3]], [4.0, 0.0, 0.0]) < 1e-9);
    assert_eq!(end, 0);

    assert_eq!(
        unsafe {
            narwhal_pure_core_nearest_on_nurbs(
                4,
                knots.as_ptr(),
                knots.len(),
                lin_cvs.as_ptr(),
                4,
                0,
                0,
                [-5.0, 1.0, 0.0].as_ptr(),
                out.as_mut_ptr(),
                &mut end,
            )
        },
        0
    );
    assert_eq!([out[1], out[2], out[3]], [0.0, 0.0, 0.0]);
    assert_eq!(end, 1);

    // Rational circle centered at (1, 2, 0), radius 5.0: radial projection of (9, 8, 3) -> (5, 5, 0)
    let r = 5.0_f64;
    let w = std::f64::consts::FRAC_1_SQRT_2;
    let cx = 1.0_f64;
    let cy = 2.0_f64;
    let circle_knots = [0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0];
    let circle_pts: [(f64, f64, f64); 9] = [
        (cx + r, cy, 1.0),
        (cx + r, cy + r, w),
        (cx, cy + r, 1.0),
        (cx - r, cy + r, w),
        (cx - r, cy, 1.0),
        (cx - r, cy - r, w),
        (cx, cy - r, 1.0),
        (cx + r, cy - r, w),
        (cx + r, cy, 1.0),
    ];
    let mut circle_cvs = Vec::with_capacity(36);
    for (x, y, wt) in circle_pts {
        circle_cvs.extend_from_slice(&[x * wt, y * wt, 0.0, wt]);
    }
    assert_eq!(
        unsafe {
            narwhal_pure_core_nearest_on_nurbs(
                3,
                circle_knots.as_ptr(),
                circle_knots.len(),
                circle_cvs.as_ptr(),
                9,
                1,
                1,
                [9.0, 8.0, 3.0].as_ptr(),
                out.as_mut_ptr(),
                &mut end,
            )
        },
        0
    );
    assert!(
        dist3([out[1], out[2], out[3]], [5.0, 5.0, 0.0]) < 1e-12,
        "got {out:?}"
    );
}

#[test]
fn nurbs_nearest_refusals_and_callback_missing_derivatives() {
    let knots = [0.0_f64, 0.0, 0.0, 1.0, 1.0, 1.0];
    let cvs = [
        0.0_f64, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 2.0, 0.0, 0.0, 1.0, 3.0, 0.0, 0.0, 1.0,
    ];
    let mut out = [123.0_f64; 5];
    let mut end = 77_u8;

    // Invalid metadata (order=0) refused on both scalar and batch without writing.
    assert_eq!(
        unsafe {
            narwhal_pure_core_nearest_on_nurbs(
                0,
                knots.as_ptr(),
                knots.len(),
                cvs.as_ptr(),
                4,
                0,
                0,
                [1.0, 2.0, 0.0].as_ptr(),
                out.as_mut_ptr(),
                &mut end,
            )
        },
        -2
    );
    assert_eq!(out, [123.0; 5]);
    assert_eq!(end, 77);
    assert_eq!(
        unsafe {
            narwhal_pure_core_nearest_on_nurbs_many(
                0,
                knots.as_ptr(),
                knots.len(),
                cvs.as_ptr(),
                4,
                0,
                0,
                [1.0, 2.0, 0.0].as_ptr(),
                1,
                out.as_mut_ptr(),
                &mut end,
            )
        },
        -2
    );
    assert_eq!(out, [123.0; 5]);

    // Callback missing derivatives (code=1) stops Newton without failing;
    // derivative failure after progress keeps current parameter (from test_nearest25_owned.py).
    struct LineCtx {
        deriv_calls: usize,
        fail_after: usize,
    }
    unsafe extern "C" fn eval_line(ctx: *mut c_void, t: f64, order: u32, out: *mut f64) -> i32 {
        let state = unsafe { &mut *(ctx as *mut LineCtx) };
        if order == 0 {
            let s = unsafe { std::slice::from_raw_parts_mut(out, 3) };
            s.copy_from_slice(&[t, 0.0, 0.0]);
            return 0;
        }
        state.deriv_calls += 1;
        if state.deriv_calls > state.fail_after {
            return 1;
        }
        let s = unsafe { std::slice::from_raw_parts_mut(out, 9) };
        s.copy_from_slice(&[t, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        0
    }

    let mut ctx0 = LineCtx {
        deriv_calls: 0,
        fail_after: 0,
    };
    let target0 = [0.5_f64, 2.0, 0.0];
    assert_eq!(
        unsafe {
            narwhal_pure_core_nearest_on_callbacks_v1(
                0.0,
                1.0,
                std::ptr::null(),
                0,
                1,
                0,
                Some(eval_line),
                &mut ctx0 as *mut _ as *mut c_void,
                target0.as_ptr(),
                out.as_mut_ptr(),
                &mut end,
            )
        },
        0
    );
    assert_eq!(out, [0.5, 0.5, 0.0, 0.0, 2.0]);
    assert_eq!(end, 0);
    assert!(ctx0.deriv_calls > 0);

    let mut ctx1 = LineCtx {
        deriv_calls: 0,
        fail_after: 1,
    };
    let target1 = [0.2_f64, 2.0, 0.0];
    assert_eq!(
        unsafe {
            narwhal_pure_core_nearest_on_callbacks_v1(
                0.0,
                1.0,
                std::ptr::null(),
                0,
                1,
                0,
                Some(eval_line),
                &mut ctx1 as *mut _ as *mut c_void,
                target1.as_ptr(),
                out.as_mut_ptr(),
                &mut end,
            )
        },
        0
    );
    assert_eq!(out, [0.2, 0.2, 0.0, 0.0, 2.0]);
    assert_eq!(end, 0);
    // The seed's Newton (one answer, then the failure that stops it) and one stopped
    // Newton for each sample interval the A2 kink scan opens (2026-12-10 transcript,
    // previously spike/test_nearest25_owned.py).
    assert_eq!(ctx1.deriv_calls, 7);
}

#[test]
fn test_12_analytic_circle_and_linear_cubic_controls() {
    // Independently calibrated controls for retired numeric checks in
    // spike/test_native_nearest.py (circle radial projection, circle on-axis
    // ambiguity at domain start, uneven linear cubic interior foot and clamped
    // endpoints), verified against literals first on both scalar and batch ABI.
    let r = 5.0_f64;
    let w = std::f64::consts::FRAC_1_SQRT_2;
    let cx = 1.0_f64;
    let cy = 2.0_f64;
    let circle_knots = [0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0];
    let circle_pts: [(f64, f64, f64); 9] = [
        (cx + r, cy, 1.0),
        (cx + r, cy + r, w),
        (cx, cy + r, 1.0),
        (cx - r, cy + r, w),
        (cx - r, cy, 1.0),
        (cx - r, cy - r, w),
        (cx, cy - r, 1.0),
        (cx + r, cy - r, w),
        (cx + r, cy, 1.0),
    ];
    let mut circle_cvs = Vec::with_capacity(36);
    for (x, y, wt) in circle_pts {
        circle_cvs.extend_from_slice(&[x * wt, y * wt, 0.0, wt]);
    }

    // On-axis query (1, 2, 7) is equidistant (sqrt(5^2 + 7^2) = sqrt(74)) from
    // every point on the circle centered at (1, 2, 0) with radius 5.
    let on_axis_target = [1.0_f64, 2.0, 7.0];
    let expected_on_axis_dist = 74.0_f64.sqrt();
    for cardinal in [
        [6.0, 2.0, 0.0],
        [1.0, 7.0, 0.0],
        [-4.0, 2.0, 0.0],
        [1.0, -3.0, 0.0],
    ] {
        assert!((dist3(cardinal, on_axis_target) - expected_on_axis_dist).abs() < 1e-12);
    }

    let circle_targets = [9.0_f64, 8.0, 3.0, 1.0, 2.0, 7.0];
    let mut c_batch_out = [0.0_f64; 10];
    let mut c_batch_end = [99_u8; 2];
    assert_eq!(
        unsafe {
            narwhal_pure_core_nearest_on_nurbs_many(
                3,
                circle_knots.as_ptr(),
                circle_knots.len(),
                circle_cvs.as_ptr(),
                9,
                1,
                1,
                circle_targets.as_ptr(),
                2,
                c_batch_out.as_mut_ptr(),
                c_batch_end.as_mut_ptr(),
            )
        },
        0
    );
    // Literal controls first: radial projection (9,8,3) -> (5,5,0), dist sqrt(34).
    assert!(
        dist3(
            [c_batch_out[1], c_batch_out[2], c_batch_out[3]],
            [5.0, 5.0, 0.0]
        ) < 1e-12,
        "circle radial got {:?}",
        &c_batch_out[0..5]
    );
    assert!((c_batch_out[4] - 34.0_f64.sqrt()).abs() < 1e-12);
    assert_eq!(c_batch_end[0], 0);
    // Literal on-axis ambiguity resolves deterministically to domain start t=0 -> (6,2,0).
    assert_eq!(c_batch_out[5], 0.0);
    assert_eq!(
        [c_batch_out[6], c_batch_out[7], c_batch_out[8]],
        [6.0, 2.0, 0.0]
    );
    assert!((c_batch_out[9] - expected_on_axis_dist).abs() < 1e-12);
    assert_eq!(c_batch_end[1], 0);

    // Then verify scalar/batch bit-for-bit parity on both circle targets.
    for i in 0..2 {
        let mut single_out = [0.0_f64; 5];
        let mut single_end = 99_u8;
        assert_eq!(
            unsafe {
                narwhal_pure_core_nearest_on_nurbs(
                    3,
                    circle_knots.as_ptr(),
                    circle_knots.len(),
                    circle_cvs.as_ptr(),
                    9,
                    1,
                    1,
                    circle_targets[i * 3..].as_ptr(),
                    single_out.as_mut_ptr(),
                    &mut single_end,
                )
            },
            0
        );
        assert_eq!(
            single_out.map(f64::to_bits),
            [
                c_batch_out[i * 5].to_bits(),
                c_batch_out[i * 5 + 1].to_bits(),
                c_batch_out[i * 5 + 2].to_bits(),
                c_batch_out[i * 5 + 3].to_bits(),
                c_batch_out[i * 5 + 4].to_bits(),
            ]
        );
        assert_eq!(single_end, c_batch_end[i]);
    }

    // Uneven linear cubic: (0,0,0), (1,0,0), (2,0,0), (10,0,0) on [0, 1].
    let lin_knots = [0.0_f64, 0.0, 0.0, 1.0, 1.0, 1.0];
    let lin_cvs = [
        0.0_f64, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 2.0, 0.0, 0.0, 1.0, 10.0, 0.0, 0.0, 1.0,
    ];
    let lin_targets = [4.0_f64, 3.0, 0.0, -5.0, 1.0, 0.0, 15.0, 2.0, 0.0];
    let mut l_batch_out = [0.0_f64; 15];
    let mut l_batch_end = [99_u8; 3];
    assert_eq!(
        unsafe {
            narwhal_pure_core_nearest_on_nurbs_many(
                4,
                lin_knots.as_ptr(),
                lin_knots.len(),
                lin_cvs.as_ptr(),
                4,
                0,
                0,
                lin_targets.as_ptr(),
                3,
                l_batch_out.as_mut_ptr(),
                l_batch_end.as_mut_ptr(),
            )
        },
        0
    );
    // Literal interior foot (4, 0, 0), distance 3, non-affine parameter (t != 0.4).
    assert!(
        dist3(
            [l_batch_out[1], l_batch_out[2], l_batch_out[3]],
            [4.0, 0.0, 0.0]
        ) < 1e-9,
        "linear cubic interior got {:?}",
        &l_batch_out[0..5]
    );
    assert!((l_batch_out[4] - 3.0).abs() < 1e-9);
    assert!((l_batch_out[0] - 0.4).abs() > 0.2);
    assert_eq!(l_batch_end[0], 0);
    // Literal clamped start endpoint (0, 0, 0) for outside-line query (-5, 1, 0).
    assert_eq!(l_batch_out[5], 0.0);
    assert_eq!(
        [l_batch_out[6], l_batch_out[7], l_batch_out[8]],
        [0.0, 0.0, 0.0]
    );
    assert!((l_batch_out[9] - 26.0_f64.sqrt()).abs() < 1e-12);
    assert_eq!(l_batch_end[1], 1);
    // Literal clamped end endpoint (10, 0, 0) for outside-line query (15, 2, 0).
    assert_eq!(l_batch_out[10], 1.0);
    assert_eq!(
        [l_batch_out[11], l_batch_out[12], l_batch_out[13]],
        [10.0, 0.0, 0.0]
    );
    assert!((l_batch_out[14] - 29.0_f64.sqrt()).abs() < 1e-12);
    assert_eq!(l_batch_end[2], 1);

    // Then verify scalar/batch bit-for-bit parity on all three linear cubic targets.
    for i in 0..3 {
        let mut single_out = [0.0_f64; 5];
        let mut single_end = 99_u8;
        assert_eq!(
            unsafe {
                narwhal_pure_core_nearest_on_nurbs(
                    4,
                    lin_knots.as_ptr(),
                    lin_knots.len(),
                    lin_cvs.as_ptr(),
                    4,
                    0,
                    0,
                    lin_targets[i * 3..].as_ptr(),
                    single_out.as_mut_ptr(),
                    &mut single_end,
                )
            },
            0
        );
        assert_eq!(
            single_out.map(f64::to_bits),
            [
                l_batch_out[i * 5].to_bits(),
                l_batch_out[i * 5 + 1].to_bits(),
                l_batch_out[i * 5 + 2].to_bits(),
                l_batch_out[i * 5 + 3].to_bits(),
                l_batch_out[i * 5 + 4].to_bits(),
            ]
        );
        assert_eq!(single_end, l_batch_end[i]);
    }
}
