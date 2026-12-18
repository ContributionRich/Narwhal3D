//! Native curve/curve intersection (NURBS and encoded record) ABI safety and
//! geometry cases retired from `spike/test_native_intersect.py`,
//! `spike/test_polyline_curve_hits.py`, `spike/test_pure_core_curve_hits_gate.py`,
//! and `spike/test_pure_core_curve_record_hits_gate.py`.
use narwhal_pure_core::curvex::{
    narwhal_pure_core_curve_curve_hits, narwhal_pure_core_curve_curve_record_hits,
};
use narwhal_pure_core::detmath::DetMath;

// Valid openNURBS ON_PolylineCurve binary records:
// 1. Closed rectangle (-0,-0,0)-(3,-0,0)-(3,2,0)-(-0,2,0)-(-0,-0,0), domain [0, 4].
const RECT_RECORD_HEX: &str = "fa7f0200e900000000000000fbff02001400000000000000e6d4d74e47e9d311bfe50010830122f04e9cbbdbfcff0200b1000000000000001005000000000000000000008000000000000000800000000000000000000000000000084000000000000000800000000000000000000000000000084000000000000000400000000000000000000000000000008000000000000000400000000000000000000000000000008000000000000000800000000000000000050000000000000000000000000000000000f03f000000000000004000000000000008400000000000001040030000009c6d8dcaff7f02800000000000000000";

// 2. Zigzag polyline (0,0,0)-(1,2,0)-(4,-1,0.5)-(6,3,0), domain [0, 3].
const ZIGZAG_RECORD_HEX: &str = "fa7f0200c900000000000000fbff02001400000000000000e6d4d74e47e9d311bfe50010830122f04e9cbbdbfcff020091000000000000001004000000000000000000000000000000000000000000000000000000000000000000f03f000000000000004000000000000000000000000000001040000000000000f0bf000000000000e03f000000000000184000000000000008400000000000000000040000000000000000000000000000000000f03f0000000000000040000000000000084003000000db5b6461ff7f02800000000000000000";

fn decode_hex(hex: &str) -> Vec<u8> {
    assert_eq!(hex.len() % 2, 0);
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

fn line_nurbs(p0: [f64; 3], p1: [f64; 3], t0: f64, t1: f64) -> (usize, Vec<f64>, Vec<f64>, u8) {
    (
        2,
        vec![t0, t1],
        vec![p0[0], p0[1], p0[2], 1.0, p1[0], p1[1], p1[2], 1.0],
        0,
    )
}

fn cubic_bezier(pts: [[f64; 3]; 4]) -> (usize, Vec<f64>, Vec<f64>, u8) {
    let mut cvs = Vec::with_capacity(16);
    for p in pts {
        cvs.extend_from_slice(&[p[0], p[1], p[2], 1.0]);
    }
    (4, vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0], cvs, 0)
}

fn rational_circle(cx: f64, cy: f64, r: f64) -> (usize, Vec<f64>, Vec<f64>, u8) {
    let w = std::f64::consts::FRAC_1_SQRT_2;
    let knots = vec![0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0];
    let pts: [(f64, f64, f64); 9] = [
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
    let mut cvs = Vec::with_capacity(36);
    for (x, y, wt) in pts {
        cvs.extend_from_slice(&[x * wt, y * wt, 0.0, wt]);
    }
    (3, knots, cvs, 1)
}

fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).dpowi(2) + (a[1] - b[1]).dpowi(2) + (a[2] - b[2]).dpowi(2)).sqrt()
}

