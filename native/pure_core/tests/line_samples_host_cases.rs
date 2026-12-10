//! Host-retired C-ABI coverage for line, polyline and polycurve uniform sampling.
//!
//! Replaces the large random/subprocess FFI loops previously in
//! `spike/test_{line,polyline,polycurve}_samples.py` and the duplicate gate probes in
//! `spike/test_pure_core_{line,polyline,polycurve}_samples_gate.py`.
use narwhal_pure_core::line_samples::{
    narwhal_pure_core_line_samples, narwhal_pure_core_polycurve_samples,
    narwhal_pure_core_polyline_samples, MAX_INTERVALS,
};

const TCODE_CLASS: u32 = 0x0002_7FFA;
const TCODE_CLASS_UUID: u32 = 0x0002_FFFB;
const TCODE_CLASS_DATA: u32 = 0x0002_FFFC;
const TCODE_CLASS_END: u32 = 0x8002_7FFF;

const LINE_CURVE_UUID: [u8; 16] = [
    0xdb, 0xd4, 0xd7, 0x4e, 0x47, 0xe9, 0xd3, 0x11, 0xbf, 0xe5, 0x00, 0x10, 0x83, 0x01, 0x22, 0xf0,
];
const POLYLINE_CURVE_UUID: [u8; 16] = [
    0xe6, 0xd4, 0xd7, 0x4e, 0x47, 0xe9, 0xd3, 0x11, 0xbf, 0xe5, 0x00, 0x10, 0x83, 0x01, 0x22, 0xf0,
];
const NURBS_CURVE_UUID: [u8; 16] = [
    0xdd, 0xd4, 0xd7, 0x4e, 0x47, 0xe9, 0xd3, 0x11, 0xbf, 0xe5, 0x00, 0x10, 0x83, 0x01, 0x22, 0xf0,
];
const POLY_CURVE_UUID: [u8; 16] = [
    0xe0, 0xd4, 0xd7, 0x4e, 0x47, 0xe9, 0xd3, 0x11, 0xbf, 0xe5, 0x00, 0x10, 0x83, 0x01, 0x22, 0xf0,
];

