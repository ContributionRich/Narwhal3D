//! Curve offset fit C ABI witness replay and malformed-call safety tests.
//!
//! Covers the frozen Linux x86_64 openNURBS `Encode()` witness records
//! (smooth, closed, C0 corner trim/fill, cusp, no-fit, refusal) and all 17
//! malformed C ABI refusal checks migrated from `spike/test_offset_fit.py`
//! and `spike/test_pure_core_offset_fit_gate.py`.

use narwhal_pure_core::offset::narwhal_pure_core_offset_fit;

fn decode_hex(s: &str) -> Vec<u8> {
    assert_eq!(s.len() % 2, 0);
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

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
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(chunk[i * 4..i * 4 + 4].try_into().unwrap());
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
        for (slot, delta) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(delta);
        }
    }
    h.iter().map(|v| format!("{v:08x}")).collect()
}

fn f64_slice_le_bytes(vals: &[f64]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vals.len() * 8);
    for &v in vals {
        out.extend_from_slice(&v.to_bits().to_le_bytes());
    }
    out
}

/// Replays every row of a frozen offset fixture; returns (rows, fits, no-fits, refusals,
/// the fits' aggregate bits).
fn replay(text: &str, declined: &[usize]) -> (usize, usize, usize, usize, Vec<u8>) {
    let mut rows = 0usize;
    let mut ok_rows = 0usize;
    let mut no_fit_rows = 0usize;
    let mut refused_rows = 0usize;
    let mut aggregate_bits = Vec::new();

    for line in text.lines().filter(|l| !l.starts_with('#')) {
        let f: Vec<&str> = line.split('\t').collect();
        assert_eq!(f.len(), 15, "bad offset_fit_witnesses row");
        let idx: usize = f[0].parse().unwrap();
        let rec = decode_hex(f[1]);
        let distance = f64::from_bits(u64::from_str_radix(f[2], 16).unwrap());
        let normal = [
            f64::from_bits(u64::from_str_radix(f[3], 16).unwrap()),
            f64::from_bits(u64::from_str_radix(f[4], 16).unwrap()),
            f64::from_bits(u64::from_str_radix(f[5], 16).unwrap()),
        ];
        let tolerance = f64::from_bits(u64::from_str_radix(f[6], 16).unwrap());
        let cv_cap: usize = f[7].parse().unwrap();
        let knot_cap: usize = f[8].parse().unwrap();
        let expected_rc: i32 = f[9].parse().unwrap();
        let expected_cv_count: u64 = f[10].parse().unwrap();
        let expected_knot_count: u64 = f[11].parse().unwrap();
        let expected_dev_bits = u64::from_str_radix(f[12], 16).unwrap();

        let mut out_cvs = vec![-9.0f64; cv_cap.max(1)];
        let mut out_knots = vec![-9.0f64; knot_cap.max(1)];
        let mut out_counts = [7u64; 2];
        let mut out_dev = -9.0f64;

        let rc = unsafe {
            narwhal_pure_core_offset_fit(
                rec.as_ptr(),
                rec.len(),
                distance,
                normal.as_ptr(),
                tolerance,
                out_cvs.as_mut_ptr(),
                cv_cap,
                out_knots.as_mut_ptr(),
                knot_cap,
                out_counts.as_mut_ptr(),
                &mut out_dev,
            )
        };
        if declined.contains(&idx) {
            // The retired Python route went on with a zero tangent here; Rust declines by
            // name, and nothing is written.
            assert_eq!(rc, 1, "row {idx}: expected the named decline");
            assert!(out_cvs.iter().all(|&v| v == -9.0) && out_dev == -9.0);
            assert_eq!(out_counts, [7, 7]);
            rows += 1;
            continue;
        }
        assert_eq!(rc, expected_rc, "witness row {idx}: status mismatch");

        if expected_rc == 0 {
            ok_rows += 1;
            assert_eq!(
                out_counts,
                [expected_cv_count, expected_knot_count],
                "row {idx}"
            );
            assert_eq!(
                out_dev.to_bits(),
                expected_dev_bits,
                "row {idx}: deviation bits"
            );
            let cvs_bytes = f64_slice_le_bytes(&out_cvs[..expected_cv_count as usize * 3]);
            let knots_bytes = f64_slice_le_bytes(&out_knots[..expected_knot_count as usize]);
            assert_eq!(
                sha256_hex(&cvs_bytes),
                f[13],
                "row {idx}: cv bytes mismatch"
            );
            assert_eq!(
                sha256_hex(&knots_bytes),
                f[14],
                "row {idx}: knot bytes mismatch"
            );
            // Tail sentinel beyond written range must remain untouched.
            assert!(out_cvs[expected_cv_count as usize * 3..]
                .iter()
                .all(|&v| v == -9.0));
            assert!(out_knots[expected_knot_count as usize..]
                .iter()
                .all(|&v| v == -9.0));
            aggregate_bits.extend_from_slice(&cvs_bytes);
            aggregate_bits.extend_from_slice(&knots_bytes);
            aggregate_bits.extend_from_slice(&out_dev.to_bits().to_le_bytes());
        } else {
            if expected_rc == 2 {
                no_fit_rows += 1;
            } else if expected_rc == 3 {
                refused_rows += 1;
            }
            assert!(
                out_cvs.iter().all(|&v| v == -9.0),
                "row {idx}: refusal wrote cvs"
            );
            assert!(
                out_knots.iter().all(|&v| v == -9.0),
                "row {idx}: refusal wrote knots"
            );
            assert_eq!(out_counts, [7, 7], "row {idx}: refusal wrote counts");
            assert_eq!(out_dev, -9.0, "row {idx}: refusal wrote deviation");
        }
        rows += 1;
    }
    (rows, ok_rows, no_fit_rows, refused_rows, aggregate_bits)
}