#[test]
fn direct_nurbs_abi_malformed_input_safety() {
    let b_knots = [0.0_f64, 1.0];
    let b_cvs = [-1.0_f64, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0];
    let good_knots = [0.0_f64, 1.0];
    let good_cvs = [0.0_f64, -1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0];

    let call = |order: usize,
                knots: *const f64,
                knot_count: usize,
                cvs: *const f64,
                cv_count: usize,
                rational: u8,
                tol: f64,
                depth: usize,
                out_ptr: *mut f64,
                cap: usize,
                count_ptr: *mut usize|
     -> i32 {
        unsafe {
            narwhal_pure_core_curve_curve_hits(
                order,
                knots,
                knot_count,
                cvs,
                cv_count,
                rational,
                2,
                b_knots.as_ptr(),
                2,
                b_cvs.as_ptr(),
                2,
                0,
                tol,
                depth,
                out_ptr,
                cap,
                count_ptr,
            )
        }
    };

    let mut out = [0.0_f64; 5];
    let mut n = 99_usize;
    let dec_knots = [1.0_f64, 0.0];
    let empty_dom = [1.0_f64, 1.0];
    let nan_knots = [0.0_f64, f64::NAN];
    let inf_cvs = [f64::INFINITY, -1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0];
    let zero_w_cvs = [0.0_f64, -1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0];
    let neg_w_cvs = [0.0_f64, -1.0, 0.0, 1.0, 0.0, 1.0, 0.0, -1.0];
    let extra_knots = [0.0_f64, 1.0, 2.0];
    let order3_knots = [0.0_f64, 0.0, 1.0];

    let bad_cases: [(&str, i32, i32); 21] = [
        (
            "decreasing knots",
            call(
                2,
                dec_knots.as_ptr(),
                2,
                good_cvs.as_ptr(),
                2,
                0,
                1e-6,
                40,
                out.as_mut_ptr(),
                1,
                &mut n,
            ),
            -2,
        ),
        (
            "empty domain",
            call(
                2,
                empty_dom.as_ptr(),
                2,
                good_cvs.as_ptr(),
                2,
                0,
                1e-6,
                40,
                out.as_mut_ptr(),
                1,
                &mut n,
            ),
            -2,
        ),
        (
            "NaN knot",
            call(
                2,
                nan_knots.as_ptr(),
                2,
                good_cvs.as_ptr(),
                2,
                0,
                1e-6,
                40,
                out.as_mut_ptr(),
                1,
                &mut n,
            ),
            -2,
        ),
        (
            "infinite control point",
            call(
                2,
                good_knots.as_ptr(),
                2,
                inf_cvs.as_ptr(),
                2,
                0,
                1e-6,
                40,
                out.as_mut_ptr(),
                1,
                &mut n,
            ),
            -2,
        ),
        (
            "zero weight",
            call(
                2,
                good_knots.as_ptr(),
                2,
                zero_w_cvs.as_ptr(),
                2,
                1,
                1e-6,
                40,
                out.as_mut_ptr(),
                1,
                &mut n,
            ),
            -2,
        ),
        (
            "negative weight",
            call(
                2,
                good_knots.as_ptr(),
                2,
                neg_w_cvs.as_ptr(),
                2,
                1,
                1e-6,
                40,
                out.as_mut_ptr(),
                1,
                &mut n,
            ),
            -2,
        ),
        (
            "knot too many",
            call(
                2,
                extra_knots.as_ptr(),
                3,
                good_cvs.as_ptr(),
                2,
                0,
                1e-6,
                40,
                out.as_mut_ptr(),
                1,
                &mut n,
            ),
            -2,
        ),
        (
            "knot count past buffer",
            call(
                2,
                good_knots.as_ptr(),
                1 << 40,
                good_cvs.as_ptr(),
                2,
                0,
                1e-6,
                40,
                out.as_mut_ptr(),
                1,
                &mut n,
            ),
            -2,
        ),
        (
            "cv count past buffer",
            call(
                2,
                good_knots.as_ptr(),
                2,
                good_cvs.as_ptr(),
                1 << 40,
                0,
                1e-6,
                40,
                out.as_mut_ptr(),
                1,
                &mut n,
            ),
            -2,
        ),
        (
            "order 1",
            call(
                1,
                [].as_ptr(),
                0,
                good_cvs.as_ptr(),
                2,
                0,
                1e-6,
                40,
                out.as_mut_ptr(),
                1,
                &mut n,
            ),
            -2,
        ),
        (
            "more order than points",
            call(
                3,
                order3_knots.as_ptr(),
                3,
                good_cvs.as_ptr(),
                2,
                0,
                1e-6,
                40,
                out.as_mut_ptr(),
                1,
                &mut n,
            ),
            -2,
        ),
        (
            "order 33",
            call(
                33,
                good_knots.as_ptr(),
                2,
                good_cvs.as_ptr(),
                2,
                0,
                1e-6,
                40,
                out.as_mut_ptr(),
                1,
                &mut n,
            ),
            -2,
        ),
        (
            "rational flag 2",
            call(
                2,
                good_knots.as_ptr(),
                2,
                good_cvs.as_ptr(),
                2,
                2,
                1e-6,
                40,
                out.as_mut_ptr(),
                1,
                &mut n,
            ),
            -2,
        ),
        (
            "max_depth 65",
            call(
                2,
                good_knots.as_ptr(),
                2,
                good_cvs.as_ptr(),
                2,
                0,
                1e-6,
                65,
                out.as_mut_ptr(),
                1,
                &mut n,
            ),
            -2,
        ),
        (
            "max_depth 2^63",
            call(
                2,
                good_knots.as_ptr(),
                2,
                good_cvs.as_ptr(),
                2,
                0,
                1e-6,
                1_usize << 63,
                out.as_mut_ptr(),
                1,
                &mut n,
            ),
            -2,
        ),
        (
            "NaN tolerance",
            call(
                2,
                good_knots.as_ptr(),
                2,
                good_cvs.as_ptr(),
                2,
                0,
                f64::NAN,
                40,
                out.as_mut_ptr(),
                1,
                &mut n,
            ),
            -2,
        ),
        (
            "infinite tolerance",
            call(
                2,
                good_knots.as_ptr(),
                2,
                good_cvs.as_ptr(),
                2,
                0,
                f64::INFINITY,
                40,
                out.as_mut_ptr(),
                1,
                &mut n,
            ),
            -2,
        ),
        (
            "null knots with count",
            call(
                2,
                std::ptr::null(),
                2,
                good_cvs.as_ptr(),
                2,
                0,
                1e-6,
                40,
                out.as_mut_ptr(),
                1,
                &mut n,
            ),
            -1,
        ),
        (
            "null cvs with count",
            call(
                2,
                good_knots.as_ptr(),
                2,
                std::ptr::null(),
                2,
                0,
                1e-6,
                40,
                out.as_mut_ptr(),
                1,
                &mut n,
            ),
            -1,
        ),
        (
            "no count pointer",
            call(
                2,
                good_knots.as_ptr(),
                2,
                good_cvs.as_ptr(),
                2,
                0,
                1e-6,
                40,
                out.as_mut_ptr(),
                1,
                std::ptr::null_mut(),
            ),
            -1,
        ),
        (
            "hit with null output",
            call(
                2,
                good_knots.as_ptr(),
                2,
                good_cvs.as_ptr(),
                2,
                0,
                1e-6,
                40,
                std::ptr::null_mut(),
                1,
                &mut n,
            ),
            -1,
        ),
    ];
    for (name, got, want) in bad_cases {
        assert_eq!(got, want, "case {name}");
    }

    // Oversized counts on misaligned buffer must refuse as -2 before slicing.
    let buf = [0.0_f64; 8];
    let mis = unsafe { (buf.as_ptr() as *const u8).add(1) as *const f64 };
    assert_eq!(
        call(
            2,
            mis,
            1 << 40,
            mis,
            2,
            0,
            1e-6,
            40,
            out.as_mut_ptr(),
            1,
            &mut n
        ),
        -2
    );
    assert_eq!(
        call(
            2,
            mis,
            usize::MAX,
            mis,
            2,
            0,
            1e-6,
            40,
            out.as_mut_ptr(),
            1,
            &mut n
        ),
        -2
    );
    assert_eq!(
        call(
            2,
            mis,
            2,
            mis,
            1 << 40,
            0,
            1e-6,
            40,
            out.as_mut_ptr(),
            1,
            &mut n
        ),
        -2
    );

    // Valid call, max_depth 64, and capacity 0 (ERR_SIZE = -3).
    assert_eq!(
        call(
            2,
            good_knots.as_ptr(),
            2,
            good_cvs.as_ptr(),
            2,
            0,
            1e-6,
            40,
            out.as_mut_ptr(),
            1,
            &mut n
        ),
        0
    );
    assert_eq!(n, 1);
    assert_eq!(out, [0.0, 0.0, 0.0, 0.5, 0.5]);
    assert_eq!(
        call(
            2,
            good_knots.as_ptr(),
            2,
            good_cvs.as_ptr(),
            2,
            0,
            1e-6,
            64,
            out.as_mut_ptr(),
            1,
            &mut n
        ),
        0
    );
    assert_eq!(
        call(
            2,
            good_knots.as_ptr(),
            2,
            good_cvs.as_ptr(),
            2,
            0,
            1e-6,
            40,
            out.as_mut_ptr(),
            0,
            &mut n
        ),
        -3
    );
    assert_eq!(n, 1);
}