fn crc32_opennurbs(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                0xEDB8_8320 ^ (crc >> 1)
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn chunk(tcode: u32, body: &[u8], with_crc: bool) -> Vec<u8> {
    let length = body.len() + if with_crc { 4 } else { 0 };
    let mut out = Vec::with_capacity(12 + length);
    out.extend(tcode.to_le_bytes());
    out.extend((length as i64).to_le_bytes());
    out.extend(body);
    if with_crc {
        out.extend(crc32_opennurbs(body).to_le_bytes());
    }
    out
}

fn frame_object(uuid: &[u8; 16], payload: &[u8]) -> Vec<u8> {
    let mut inner = chunk(TCODE_CLASS_UUID, uuid, true);
    inner.extend(chunk(TCODE_CLASS_DATA, payload, true));
    inner.extend(TCODE_CLASS_END.to_le_bytes());
    inner.extend(0i64.to_le_bytes());
    chunk(TCODE_CLASS, &inner, false)
}

fn build_line_record(from: [f64; 3], to: [f64; 3], t0: f64, t1: f64) -> Vec<u8> {
    let mut payload = Vec::with_capacity(1 + 8 * 8 + 4);
    payload.push(0x10);
    for v in from.into_iter().chain(to).chain([t0, t1]) {
        payload.extend(v.to_le_bytes());
    }
    payload.extend(3i32.to_le_bytes());
    frame_object(&LINE_CURVE_UUID, &payload)
}

fn build_polyline_record(points: &[[f64; 3]], params: &[f64]) -> Vec<u8> {
    let mut payload = Vec::new();
    payload.push(0x10);
    payload.extend((points.len() as i32).to_le_bytes());
    for p in points {
        for v in p {
            payload.extend(v.to_le_bytes());
        }
    }
    payload.extend((params.len() as i32).to_le_bytes());
    for t in params {
        payload.extend(t.to_le_bytes());
    }
    payload.extend(3i32.to_le_bytes());
    frame_object(&POLYLINE_CURVE_UUID, &payload)
}

fn build_nurbs_record(order: i32, rational: bool, knots: &[f64], cvs: &[[f64; 4]]) -> Vec<u8> {
    let mut payload = Vec::new();
    payload.push(0x11);
    payload.extend(3i32.to_le_bytes());
    payload.extend((if rational { 1i32 } else { 0i32 }).to_le_bytes());
    payload.extend(order.to_le_bytes());
    payload.extend((cvs.len() as i32).to_le_bytes());
    payload.extend(0i32.to_le_bytes());
    payload.extend(0i32.to_le_bytes());
    // Placeholder bounding box (6 doubles)
    for v in [1.0f64, 0.0, 0.0, -1.0, 0.0, 0.0] {
        payload.extend(v.to_le_bytes());
    }
    payload.extend((knots.len() as i32).to_le_bytes());
    for &k in knots {
        payload.extend(k.to_le_bytes());
    }
    payload.extend((cvs.len() as i32).to_le_bytes());
    let stride = if rational { 4 } else { 3 };
    for cv in cvs {
        for &v in &cv[..stride] {
            payload.extend(v.to_le_bytes());
        }
    }
    payload.push(0u8); // SubD-friendly bool (version 1.1)
    frame_object(&NURBS_CURVE_UUID, &payload)
}

fn build_polycurve_record(t: &[f64], segments: &[Vec<u8>]) -> Vec<u8> {
    let mut direct = Vec::new();
    direct.push(0x10);
    direct.extend((segments.len() as i32).to_le_bytes());
    direct.extend([0u8; 8]); // two reserved i32 zeros
                             // Placeholder bounding box (6 doubles)
    for v in [1.0f64, 0.0, 0.0, -1.0, 0.0, 0.0] {
        direct.extend(v.to_le_bytes());
    }
    direct.extend((t.len() as i32).to_le_bytes());
    for &v in t {
        direct.extend(v.to_le_bytes());
    }
    let mut body = direct.clone();
    for seg in segments {
        body.extend(seg);
    }
    body.extend(crc32_opennurbs(&direct).to_le_bytes());
    let mut inner = chunk(TCODE_CLASS_UUID, &POLY_CURVE_UUID, true);
    inner.extend(chunk(TCODE_CLASS_DATA, &body, false));
    inner.extend(TCODE_CLASS_END.to_le_bytes());
    inner.extend(0i64.to_le_bytes());
    chunk(TCODE_CLASS, &inner, false)
}

/// Independent IEEE-754 evaluation of `ON_LineCurve::Evaluate` + `ON_Line::PointAt`.
fn expected_line_point(from: [f64; 3], to: [f64; 3], t0: f64, t1: f64, t: f64) -> [f64; 3] {
    let s = if t == t1 { 1.0 } else { (t - t0) / (t1 - t0) };
    if s < 0.5 {
        [
            from[0] + s * (to[0] - from[0]),
            from[1] + s * (to[1] - from[1]),
            from[2] + s * (to[2] - from[2]),
        ]
    } else {
        let r = 1.0 - s;
        [
            to[0] + r * (from[0] - to[0]),
            to[1] + r * (from[1] - to[1]),
            to[2] + r * (from[2] - to[2]),
        ]
    }
}

#[test]
fn line_samples_scales_signed_zero_and_shifted_domains() {
    let mut state = 20261114u64;
    let mut next_u64 = || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        state
    };
    let mut next_unit = || ((next_u64() >> 11) as f64) * (2.0 / ((1u64 << 53) as f64)) - 1.0;

    let scales = [1.0, 1e-9, 1e-3, 1e3, 1e9, 1e15];
    let counts = [1usize, 2, 3, 7, 64, 128, 255, 1000];
    let mut total_points = 0usize;

    for case_idx in 0..240 {
        let scale = scales[case_idx % scales.len()];
        let mut from = [
            next_unit() * scale,
            next_unit() * scale,
            next_unit() * scale,
        ];
        let mut to = [
            next_unit() * scale,
            next_unit() * scale,
            next_unit() * scale,
        ];
        if case_idx % 5 == 0 {
            from[case_idx % 3] = -0.0;
        }
        if case_idx % 7 == 0 {
            to[case_idx % 3] = from[case_idx % 3];
        }
        let t0 = match case_idx % 4 {
            0 => 0.0,
            1 => -0.0,
            2 => next_unit() * 1e4,
            _ => -3.75,
        };
        let span = match case_idx % 3 {
            0 => 1.0,
            1 => 3.0,
            _ => (next_unit().abs() + 1e-6) * 1e4,
        };
        let t1 = t0 + span;
        let n = counts[case_idx % counts.len()];
        let line = [from[0], from[1], from[2], to[0], to[1], to[2]];
        let mut out = vec![-9.0; 3 * (n + 1)];
        let status = unsafe {
            narwhal_pure_core_line_samples(line.as_ptr(), t0, t1, n, out.as_mut_ptr(), out.len())
        };
        assert_eq!(status, 0, "case {case_idx}");
        for i in 0..=n {
            let t = t0 + (t1 - t0) * (i as f64) / (n as f64);
            let want = expected_line_point(from, to, t0, t1, t);
            for k in 0..3 {
                assert_eq!(
                    out[3 * i + k].to_bits(),
                    want[k].to_bits(),
                    "case {case_idx} sample {i} coord {k}"
                );
            }
        }
        total_points += n + 1;
    }
    assert!(total_points > 40_000);
}

