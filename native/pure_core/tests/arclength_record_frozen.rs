//! The retired Python arc-length inversion (`arclength._invert`), frozen.
//!
//! Each row of `fixtures/arclength_record_frozen_linux.txt` is a curve's `Encode()` record,
//! its prepared span table as the host computes it (domain, interior knots, prefix sums,
//! total and whether the total is analytic), a tolerance and twenty lengths, with the
//! retired route's answer on rhino3dm 8.35.0 Linux x86_64: the parameter's bits, or OUT
//! where it raised ValueError (a length outside the curve). The lengths include the ends,
//! lengths within the tolerance of them (the end branch the old Rust export handed back)
//! and lengths just outside. The curves are ArcCurves (arcs and circles; odd, reversed
//! and trimmed domains; radii 1e-4 to 1e6), LineCurves, PolylineCurves, PolyCurves of
//! arcs, lines, rational and plain NURBS and polylines (nested, reversed, re-domained),
//! NURBS curves, each with a user string and read from a .3dm. Captured twice,
//! byte-identical.

use narwhal_pure_core::arclength::{
    narwhal_pure_core_curve_length_table_record_v1, narwhal_pure_core_parameters_at_lengths_record,
    DONE, OUTSIDE, TABLE_HEADER,
};
use std::mem::MaybeUninit;

fn f(s: &str) -> f64 {
    f64::from_bits(u64::from_str_radix(s, 16).unwrap())
}

fn list(s: &str) -> Vec<f64> {
    if s == "-" {
        vec![]
    } else {
        s.split(',').map(f).collect()
    }
}

fn decode_hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

#[test]
fn retired_route_answers_match_bit_for_bit() {
    let text = include_str!("fixtures/arclength_record_frozen_linux.txt");
    let header = |key: &str| {
        list(
            text.lines()
                .find_map(|l| l.strip_prefix(key))
                .expect("header"),
        )
    };
    let (nodes, weights) = (header("# nodes="), header("# weights="));
    assert_eq!((nodes.len(), weights.len()), (24, 24));
    let mut classes = std::collections::BTreeMap::new();
    let (mut wrong, mut outside, mut lengths_seen) = (Vec::new(), 0, 0);
    for line in text.lines().filter(|l| !l.starts_with('#')) {
        let c: Vec<&str> = line.split('\t').collect();
        assert_eq!(c.len(), 13, "{line}");
        let record = decode_hex(c[3]);
        let (knots, cum, lengths) = (list(c[6]), list(c[7]), list(c[11]));
        let want: Vec<&str> = c[12].split(',').collect();
        let mut out = vec![0.0; lengths.len()];
        let mut status = vec![9u8; lengths.len()];
        let code = unsafe {
            narwhal_pure_core_parameters_at_lengths_record(
                record.as_ptr(),
                record.len(),
                f(c[4]),
                f(c[5]),
                knots.as_ptr(),
                knots.len(),
                cum.as_ptr(),
                f(c[8]),
                c[9].parse().unwrap(),
                nodes.as_ptr(),
                weights.as_ptr(),
                nodes.len(),
                f(c[10]),
                lengths.as_ptr(),
                lengths.len(),
                out.as_mut_ptr(),
                status.as_mut_ptr(),
            )
        };
        let ok = code == 0
            && want.iter().zip(&out).zip(&status).all(|((w, t), s)| {
                if *w == "OUT" {
                    *s == OUTSIDE
                } else {
                    *s == DONE && t.to_bits() == f(w).to_bits()
                }
            });
        if !ok {
            wrong.push(format!("{} {} {} (status {code})", c[0], c[1], c[2]));
        }
        outside += want.iter().filter(|w| **w == "OUT").count();
        lengths_seen += want.len();
        *classes.entry(c[2]).or_insert(0) += 1;
    }
    assert!(wrong.is_empty(), "rows differ: {wrong:?}");
    eprintln!("{classes:?} {lengths_seen} lengths, {outside} outside");
    assert!(
        classes.len() == 5 && outside > 0 && lengths_seen > 4000,
        "{classes:?}"
    );
}

// ---- Issue #779 (`test_17_*`): independently calibrated controls & fixture pins ----