#[test]
fn deep_recursion_runs_on_small_thread_stack() {
    let stack = if cfg!(debug_assertions) {
        256 << 10
    } else {
        64 << 10
    };
    let handle = std::thread::Builder::new()
        .stack_size(stack)
        .spawn(|| {
            let (ao, ak, ac, ar) = cubic_bezier([
                [0.0, 0.0, 0.0],
                [2.0, 4.0, 0.0],
                [4.0, -4.0, 0.0],
                [6.0, 0.0, 0.0],
            ]);
            let (bo, bk, bc, br) = cubic_bezier([
                [0.0, 0.5, 0.0],
                [6.0, 0.5, 0.0],
                [12.0, 0.5, 0.0],
                [18.0, 0.5, 0.0],
            ]);
            let mut out = [0.0_f64; 320];
            let mut n = 0_usize;
            let code = unsafe {
                narwhal_pure_core_curve_curve_hits(
                    ao,
                    ak.as_ptr(),
                    ak.len(),
                    ac.as_ptr(),
                    4,
                    ar,
                    bo,
                    bk.as_ptr(),
                    bk.len(),
                    bc.as_ptr(),
                    4,
                    br,
                    0.0,
                    64,
                    out.as_mut_ptr(),
                    64,
                    &mut n,
                )
            };
            (code, n)
        })
        .unwrap();
    assert_eq!(handle.join().unwrap(), (0, 2));
}