#[test]
fn line_samples_neg_zero_end_past_t1_by_one_ulp() {
    // Witness from spike/test_line_samples.py: T0 + span * 3 / 3 rounds one ulp past T1,
    // so s > 1 and (1 - s) * 0.0 is -0.0; the last sample keeps the end's -0.0.
    let line = [
        21746754.257355727,
        0.0,
        568173071.4154744,
        953038915.070224,
        -0.0,
        468194674.0347103,
    ];
    let (t0, t1) = (0.0, 936643351.9404957);
    let mut out = [-9.0; 12];
    let status = unsafe {
        narwhal_pure_core_line_samples(line.as_ptr(), t0, t1, 3, out.as_mut_ptr(), out.len())
    };
    assert_eq!(status, 0);
    assert_eq!(out[10].to_bits(), (-0.0_f64).to_bits());
    assert_eq!(1.0_f64.copysign(out[10]), -1.0);
}

#[test]
fn line_samples_overflow_and_malformed_abi_refusals() {
    let line = [0.0, 0.0, 0.0, 1.0, 2.0, 3.0];
    let nan_line = [0.0, 0.0, 0.0, f64::NAN, 2.0, 3.0];
    let mut out = [-9.0; 30];

    type LineRefusal = (
        &'static str,
        *const f64,
        f64,
        f64,
        usize,
        *mut f64,
        usize,
        i32,
    );
    let cases: [LineRefusal; 12] = [
        (
            "reversed domain",
            line.as_ptr(),
            1.0,
            0.0,
            4,
            out.as_mut_ptr(),
            30,
            -2,
        ),
        (
            "empty domain",
            line.as_ptr(),
            1.0,
            1.0,
            4,
            out.as_mut_ptr(),
            30,
            -2,
        ),
        (
            "nan domain",
            line.as_ptr(),
            f64::NAN,
            1.0,
            4,
            out.as_mut_ptr(),
            30,
            -2,
        ),
        (
            "nan end",
            nan_line.as_ptr(),
            0.0,
            1.0,
            4,
            out.as_mut_ptr(),
            30,
            -2,
        ),
        (
            "n = 0",
            line.as_ptr(),
            0.0,
            1.0,
            0,
            out.as_mut_ptr(),
            30,
            -2,
        ),
        (
            "n = MAX+1",
            line.as_ptr(),
            0.0,
            1.0,
            MAX_INTERVALS + 1,
            out.as_mut_ptr(),
            30,
            -2,
        ),
        (
            "n = SIZE_MAX",
            line.as_ptr(),
            0.0,
            1.0,
            usize::MAX,
            out.as_mut_ptr(),
            30,
            -2,
        ),
        (
            "small buffer",
            line.as_ptr(),
            0.0,
            1.0,
            9,
            out.as_mut_ptr(),
            29,
            -3,
        ),
        (
            "null line",
            std::ptr::null(),
            0.0,
            1.0,
            4,
            out.as_mut_ptr(),
            30,
            -1,
        ),
        (
            "null out",
            line.as_ptr(),
            0.0,
            1.0,
            4,
            std::ptr::null_mut(),
            30,
            -1,
        ),
        (
            "overflow span",
            line.as_ptr(),
            -1e308,
            1e308,
            4,
            out.as_mut_ptr(),
            30,
            -2,
        ),
        (
            "overflow param",
            line.as_ptr(),
            0.0,
            1e308,
            4,
            out.as_mut_ptr(),
            30,
            -2,
        ),
    ];

    for (label, lp, t0, t1, n, op, cap, want) in cases {
        let got = unsafe { narwhal_pure_core_line_samples(lp, t0, t1, n, op, cap) };
        assert_eq!(got, want, "line refusal: {label}");
        assert!(
            out.iter().all(|&v| v == -9.0),
            "sentinel overwritten: {label}"
        );
    }
}