const TCODE_CLASS: u32 = 0x0002_7FFA;
const TCODE_CLASS_UUID: u32 = 0x0002_FFFB;
const TCODE_CLASS_DATA: u32 = 0x0002_FFFC;
const TCODE_CLASS_END: u32 = 0x8002_7FFF;

/// CF33BE2A-09B4-11d4-BFFB-0010830122F0 (`ON_ArcCurve`).
const ARC_CURVE_UUID: [u8; 16] = [
    0x2a, 0xbe, 0x33, 0xcf, 0xb4, 0x09, 0xd4, 0x11, 0xbf, 0xfb, 0x00, 0x10, 0x83, 0x01, 0x22, 0xf0,
];
/// 4ED7D4E6-E947-11d3-BFE5-0010830122F0 (`ON_PolylineCurve`).
const POLYLINE_CURVE_UUID: [u8; 16] = [
    0xe6, 0xd4, 0xd7, 0x4e, 0x47, 0xe9, 0xd3, 0x11, 0xbf, 0xe5, 0x00, 0x10, 0x83, 0x01, 0x22, 0xf0,
];

fn crc32(bytes: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in bytes {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
    }
    !c
}

fn on_chunk(tcode: u32, body: &[u8], with_crc: bool) -> Vec<u8> {
    let mut out = tcode.to_le_bytes().to_vec();
    out.extend(((body.len() + 4 * usize::from(with_crc)) as i64).to_le_bytes());
    out.extend(body);
    if with_crc {
        out.extend(crc32(body).to_le_bytes());
    }
    out
}

fn frame_class_record(uuid: &[u8; 16], payload: &[u8]) -> Vec<u8> {
    let mut inner = on_chunk(TCODE_CLASS_UUID, uuid, true);
    inner.extend(on_chunk(TCODE_CLASS_DATA, payload, true));
    inner.extend(TCODE_CLASS_END.to_le_bytes());
    inner.extend(0i64.to_le_bytes());
    on_chunk(TCODE_CLASS, &inner, false)
}

fn encode_circle_arc_record(origin: [f64; 3], radius: f64, t0: f64, t1: f64) -> Vec<u8> {
    let mut payload = Vec::with_capacity(1 + 30 * 8 + 4);
    payload.push(0x10);
    let doubles: [f64; 30] = [
        origin[0],
        origin[1],
        origin[2],
        1.0,
        0.0,
        0.0, // xaxis
        0.0,
        1.0,
        0.0, // yaxis
        0.0,
        0.0,
        1.0, // zaxis
        0.0,
        0.0,
        1.0,
        -origin[2], // plane equation
        radius,
        0.0,
        0.0,
        0.0,
        0.0,
        0.0,
        0.0,
        0.0,
        0.0,
        0.0, // legacy 3 points
        0.0,
        std::f64::consts::TAU, // angle interval [0, 2*pi]
        t0,
        t1, // domain m_t
    ];
    for v in doubles {
        payload.extend(v.to_le_bytes());
    }
    payload.extend(3i32.to_le_bytes());
    frame_class_record(&ARC_CURVE_UUID, &payload)
}

fn encode_polyline_record(points: &[[f64; 3]], params: &[f64]) -> Vec<u8> {
    assert_eq!(points.len(), params.len());
    let mut payload = vec![0x10];
    payload.extend((points.len() as i32).to_le_bytes());
    for pt in points {
        for coord in pt {
            payload.extend(coord.to_le_bytes());
        }
    }
    payload.extend((params.len() as i32).to_le_bytes());
    for &t in params {
        payload.extend(t.to_le_bytes());
    }
    payload.extend(3i32.to_le_bytes());
    frame_class_record(&POLYLINE_CURVE_UUID, &payload)
}

fn frozen_gl24() -> (Vec<f64>, Vec<f64>) {
    let text = include_str!("fixtures/arclength_record_frozen_linux.txt");
    let header = |key: &str| {
        list(
            text.lines()
                .find_map(|l| l.strip_prefix(key))
                .expect("header"),
        )
    };
    let (nodes, weights) = (header("# nodes="), header("# weights="));
    assert_eq!((nodes.len(), weights.len()), (24, 24));
    (nodes, weights)
}