#[test]
fn newton_fixed_point_and_nurbs_geometry_cases() {
    let run = |a: &(usize, Vec<f64>, Vec<f64>, u8),
               b: &(usize, Vec<f64>, Vec<f64>, u8),
               tol: f64,
               depth: usize|
     -> Vec<[f64; 5]> {
        let mut out = [0.0_f64; 160];
        let mut n = 0_usize;
        let code = unsafe {
            narwhal_pure_core_curve_curve_hits(
                a.0,
                a.1.as_ptr(),
                a.1.len(),
                a.2.as_ptr(),
                a.2.len() / 4,
                a.3,
                b.0,
                b.1.as_ptr(),
                b.1.len(),
                b.2.as_ptr(),
                b.2.len() / 4,
                b.3,
                tol,
                depth,
                out.as_mut_ptr(),
                32,
                &mut n,
            )
        };
        assert_eq!(code, 0);
        (0..n)
            .map(|i| {
                [
                    out[i * 5],
                    out[i * 5 + 1],
                    out[i * 5 + 2],
                    out[i * 5 + 3],
                    out[i * 5 + 4],
                ]
            })
            .collect()
    };

    // Gate witness from test_pure_core_curve_hits_gate.py: crossing lines with domain [0, 2]
    let a = line_nurbs([0.0, -1.0, 0.0], [0.0, 1.0, 0.0], 0.0, 2.0);
    let b = line_nurbs([-1.0, 0.0, 0.0], [1.0, 0.0, 0.0], 0.0, 2.0);
    assert_eq!(run(&a, &b, 1e-6, 40), vec![[0.0, 0.0, 0.0, 1.0, 1.0]]);

    // Newton fixed-point witness from test_native_intersect.py: skew lines 1 apart at tol 2
    let skew_a = line_nurbs([0.0, 0.0, 0.0], [10.0, 0.0, 0.0], 0.0, 10.0);
    let skew_b = line_nurbs([5.0, 1.0, 0.0], [5.0, 11.0, 0.0], 0.0, 10.0);
    let skew_hits = run(&skew_a, &skew_b, 2.0, 40);
    assert_eq!(skew_hits.len(), 1);
    assert!(
        dist3(
            [skew_hits[0][0], skew_hits[0][1], skew_hits[0][2]],
            [5.0, 0.5, 0.0]
        ) < 1e-12
    );
    assert!((skew_hits[0][3] - 5.0).abs() < 1e-12 && skew_hits[0][4].abs() < 1e-12);

    // Tangent line on a circle
    let circ2 = rational_circle(0.0, 0.0, 2.0);
    let tang = line_nurbs([-3.0, 2.0, 0.0], [3.0, 2.0, 0.0], 0.0, 6.0);
    let thits = run(&circ2, &tang, 1e-6, 40);
    assert_eq!(thits.len(), 1);
    assert!(dist3([thits[0][0], thits[0][1], thits[0][2]], [0.0, 2.0, 0.0]) < 1e-6);

    // Shared endpoints
    let c1 = cubic_bezier([
        [0.0, 0.0, 0.0],
        [1.0, 2.0, 0.0],
        [3.0, 1.0, 0.0],
        [4.0, 0.0, 0.0],
    ]);
    let c2 = cubic_bezier([
        [4.0, 0.0, 0.0],
        [5.0, -2.0, 0.0],
        [7.0, 1.0, 0.0],
        [8.0, 0.0, 0.0],
    ]);
    let shared = run(&c1, &c2, 1e-6, 40);
    assert_eq!(shared.len(), 1);
    assert!(dist3([shared[0][0], shared[0][1], shared[0][2]], [4.0, 0.0, 0.0]) < 1e-9);

    // Skew 3-D, no hit
    let s1 = cubic_bezier([
        [0.0, 0.0, 0.0],
        [1.0, 2.0, 1.0],
        [3.0, 1.0, 2.0],
        [4.0, 0.0, 3.0],
    ]);
    let s2 = cubic_bezier([
        [0.0, 0.0, 5.0],
        [1.0, 2.0, 6.0],
        [3.0, 1.0, 7.0],
        [4.0, 0.0, 8.0],
    ]);
    assert!(run(&s1, &s2, 1e-6, 40).is_empty());

    // Rational circle (0,0) r=5 x rational circle (6,1) r=4 -> 2 hits on both circles
    let ca = rational_circle(0.0, 0.0, 5.0);
    let cb = rational_circle(6.0, 1.0, 4.0);
    let chits = run(&ca, &cb, 1e-6, 40);
    assert_eq!(chits.len(), 2);
    for h in chits {
        assert!((dist3([h[0], h[1], h[2]], [0.0, 0.0, 0.0]) - 5.0).abs() < 1e-6);
        assert!((dist3([h[0], h[1], h[2]], [6.0, 1.0, 0.0]) - 4.0).abs() < 1e-6);
    }
}