#[test]
fn polyline_samples_rectangle_repeated_points_and_overflow() {
    // Exact gate witness from retired spike/test_pure_core_polyline_samples_gate.py:
    // Rectangle on [0, 4] sampled with n = 8 gives exact corners and edge midpoints.
    let rect = build_polyline_record(
        &[
            [0.0, 0.0, 0.0],
            [4.0, 0.0, 0.0],
            [4.0, 2.0, 0.0],
            [0.0, 2.0, 0.0],
            [0.0, 0.0, 0.0],
        ],
        &[0.0, 1.0, 2.0, 3.0, 4.0],
    );
    let mut out = [-9.0; 27];
    let status = unsafe {
        narwhal_pure_core_polyline_samples(
            rect.as_ptr(),
            rect.len(),
            8,
            out.as_mut_ptr(),
            out.len(),
        )
    };
    assert_eq!(status, 0);
    let expected: [[f64; 3]; 9] = [
        [0.0, 0.0, 0.0],
        [2.0, 0.0, 0.0],
        [4.0, 0.0, 0.0],
        [4.0, 1.0, 0.0],
        [4.0, 2.0, 0.0],
        [2.0, 2.0, 0.0],
        [0.0, 2.0, 0.0],
        [0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0],
    ];
    for (i, want) in expected.iter().enumerate() {
        assert_eq!(
            [out[3 * i], out[3 * i + 1], out[3 * i + 2]],
            *want,
            "rect sample {i}"
        );
    }

    // Repeated point (IsValid false in SDK) with uneven parameters still evaluates cleanly.
    let dup = build_polyline_record(
        &[[0.1, 0.2, 0.3], [0.1, 0.2, 0.3], [1.7, -2.9, 0.3]],
        &[0.0, 1.0, 3.0],
    );
    let mut dup_out = [-9.0; 12];
    let status = unsafe {
        narwhal_pure_core_polyline_samples(
            dup.as_ptr(),
            dup.len(),
            3,
            dup_out.as_mut_ptr(),
            dup_out.len(),
        )
    };
    assert_eq!(status, 0);
    assert_eq!([dup_out[0], dup_out[1], dup_out[2]], [0.1, 0.2, 0.3]);
    assert_eq!([dup_out[3], dup_out[4], dup_out[5]], [0.1, 0.2, 0.3]);
    assert!((dup_out[6] - 0.9).abs() < 1e-12);
    assert!((dup_out[7] - (-1.35)).abs() < 1e-12);
    assert_eq!([dup_out[9], dup_out[10], dup_out[11]], [1.7, -2.9, 0.3]);

    // Finite domain overflow (-1e308..1e308 and 0.0..1e308) refuses with -2 and writes nothing.
    for (t0, t1) in [(-1e308, 1e308), (0.0, 1e308)] {
        let wide = build_polyline_record(
            &[[0.0, 0.0, 0.0], [2.0, 4.0, 8.0], [3.0, 1.0, 0.0]],
            &[t0, 0.5 * (t0 + t1), t1],
        );
        let mut sentinel = [-9.0; 15];
        let got = unsafe {
            narwhal_pure_core_polyline_samples(
                wide.as_ptr(),
                wide.len(),
                4,
                sentinel.as_mut_ptr(),
                sentinel.len(),
            )
        };
        assert_eq!(got, -2, "polyline overflow domain ({t0}, {t1})");
        assert!(sentinel.iter().all(|&v| v == -9.0));
    }
}