#[test]
fn frozen_offset_fit_witnesses_match_linux_capture() {
    let text = include_str!("fixtures/offset_fit_witnesses.txt");
    let (rows, ok_rows, no_fit_rows, refused_rows, aggregate_bits) = replay(text, &[]);

    assert_eq!(rows, 10);
    assert_eq!(ok_rows, 4);
    assert_eq!(no_fit_rows, 1);
    assert_eq!(refused_rows, 1);
    assert_eq!(
        sha256_hex(&aggregate_bits),
        "547ef461308f11b3af3535e52025b6f2a8db303a8dd1730e132b9b8baa9e2ac6"
    );
}

/// Row 253 (the doubled-control-point fixture: three coincident control points, where
/// neither derivative defines a tangent).
const DECLINED_ROWS: [usize; 1] = [253];

/// Every curve the retired `spike/test_offset_fit.py` routed (100 smooth random curves, seed
/// 20261124; 150 random curves with corners, cusps and kinked seams, seed 20261125; and its
/// fixtures, including a doubled control point and a zero first derivative at the start,
/// which take openNURBS's l'Hopital tangent), with the retired Python route's answer on
/// rhino3dm 8.35.0 Linux x86_64, bit for bit.
#[test]
fn frozen_python_route_answers_match_on_random_curves() {
    let text = include_str!("fixtures/offset_fit_random_linux.txt");
    let (rows, ok_rows, no_fit_rows, refused_rows, _) = replay(text, &DECLINED_ROWS);
    assert_eq!(rows, 258);
    assert_eq!(ok_rows, 115);
    assert_eq!(
        no_fit_rows, 24,
        "25 no-fits, less row 253, which is declined"
    );
    assert_eq!(refused_rows, 118);
}