#[test]
fn record_hits_abi_malformed_input_safety_and_polyline_intersections() {
    let rect = decode_hex(RECT_RECORD_HEX);
    let zig = decode_hex(ZIGZAG_RECORD_HEX);
    let garbage = vec![0x5A_u8; rect.len()];
    let mut out = [777.0_f64; 20];
    let mut n = 99_usize;

    struct RecordCase<'a> {
        name: &'a str,
        a_ptr: *const u8,
        a_len: usize,
        tol: f64,
        depth: usize,
        count_ptr: *mut usize,
        want: i32,
    }
    let bad_cases = [
        RecordCase {
            name: "empty record",
            a_ptr: [].as_ptr(),
            a_len: 0,
            tol: 1e-6,
            depth: 40,
            count_ptr: &mut n,
            want: -2,
        },
        RecordCase {
            name: "null record with length",
            a_ptr: std::ptr::null(),
            a_len: 64,
            tol: 1e-6,
            depth: 40,
            count_ptr: &mut n,
            want: -1,
        },
        RecordCase {
            name: "truncated record",
            a_ptr: rect.as_ptr(),
            a_len: rect.len() - 1,
            tol: 1e-6,
            depth: 40,
            count_ptr: &mut n,
            want: -2,
        },
        RecordCase {
            name: "garbage bytes",
            a_ptr: garbage.as_ptr(),
            a_len: garbage.len(),
            tol: 1e-6,
            depth: 40,
            count_ptr: &mut n,
            want: -2,
        },
        RecordCase {
            name: "NaN tolerance",
            a_ptr: rect.as_ptr(),
            a_len: rect.len(),
            tol: f64::NAN,
            depth: 40,
            count_ptr: &mut n,
            want: -2,
        },
        RecordCase {
            name: "depth 65",
            a_ptr: rect.as_ptr(),
            a_len: rect.len(),
            tol: 1e-6,
            depth: 65,
            count_ptr: &mut n,
            want: -2,
        },
        RecordCase {
            name: "no count pointer",
            a_ptr: rect.as_ptr(),
            a_len: rect.len(),
            tol: 1e-6,
            depth: 40,
            count_ptr: std::ptr::null_mut(),
            want: -1,
        },
    ];
    for c in bad_cases {
        out.fill(777.0);
        let code = unsafe {
            narwhal_pure_core_curve_curve_record_hits(
                c.a_ptr,
                c.a_len,
                rect.as_ptr(),
                rect.len(),
                c.tol,
                c.depth,
                out.as_mut_ptr(),
                4,
                c.count_ptr,
            )
        };
        assert_eq!(code, c.want, "case {}", c.name);
        assert_eq!(out, [777.0; 20], "case {} wrote output", c.name);
    }

    // Valid polyline x polyline: closed rectangle [0,3]x[0,2] x zigzag starting at (0,0,0)-(1,2,0).
    // Segment (0,0)-(1,2) meets rectangle at (0,0) and (1,2).
    let mut hits = [0.0_f64; 40];
    let mut count = 0_usize;
    let code = unsafe {
        narwhal_pure_core_curve_curve_record_hits(
            rect.as_ptr(),
            rect.len(),
            zig.as_ptr(),
            zig.len(),
            1e-6,
            40,
            hits.as_mut_ptr(),
            8,
            &mut count,
        )
    };
    assert_eq!(code, 0);
    assert!(count >= 2, "expected at least 2 hits, got {count}");
    let pts: Vec<[f64; 3]> = (0..count)
        .map(|i| [hits[i * 5], hits[i * 5 + 1], hits[i * 5 + 2]])
        .collect();
    assert!(
        pts.iter().any(|p| dist3(*p, [0.0, 0.0, 0.0]) < 1e-6),
        "{pts:?}"
    );
    assert!(
        pts.iter().any(|p| dist3(*p, [1.0, 2.0, 0.0]) < 1e-6),
        "{pts:?}"
    );
}