#[test]
fn polyline_samples_malformed_abi_refusals() {
    let rec = build_polyline_record(
        &[[0.0, 0.0, 0.0], [3.1, 0.0, 0.0], [3.1, 2.2, 0.0]],
        &[0.0, 1.0, 2.0],
    );
    let mut out = [-9.0; 30];
    let mut shared = vec![0.0f64; rec.len() / 8 + 32];
    unsafe {
        std::ptr::copy_nonoverlapping(rec.as_ptr(), shared.as_mut_ptr() as *mut u8, rec.len());
    }
    let garbage = b"not a record";

    let cases: [(&str, *const u8, usize, usize, *mut f64, usize, i32); 10] = [
        (
            "n = 0",
            rec.as_ptr(),
            rec.len(),
            0,
            out.as_mut_ptr(),
            30,
            -2,
        ),
        (
            "n = MAX+1",
            rec.as_ptr(),
            rec.len(),
            MAX_INTERVALS + 1,
            out.as_mut_ptr(),
            30,
            -2,
        ),
        (
            "n = SIZE_MAX",
            rec.as_ptr(),
            rec.len(),
            usize::MAX,
            out.as_mut_ptr(),
            30,
            -2,
        ),
        (
            "small buffer",
            rec.as_ptr(),
            rec.len(),
            9,
            out.as_mut_ptr(),
            29,
            -3,
        ),
        (
            "not a record",
            garbage.as_ptr(),
            garbage.len(),
            4,
            out.as_mut_ptr(),
            30,
            1,
        ),
        (
            "truncated record",
            rec.as_ptr(),
            rec.len() - 1,
            4,
            out.as_mut_ptr(),
            30,
            1,
        ),
        (
            "empty record",
            std::ptr::null(),
            0,
            4,
            out.as_mut_ptr(),
            30,
            1,
        ),
        (
            "null record",
            std::ptr::null(),
            rec.len(),
            4,
            out.as_mut_ptr(),
            30,
            -1,
        ),
        (
            "null out",
            rec.as_ptr(),
            rec.len(),
            4,
            std::ptr::null_mut(),
            30,
            -1,
        ),
        (
            "out overlapping record",
            shared.as_ptr() as *const u8,
            rec.len(),
            4,
            shared.as_mut_ptr(),
            30,
            -1,
        ),
    ];

    for (label, rp, rlen, n, op, cap, want) in cases {
        let got = unsafe { narwhal_pure_core_polyline_samples(rp, rlen, n, op, cap) };
        assert_eq!(got, want, "polyline refusal: {label}");
        assert!(
            out.iter().all(|&v| v == -9.0),
            "sentinel overwritten: {label}"
        );
    }
}