#[test]
fn malformed_offset_fit_calls_refuse_without_writing() {
    let first_line = include_str!("fixtures/offset_fit_witnesses.txt")
        .lines()
        .find(|l| !l.starts_with('#'))
        .unwrap();
    let rec = decode_hex(first_line.split('\t').nth(1).unwrap());
    let mut cvs = [-9.0f64; 375];
    let mut knots = [-9.0f64; 127];
    let mut counts = [7u64; 2];
    let mut dev = -9.0f64;
    let normal = [0.0f64, 0.0, 1.0];
    let nan_normal = [f64::NAN, 0.0, 1.0];
    let mut shared = [0.0f64; 600];
    unsafe {
        std::ptr::copy_nonoverlapping(rec.as_ptr(), shared.as_mut_ptr().cast::<u8>(), rec.len());
    }
    let odd_ptr = unsafe { shared.as_mut_ptr().cast::<u8>().add(1).cast::<f64>() };
    let overlap_knots = unsafe { cvs.as_mut_ptr().add(300) };

    let cases: [(&str, i32, i32); 17] = [
        ("zero distance", -2, unsafe {
            narwhal_pure_core_offset_fit(
                rec.as_ptr(),
                rec.len(),
                0.0,
                normal.as_ptr(),
                0.01,
                cvs.as_mut_ptr(),
                375,
                knots.as_mut_ptr(),
                127,
                counts.as_mut_ptr(),
                &mut dev,
            )
        }),
        ("infinite distance", -2, unsafe {
            narwhal_pure_core_offset_fit(
                rec.as_ptr(),
                rec.len(),
                f64::INFINITY,
                normal.as_ptr(),
                0.01,
                cvs.as_mut_ptr(),
                375,
                knots.as_mut_ptr(),
                127,
                counts.as_mut_ptr(),
                &mut dev,
            )
        }),
        ("NaN tolerance", -2, unsafe {
            narwhal_pure_core_offset_fit(
                rec.as_ptr(),
                rec.len(),
                0.5,
                normal.as_ptr(),
                f64::NAN,
                cvs.as_mut_ptr(),
                375,
                knots.as_mut_ptr(),
                127,
                counts.as_mut_ptr(),
                &mut dev,
            )
        }),
        ("NaN normal", -2, unsafe {
            narwhal_pure_core_offset_fit(
                rec.as_ptr(),
                rec.len(),
                0.5,
                nan_normal.as_ptr(),
                0.01,
                cvs.as_mut_ptr(),
                375,
                knots.as_mut_ptr(),
                127,
                counts.as_mut_ptr(),
                &mut dev,
            )
        }),
        ("small control buffer", -3, unsafe {
            narwhal_pure_core_offset_fit(
                rec.as_ptr(),
                rec.len(),
                0.5,
                normal.as_ptr(),
                0.01,
                cvs.as_mut_ptr(),
                374,
                knots.as_mut_ptr(),
                127,
                counts.as_mut_ptr(),
                &mut dev,
            )
        }),
        ("small knot buffer", -3, unsafe {
            narwhal_pure_core_offset_fit(
                rec.as_ptr(),
                rec.len(),
                0.5,
                normal.as_ptr(),
                0.01,
                cvs.as_mut_ptr(),
                375,
                knots.as_mut_ptr(),
                126,
                counts.as_mut_ptr(),
                &mut dev,
            )
        }),
        ("not a record", 1, unsafe {
            narwhal_pure_core_offset_fit(
                b"not a record".as_ptr(),
                12,
                0.5,
                normal.as_ptr(),
                0.01,
                cvs.as_mut_ptr(),
                375,
                knots.as_mut_ptr(),
                127,
                counts.as_mut_ptr(),
                &mut dev,
            )
        }),
        ("truncated record", 1, unsafe {
            narwhal_pure_core_offset_fit(
                rec.as_ptr(),
                rec.len() - 1,
                0.5,
                normal.as_ptr(),
                0.01,
                cvs.as_mut_ptr(),
                375,
                knots.as_mut_ptr(),
                127,
                counts.as_mut_ptr(),
                &mut dev,
            )
        }),
        ("empty record", 1, unsafe {
            narwhal_pure_core_offset_fit(
                std::ptr::null(),
                0,
                0.5,
                normal.as_ptr(),
                0.01,
                cvs.as_mut_ptr(),
                375,
                knots.as_mut_ptr(),
                127,
                counts.as_mut_ptr(),
                &mut dev,
            )
        }),
        ("null record", -1, unsafe {
            narwhal_pure_core_offset_fit(
                std::ptr::null(),
                rec.len(),
                0.5,
                normal.as_ptr(),
                0.01,
                cvs.as_mut_ptr(),
                375,
                knots.as_mut_ptr(),
                127,
                counts.as_mut_ptr(),
                &mut dev,
            )
        }),
        ("null normal", -1, unsafe {
            narwhal_pure_core_offset_fit(
                rec.as_ptr(),
                rec.len(),
                0.5,
                std::ptr::null(),
                0.01,
                cvs.as_mut_ptr(),
                375,
                knots.as_mut_ptr(),
                127,
                counts.as_mut_ptr(),
                &mut dev,
            )
        }),
        ("null controls", -1, unsafe {
            narwhal_pure_core_offset_fit(
                rec.as_ptr(),
                rec.len(),
                0.5,
                normal.as_ptr(),
                0.01,
                std::ptr::null_mut(),
                375,
                knots.as_mut_ptr(),
                127,
                counts.as_mut_ptr(),
                &mut dev,
            )
        }),
        ("null counts", -1, unsafe {
            narwhal_pure_core_offset_fit(
                rec.as_ptr(),
                rec.len(),
                0.5,
                normal.as_ptr(),
                0.01,
                cvs.as_mut_ptr(),
                375,
                knots.as_mut_ptr(),
                127,
                std::ptr::null_mut(),
                &mut dev,
            )
        }),
        ("null deviation", -1, unsafe {
            narwhal_pure_core_offset_fit(
                rec.as_ptr(),
                rec.len(),
                0.5,
                normal.as_ptr(),
                0.01,
                cvs.as_mut_ptr(),
                375,
                knots.as_mut_ptr(),
                127,
                counts.as_mut_ptr(),
                std::ptr::null_mut(),
            )
        }),
        ("misaligned controls", -1, unsafe {
            narwhal_pure_core_offset_fit(
                rec.as_ptr(),
                rec.len(),
                0.5,
                normal.as_ptr(),
                0.01,
                odd_ptr,
                375,
                knots.as_mut_ptr(),
                127,
                counts.as_mut_ptr(),
                &mut dev,
            )
        }),
        ("controls overlapping the record", -1, unsafe {
            narwhal_pure_core_offset_fit(
                shared.as_ptr().cast::<u8>(),
                rec.len(),
                0.5,
                normal.as_ptr(),
                0.01,
                shared.as_mut_ptr(),
                375,
                knots.as_mut_ptr(),
                127,
                counts.as_mut_ptr(),
                &mut dev,
            )
        }),
        ("knots overlapping the controls", -1, unsafe {
            narwhal_pure_core_offset_fit(
                rec.as_ptr(),
                rec.len(),
                0.5,
                normal.as_ptr(),
                0.01,
                cvs.as_mut_ptr(),
                375,
                overlap_knots,
                127,
                counts.as_mut_ptr(),
                &mut dev,
            )
        }),
    ];

    for (label, expected, got) in cases {
        assert_eq!(got, expected, "malformed case {label}");
    }
    assert!(cvs.iter().all(|&v| v == -9.0));
    assert!(knots.iter().all(|&v| v == -9.0));
    assert_eq!(counts, [7, 7]);
    assert_eq!(dev, -9.0);
}