/// Pure-Rust SHA-256 (FIPS 180-4) over canonical LF bytes, with zero crate dependencies.
fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64) * 8;
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend(bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (i, word) in chunk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes(word.try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut hex = String::with_capacity(64);
    for word in h {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{word:08x}");
    }
    hex
}

fn canonical_lf_bytes(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    for &b in text.as_bytes() {
        if b != b'\r' {
            out.push(b);
        }
    }
    out
}

fn verify_frozen_record_fixture(text: &str) -> Result<(usize, usize, usize), String> {
    const EXPECTED_LF_SHA256: &str =
        "96b75eab2a744d5a5c2f48894c626911a7f5746de7f1347a87d315fd38e4be2d";
    const EXPECTED_ROWS: usize = 254;
    const EXPECTED_LENGTHS: usize = 5080;
    const EXPECTED_OUTSIDE: usize = 510;

    let actual_sha = sha256_hex(&canonical_lf_bytes(text));
    if actual_sha != EXPECTED_LF_SHA256 {
        return Err(format!(
            "LF SHA-256 mismatch: got {actual_sha}, expected {EXPECTED_LF_SHA256}"
        ));
    }
    let lines: Vec<&str> = text.lines().collect();
    let header_count = lines.iter().filter(|l| l.starts_with('#')).count();
    if header_count != 4 {
        return Err(format!("header count {header_count} != 4"));
    }
    let data: Vec<&str> = lines.into_iter().filter(|l| !l.starts_with('#')).collect();
    if data.len() != EXPECTED_ROWS {
        return Err(format!("row count {} != {EXPECTED_ROWS}", data.len()));
    }
    let mut classes = std::collections::BTreeMap::new();
    let mut lengths = 0usize;
    let mut outside = 0usize;
    for (idx, line) in data.iter().enumerate() {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() != 13 {
            return Err(format!("row {idx}: {} columns != 13", cols.len()));
        }
        let want: Vec<&str> = cols[12].split(',').collect();
        lengths += want.len();
        outside += want.iter().filter(|w| **w == "OUT").count();
        *classes.entry(cols[2]).or_insert(0usize) += 1;
    }
    let expected_classes = [
        ("ArcCurve", 84usize),
        ("LineCurve", 26),
        ("NurbsCurve", 26),
        ("PolyCurve", 84),
        ("PolylineCurve", 34),
    ];
    for (cls, count) in expected_classes {
        if classes.get(cls).copied() != Some(count) {
            return Err(format!(
                "class {cls} count {:?} != {count}",
                classes.get(cls)
            ));
        }
    }
    if lengths != EXPECTED_LENGTHS || outside != EXPECTED_OUTSIDE {
        return Err(format!(
            "lengths/outside ({lengths}, {outside}) != ({EXPECTED_LENGTHS}, {EXPECTED_OUTSIDE})"
        ));
    }
    Ok((data.len(), lengths, outside))
}

#[test]
fn test_17_source_arc_analytic_total_and_end_tolerance_snap() {
    // Source arc from `spike/test_native_arclength.py`:
    // Circle(Point3d(1, 2, 3), radius = 4.0) -> domain [0, 8*pi], analytic total = 8*pi.
    let (nodes, weights) = frozen_gl24();
    let total = 8.0 * std::f64::consts::PI;
    let (t0, t1) = (0.0, total);
    let record = encode_circle_arc_record([1.0, 2.0, 3.0], 4.0, t0, t1);
    let table_knots: [f64; 0] = [];
    let cum = [0.0, total];

    // 8-point inverse-length sweep + endpoint-within-tolerance snap (`total - 1e-12` at `tol = 1e-9`)
    // + out-of-range lengths (`-1.0`, `total + 1.0`, `total * 2.0`).
    let mut lengths: Vec<f64> = (0..8).map(|k| total * (k as f64) / 7.0).collect();
    lengths.push(total - 1e-12);
    lengths.push(-1.0);
    lengths.push(total + 1.0);
    lengths.push(total * 2.0);

    let mut out = vec![f64::NAN; lengths.len()];
    let mut status = vec![9u8; lengths.len()];
    let code = unsafe {
        narwhal_pure_core_parameters_at_lengths_record(
            record.as_ptr(),
            record.len(),
            t0,
            t1,
            table_knots.as_ptr(),
            table_knots.len(),
            cum.as_ptr(),
            total,
            1, // exact = true (analytic total 8*pi)
            nodes.as_ptr(),
            weights.as_ptr(),
            nodes.len(),
            1e-9,
            lengths.as_ptr(),
            lengths.len(),
            out.as_mut_ptr(),
            status.as_mut_ptr(),
        )
    };
    assert_eq!(code, 0, "record export rc {code} != 0");

    // 8-point sweep on unit-speed arc parameterisation [0, 8*pi]: t == s.
    assert_eq!(status[0], DONE);
    assert_eq!(out[0], t0, "s=0 must answer domain.T0");
    assert_eq!(status[7], DONE);
    assert_eq!(out[7], t1, "s=total must answer domain.T1");
    for k in 1..7 {
        assert_eq!(status[k], DONE, "step {k} status");
        assert!(
            (out[k] - lengths[k]).abs() <= 1e-12,
            "step {k}: got {}, expected {}",
            out[k],
            lengths[k]
        );
    }

    // Mandatory mutation control: `total - 1e-12` within `tol = 1e-9` must snap exactly to `domain.T1`.
    assert_eq!(status[8], DONE, "total - 1e-12 must return DONE");
    assert_eq!(
        out[8].to_bits(),
        t1.to_bits(),
        "total - 1e-12 within tol=1e-9 must snap exactly to domain.T1 ({t1:?}), got {:?}",
        out[8]
    );

    // Out-of-range lengths must return OUTSIDE with NaN.
    for idx in 9..12 {
        assert_eq!(status[idx], OUTSIDE, "outside idx {idx} status");
        assert!(out[idx].is_nan(), "outside idx {idx} must be NaN");
    }
}

#[test]
fn test_17_straight_polyline_literal_inverse_controls() {
    // Independent reproducible control fixture:
    // Literal straight polyline: vertices (0,0,0), (3,0,0), (3,4,0),
    // segment-domain [0, 2] (params [0, 1, 2]), segment lengths 3 and 4, total = 7.
    // Lengths 0, 3, 7 => exact parameters 0, 1, 2; plus interior midpoints 1.5 => 0.5 and 5.0 => 1.5.
    let (nodes, weights) = frozen_gl24();
    let points = [[0.0, 0.0, 0.0], [3.0, 0.0, 0.0], [3.0, 4.0, 0.0]];
    let params = [0.0, 1.0, 2.0];
    let record = encode_polyline_record(&points, &params);
    let table_knots = [1.0];
    let cum = [0.0, 3.0, 7.0];
    let total = 7.0;

    let lengths = [0.0, 1.5, 3.0, 5.0, 7.0];
    let expected = [0.0, 0.5, 1.0, 1.5, 2.0];
    let mut out = vec![f64::NAN; lengths.len()];
    let mut status = vec![9u8; lengths.len()];
    let code = unsafe {
        narwhal_pure_core_parameters_at_lengths_record(
            record.as_ptr(),
            record.len(),
            0.0,
            2.0,
            table_knots.as_ptr(),
            table_knots.len(),
            cum.as_ptr(),
            total,
            0, // exact = false
            nodes.as_ptr(),
            weights.as_ptr(),
            nodes.len(),
            1e-9,
            lengths.as_ptr(),
            lengths.len(),
            out.as_mut_ptr(),
            status.as_mut_ptr(),
        )
    };
    assert_eq!(code, 0, "polyline record export rc {code} != 0");

    // Exact endpoint controls.
    assert_eq!(status[0], DONE);
    assert_eq!(out[0], 0.0, "length 0 => parameter 0");
    assert_eq!(status[4], DONE);
    assert_eq!(out[4], 2.0, "length 7 => parameter 2");

    // Exact literal interior controls (including the corner at s=3 => t=1).
    for (i, (&s, &want_t)) in lengths.iter().zip(&expected).enumerate() {
        assert_eq!(status[i], DONE, "length {s} status");
        assert!(
            (out[i] - want_t).abs() <= 1e-12,
            "length {s}: got {}, expected {want_t}",
            out[i]
        );
    }
}

#[test]
fn test_17_fixture_pins_counts_schema_and_lf_sha256_and_rejects_tamper() {
    // 1. Pin full counts, schema, and canonical LF SHA-256 of the frozen record capture.
    let record_text = include_str!("fixtures/arclength_record_frozen_linux.txt");
    let (rows, lengths, outside) =
        verify_frozen_record_fixture(record_text).expect("tracked record fixture must calibrate");
    assert_eq!((rows, lengths, outside), (254, 5080, 510));

    // Prove a truncated copy fails calibration.
    let truncated: String = record_text.lines().take(20).collect::<Vec<_>>().join("\n") + "\n";
    assert!(
        verify_frozen_record_fixture(&truncated).is_err(),
        "truncated fixture copy must fail calibration"
    );

    // Prove a 1-character edited copy fails calibration.
    let edited = record_text.replacen("ArcCurve", "ArcCurvx", 1);
    assert_ne!(edited, record_text);
    assert!(
        verify_frozen_record_fixture(&edited).is_err(),
        "edited fixture copy must fail calibration"
    );

    // 2. Pin canonical LF SHA-256 and data row counts of the NURBS golden captures.
    let curves_text = include_str!("fixtures/arclength_curves.txt");
    assert_eq!(
        curves_text.lines().filter(|l| !l.starts_with('#')).count(),
        134,
        "arclength_curves.txt row count drift"
    );
    assert_eq!(
        sha256_hex(&canonical_lf_bytes(curves_text)),
        "b4da5a162db2b96a60939d7095e408bfea0f691690559b70e7fee31d1f32d066",
        "arclength_curves.txt canonical LF SHA-256 drift"
    );

    let golden_text = include_str!("fixtures/arclength_golden.txt");
    assert_eq!(
        golden_text.lines().filter(|l| !l.starts_with('#')).count(),
        5315,
        "arclength_golden.txt row count drift"
    );
    assert_eq!(
        sha256_hex(&canonical_lf_bytes(golden_text)),
        "a32c388b8b1465836d7838d4deae76fcf8494f79967c900e2d95ed673337a754",
        "arclength_golden.txt canonical LF SHA-256 drift"
    );
}

// ---- Issue #1301: Rust makes the length table the retired Python made ----

/// `(status, count, written doubles)` for a curve's record, whole or over a range.
fn table(record: &[u8], range: Option<(f64, f64)>, capacity: usize) -> (i32, usize, Vec<f64>) {
    let mut out = vec![MaybeUninit::<f64>::uninit(); capacity];
    let mut count = 0;
    let (a, b) = range.unwrap_or((0.0, 0.0));
    let code = unsafe {
        narwhal_pure_core_curve_length_table_record_v1(
            record.as_ptr(),
            record.len(),
            u8::from(range.is_none()),
            a,
            b,
            out.as_mut_ptr().cast(),
            capacity,
            &mut count,
        )
    };
    let written = if code == 0 { count } else { 0 };
    let values = out[..written].iter().map(|v| unsafe { v.assume_init() });
    (code, count, values.collect())
}

/// Every recorded curve's table: the Gauss-Legendre rule bit for bit, a line's and an arc's
/// closed form and a NURBS curve's whole table bit for bit, and any other total to
/// round-off.
#[test]
fn recorded_curves_get_the_retired_length_tables() {
    let text = include_str!("fixtures/arclength_record_frozen_linux.txt");
    let (nodes, weights) = frozen_gl24();
    let mut rows = 0;
    for line in text.lines().filter(|l| !l.starts_with('#')) {
        let c: Vec<&str> = line.split('\t').collect();
        let (code, count, v) = table(&decode_hex(c[3]), None, 4096);
        assert_eq!(code, 0, "{} {}", c[0], c[2]);
        assert_eq!(count, v.len());
        let breaks = (count - TABLE_HEADER - 2) / 2;
        assert_eq!((v[0], v[1]), (f(c[4]), f(c[5])));
        assert_eq!((&v[4..28], &v[28..52]), (&nodes[..], &weights[..]));
        let (old_breaks, old_cum, old) = (list(c[6]), list(c[7]), f(c[8]));
        let new_breaks = &v[52..52 + breaks];
        match c[2] {
            "ArcCurve" | "LineCurve" => assert_eq!((v[2].to_bits(), v[3]), (old.to_bits(), 1.0)),
            "NurbsCurve" => {
                assert_eq!(new_breaks, old_breaks);
                assert_eq!(&v[52 + breaks..], old_cum);
            }
            _ => {}
        }
        assert!(
            (v[2] - old).abs() <= 1e-12 * old,
            "{}: {} against {old}",
            c[0],
            v[2]
        );
        rows += 1;
    }
    assert_eq!(rows, 254);
}

#[test]
fn a_circle_measured_by_rust_inverts_at_half_its_length() {
    let circle = encode_circle_arc_record([1.0, 2.0, 3.0], 4.0, 0.0, 10.0);
    let (code, count, v) = table(&circle, None, 128);
    assert_eq!(
        (code, count, v[2], v[3]),
        (0, TABLE_HEADER + 2, 25.132741228718345, 1.0)
    );
    let (code, _, part) = table(&circle, Some((2.5, 5.0)), 128);
    assert!(code == 0 && (part[2] - std::f64::consts::TAU).abs() < 1e-13 && part[3] == 0.0);
    let (mut t, mut status) = (0.0, 9);
    let code = unsafe {
        narwhal_pure_core_parameters_at_lengths_record(
            circle.as_ptr(),
            circle.len(),
            v[0],
            v[1],
            v[52..].as_ptr(),
            0,
            v[52..].as_ptr(),
            v[2],
            1,
            v[4..].as_ptr(),
            v[28..].as_ptr(),
            24,
            1e-9,
            &12.566370614359172,
            1,
            &mut t,
            &mut status,
        )
    };
    assert!((code, status) == (0, DONE) && (t - 5.0).abs() < 1e-9, "{t}");
}

#[test]
fn the_table_export_refuses_by_code_and_writes_nothing() {
    let record = encode_polyline_record(
        &[[0.0; 3], [3.0, 4.0, 0.0], [3.0, 4.0, 12.0]],
        &[0.0, 1.0, 2.0],
    );
    let (code, count, v) = table(&record, None, 128);
    assert_eq!((code, count), (0, TABLE_HEADER + 4));
    for (got, want) in v[52..]
        .iter()
        .chain([&v[2]])
        .zip([1.0, 0.0, 5.0, 17.0, 17.0])
    {
        assert!((got - want).abs() < 1e-13, "{got} {want}");
    }
    assert_eq!(table(&record, None, count - 1), (-3, count, vec![]));
    assert_eq!(table(&record, None, count).0, 0);
    assert_eq!(table(&record, Some((0.0, 2.5)), 128).0, -5);
    assert_eq!(table(&record[..record.len() / 2], None, 128).0, 1);
    let (mut out, mut n) = ([7.0; 64], 9);
    let p = out.as_mut_ptr();
    let call = narwhal_pure_core_curve_length_table_record_v1;
    let (r, len) = (record.as_ptr(), record.len());
    unsafe {
        assert_eq!(call(std::ptr::null(), len, 1, 0.0, 0.0, p, 64, &mut n), -1);
        assert_eq!(
            call(r, len, 1, 0.0, 0.0, std::ptr::null_mut(), 64, &mut n),
            -1
        );
        assert_eq!(call(r, len, 1, 0.0, 0.0, p, 64, std::ptr::null_mut()), -1);
        assert_eq!(call(r, len, 2, 0.0, 0.0, p, 64, &mut n), -2);
        assert_eq!(call(r, len, 1, 0.0, 0.0, p, 64, p.cast()), -2);
        assert_eq!(
            call(p.cast_const().cast(), 64, 1, 0.0, 0.0, p, 64, &mut n),
            -2
        );
    }
    assert_eq!((out, n), ([7.0; 64], 9));
}