#[test]
fn polycurve_samples_joined_rational_arc_nested_and_overflow() {
    // Exact gate witness from retired spike/test_pure_core_polycurve_samples_gate.py:
    // Line [0,4] + Polyline [0,2] joined on m_t = [0, 4, 6], n = 6.
    let seg_line = build_line_record([0.0, 0.0, 0.0], [4.0, 0.0, 0.0], 0.0, 4.0);
    let seg_poly = build_polyline_record(
        &[[4.0, 0.0, 0.0], [4.0, 2.0, 0.0], [0.0, 2.0, 0.0]],
        &[0.0, 1.0, 2.0],
    );
    let joined = build_polycurve_record(&[0.0, 4.0, 6.0], &[seg_line, seg_poly]);
    let mut out = [-9.0; 21];
    let status = unsafe {
        narwhal_pure_core_polycurve_samples(
            joined.as_ptr(),
            joined.len(),
            6,
            out.as_mut_ptr(),
            out.len(),
        )
    };
    assert_eq!(status, 0);
    let expected: [[f64; 3]; 7] = [
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [2.0, 0.0, 0.0],
        [3.0, 0.0, 0.0],
        [4.0, 0.0, 0.0],
        [4.0, 2.0, 0.0],
        [0.0, 2.0, 0.0],
    ];
    for (i, want) in expected.iter().enumerate() {
        assert_eq!(
            [out[3 * i], out[3 * i + 1], out[3 * i + 2]],
            *want,
            "joined sample {i}"
        );
    }

    // Curved rational quarter-circle (radius 5, weight sqrt(2)/2) nested inside a PolyCurve:
    // catches any smoothness/weight/parameter-mapping regression (midpoint must lie on circle).
    let w = std::f64::consts::FRAC_1_SQRT_2;
    let arc_nurbs = build_nurbs_record(
        3,
        true,
        &[0.0, 0.0, 1.0, 1.0],
        &[
            [5.0, 0.0, 0.0, 1.0],
            [5.0 * w, 5.0 * w, 0.0, w],
            [0.0, 5.0, 0.0, 1.0],
        ],
    );
    let inner_pc = build_polycurve_record(&[2.0, 6.0], &[arc_nurbs]);
    let tail_line = build_line_record([0.0, 5.0, 0.0], [-4.0, 5.0, 0.0], 0.0, 4.0);
    let nested = build_polycurve_record(&[0.0, 4.0, 8.0], &[inner_pc, tail_line]);
    let mut nested_out = [-9.0; 15];
    let status = unsafe {
        narwhal_pure_core_polycurve_samples(
            nested.as_ptr(),
            nested.len(),
            4,
            nested_out.as_mut_ptr(),
            nested_out.len(),
        )
    };
    assert_eq!(status, 0);
    // Sample 1 is t = 2.0 -> midpoint of quarter-circle = (5*sqrt(2)/2, 5*sqrt(2)/2, 0).
    let mid = 5.0 * std::f64::consts::FRAC_1_SQRT_2;
    assert!(
        (nested_out[3] - mid).abs() < 1e-12,
        "arc mid x = {}",
        nested_out[3]
    );
    assert!(
        (nested_out[4] - mid).abs() < 1e-12,
        "arc mid y = {}",
        nested_out[4]
    );
    assert_eq!(nested_out[5], 0.0);
    // Sample 2 is junction (0, 5, 0); sample 3 is line midpoint (-2, 5, 0); sample 4 is (-4, 5, 0).
    assert!((nested_out[6] - 0.0).abs() < 1e-12 && (nested_out[7] - 5.0).abs() < 1e-12);
    assert!((nested_out[9] - (-2.0)).abs() < 1e-12 && (nested_out[10] - 5.0).abs() < 1e-12);
    assert!((nested_out[12] - (-4.0)).abs() < 1e-12 && (nested_out[13] - 5.0).abs() < 1e-12);

    // Finite domain overflow refuses with -2 and writes nothing.
    for (t0, t1) in [(-1e308, 1e308), (0.0, 1e308)] {
        let s1 = build_line_record([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], 0.0, 1.0);
        let s2 = build_line_record([1.0, 0.0, 0.0], [2.0, 1.0, 0.0], 0.0, 1.0);
        let wide = build_polycurve_record(&[t0, 0.5 * (t0 + t1), t1], &[s1, s2]);
        let mut sentinel = [-9.0; 15];
        let got = unsafe {
            narwhal_pure_core_polycurve_samples(
                wide.as_ptr(),
                wide.len(),
                4,
                sentinel.as_mut_ptr(),
                sentinel.len(),
            )
        };
        assert_eq!(got, -2, "polycurve overflow domain ({t0}, {t1})");
        assert!(sentinel.iter().all(|&v| v == -9.0));
    }
}

#[test]
fn polycurve_samples_malformed_abi_refusals() {
    let s1 = build_line_record([0.0, 0.0, 0.0], [4.0, 0.0, 0.0], 0.0, 4.0);
    let s2 = build_polyline_record(&[[4.0, 0.0, 0.0], [4.0, 2.0, 0.0]], &[0.0, 2.0]);
    let rec = build_polycurve_record(&[0.0, 4.0, 6.0], &[s1, s2]);
    let mut out = [-9.0; 30];
    let mut shared = vec![0.0f64; rec.len() / 8 + 32];
    unsafe {
        std::ptr::copy_nonoverlapping(rec.as_ptr(), shared.as_mut_ptr() as *mut u8, rec.len());
    }
    let garbage = b"not a record";

    let cases: [(&str, *const u8, usize, usize, *mut f64, usize, i32); 10] = [
        (
            "n = 0",
            rec.as_ptr(),
            rec.len(),
            0,
            out.as_mut_ptr(),
            30,
            -2,
        ),
        (
            "n = MAX+1",
            rec.as_ptr(),
            rec.len(),
            MAX_INTERVALS + 1,
            out.as_mut_ptr(),
            30,
            -2,
        ),
        (
            "n = SIZE_MAX",
            rec.as_ptr(),
            rec.len(),
            usize::MAX,
            out.as_mut_ptr(),
            30,
            -2,
        ),
        (
            "small buffer",
            rec.as_ptr(),
            rec.len(),
            9,
            out.as_mut_ptr(),
            29,
            -3,
        ),
        (
            "not a record",
            garbage.as_ptr(),
            garbage.len(),
            4,
            out.as_mut_ptr(),
            30,
            1,
        ),
        (
            "truncated record",
            rec.as_ptr(),
            rec.len() - 1,
            4,
            out.as_mut_ptr(),
            30,
            1,
        ),
        (
            "empty record",
            std::ptr::null(),
            0,
            4,
            out.as_mut_ptr(),
            30,
            1,
        ),
        (
            "null record",
            std::ptr::null(),
            rec.len(),
            4,
            out.as_mut_ptr(),
            30,
            -1,
        ),
        (
            "null out",
            rec.as_ptr(),
            rec.len(),
            4,
            std::ptr::null_mut(),
            30,
            -1,
        ),
        (
            "out overlapping record",
            shared.as_ptr() as *const u8,
            rec.len(),
            4,
            shared.as_mut_ptr(),
            30,
            -1,
        ),
    ];

    for (label, rp, rlen, n, op, cap, want) in cases {
        let got = unsafe { narwhal_pure_core_polycurve_samples(rp, rlen, n, op, cap) };
        assert_eq!(got, want, "polycurve refusal: {label}");
        assert!(
            out.iter().all(|&v| v == -9.0),
            "sentinel overwritten: {label}"
        );
    }
}

/// Independent closed-form `ON_PolylineCurve::Evaluate` for strictly increasing parameters.
fn expected_polyline_point(points: &[[f64; 3]], params: &[f64], t: f64) -> [f64; 3] {
    let segs = points.len() - 1;
    let mut k = 0usize;
    while k + 1 < segs && params[k + 1] <= t {
        k += 1;
    }
    let (t0, t1) = (params[k], params[k + 1]);
    let s = if t == t1 {
        1.0
    } else if t == t0 {
        0.0
    } else {
        (t - t0) / (t1 - t0)
    };
    let (a, b) = (points[k], points[k + 1]);
    let r = 1.0 - s;
    [
        r * a[0] + s * b[0],
        r * a[1] + s * b[1],
        r * a[2] + s * b[2],
    ]
}

#[test]
fn polyline_samples_seeded_scale_and_domain_sweep() {
    let mut state = 20261121u64;
    let mut next_u64 = || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        state
    };
    let mut next_unit = || ((next_u64() >> 11) as f64) * (2.0 / ((1u64 << 53) as f64)) - 1.0;

    let scales = [1.0, 1e-9, 1e-3, 1e3, 1e9, 1e15];
    let counts = [2usize, 3, 5, 8, 17, 32];
    let samples = [1usize, 3, 7, 64, 128];
    let mut total_points = 0usize;

    for case_idx in 0..180 {
        let scale = scales[case_idx % scales.len()];
        let vcount = counts[case_idx % counts.len()];
        let mut pts: Vec<[f64; 3]> = (0..vcount)
            .map(|_| {
                [
                    next_unit() * scale,
                    next_unit() * scale,
                    next_unit() * scale,
                ]
            })
            .collect();
        if case_idx % 5 == 0 {
            for p in &mut pts {
                p[2] = -0.0;
            }
        }
        if case_idx % 7 == 0 && vcount > 2 {
            pts[1] = pts[0]; // repeated vertex
        }
        if case_idx % 4 == 0 && vcount > 2 {
            pts[vcount - 1] = pts[0]; // closed
        }
        let t0 = match case_idx % 3 {
            0 => 0.0,
            1 => -0.0,
            _ => next_unit() * 1e4,
        };
        let mut params = Vec::with_capacity(vcount);
        let mut cur = t0;
        params.push(cur);
        for _ in 1..vcount {
            cur += (next_unit().abs() + 0.05) * 10.0;
            params.push(cur);
        }
        let rec = build_polyline_record(&pts, &params);
        let n = samples[case_idx % samples.len()];
        let mut out = vec![-9.0; 3 * (n + 1)];
        let status = unsafe {
            narwhal_pure_core_polyline_samples(
                rec.as_ptr(),
                rec.len(),
                n,
                out.as_mut_ptr(),
                out.len(),
            )
        };
        assert_eq!(status, 0, "polyline sweep case {case_idx}");
        let (dom0, dom1) = (params[0], params[vcount - 1]);
        let span = dom1 - dom0;
        for i in 0..=n {
            let t = dom0 + span * (i as f64) / (n as f64);
            let want = expected_polyline_point(&pts, &params, t);
            for k in 0..3 {
                assert_eq!(
                    out[3 * i + k].to_bits(),
                    want[k].to_bits(),
                    "polyline sweep case {case_idx} sample {i} coord {k}"
                );
            }
        }
        total_points += n + 1;
    }
    assert!(total_points > 7_000);
}
