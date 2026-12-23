//! Surface display parameters and display grid C ABI witness replay and safety tests.
//!
//! Covers the frozen Linux x86_64 openNURBS `Encode()` surface witnesses and all
//! malformed C ABI refusal checks migrated from `spike/test_surface_display_params.py`
//! (13 malformed calls + ROOM + good write) and `spike/test_surface_grid.py`
//! (11 malformed calls + good write).

use narwhal_pure_core::surface_display::narwhal_pure_core_surface_display_params;
use narwhal_pure_core::surface_offset::narwhal_pure_core_surface_grid;

fn decode_hex(s: &str) -> Vec<u8> {
    assert_eq!(s.len() % 2, 0);
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn decode_f64_le(s: &str) -> Vec<f64> {
    let bytes = decode_hex(s);
    assert_eq!(bytes.len() % 8, 0);
    bytes
        .chunks_exact(8)
        .map(|c| f64::from_bits(u64::from_le_bytes(c.try_into().unwrap())))
        .collect()
}

fn f64_slice_le_bytes(vals: &[f64]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vals.len() * 8);
    for &v in vals {
        out.extend_from_slice(&v.to_bits().to_le_bytes());
    }
    out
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

#[test]
fn frozen_surface_display_params_witnesses_match_linux_capture() {
    let text = include_str!("fixtures/surface_display_witnesses.txt");
    let mut rows = 0usize;
    let mut ok_rows = 0usize;
    let mut room_rows = 0usize;
    let mut aggregate_bits = Vec::new();

    for line in text.lines().filter(|l| l.starts_with("display\t")) {
        let f: Vec<&str> = line.split('\t').collect();
        assert_eq!(f.len(), 10, "bad display witness row");
        let idx: usize = f[1].parse().unwrap();
        let rec = decode_hex(f[2]);
        let direction: u32 = f[3].parse().unwrap();
        let tolerance = f64::from_bits(u64::from_str_radix(f[4], 16).unwrap());
        let visible: u8 = f[5].parse().unwrap();
        let cap: usize = f[6].parse().unwrap();
        let expected_rc: i32 = f[7].parse().unwrap();
        let expected_count: usize = f[8].parse().unwrap();

        let mut out = vec![-9.0f64; cap.max(1)];
        let mut count = 7usize;

        let rc = unsafe {
            narwhal_pure_core_surface_display_params(
                rec.as_ptr(),
                rec.len(),
                direction,
                tolerance,
                visible,
                out.as_mut_ptr(),
                cap,
                &mut count,
            )
        };
        assert_eq!(rc, expected_rc, "display row {idx}: status mismatch");

        match expected_rc {
            0 => {
                ok_rows += 1;
                assert_eq!(count, expected_count, "display row {idx}: count");
                let written = f64_slice_le_bytes(&out[..count]);
                assert_eq!(
                    sha256_hex(&written),
                    f[9],
                    "display row {idx}: params digest"
                );
                assert!(out[count..].iter().all(|&v| v == -9.0));
                if idx < 8 {
                    aggregate_bits.extend_from_slice(&(count as u64).to_le_bytes());
                    aggregate_bits.extend_from_slice(&written);
                }
            }
            4 => {
                room_rows += 1;
                assert_eq!(count, expected_count, "display row {idx}: room count");
                assert!(
                    out.iter().all(|&v| v == -9.0),
                    "display row {idx}: room wrote buffer"
                );
            }
            _ => {
                assert_eq!(count, 7, "display row {idx}: refusal wrote count");
                assert!(
                    out.iter().all(|&v| v == -9.0),
                    "display row {idx}: refusal wrote buffer"
                );
            }
        }
        rows += 1;
    }

    assert_eq!(rows, 13);
    assert_eq!(ok_rows, 9);
    assert_eq!(room_rows, 1);
    assert_eq!(
        sha256_hex(&aggregate_bits),
        "315d311aca437b472434dc1a0b7bac5f06f2241938488a66b5c9f3a79c3dfeb9"
    );
}

#[test]
fn frozen_surface_grid_witnesses_match_linux_capture() {
    let text = include_str!("fixtures/surface_display_witnesses.txt");
    let mut rows = 0usize;
    let mut ok_rows = 0usize;
    let mut aggregate_bits = Vec::new();

    for line in text.lines().filter(|l| l.starts_with("grid\t")) {
        let f: Vec<&str> = line.split('\t').collect();
        assert_eq!(f.len(), 9, "bad grid witness row");
        let idx: usize = f[1].parse().unwrap();
        let rec = decode_hex(f[2]);
        let us = decode_f64_le(f[3]);
        let vs = decode_f64_le(f[4]);
        let cap: usize = f[5].parse().unwrap();
        let expected_rc: i32 = f[6].parse().unwrap();

        let mut pts = vec![-9.0f64; cap.max(1)];
        let mut nrm = vec![-9.0f64; cap.max(1)];

        let rc = unsafe {
            narwhal_pure_core_surface_grid(
                rec.as_ptr(),
                rec.len(),
                us.as_ptr(),
                us.len(),
                vs.as_ptr(),
                vs.len(),
                pts.as_mut_ptr(),
                nrm.as_mut_ptr(),
                cap,
            )
        };
        assert_eq!(rc, expected_rc, "grid row {idx}: status mismatch");

        if expected_rc == 0 {
            ok_rows += 1;
            let nvals = us.len() * vs.len() * 3;
            let pb = f64_slice_le_bytes(&pts[..nvals]);
            let nb = f64_slice_le_bytes(&nrm[..nvals]);
            assert_eq!(sha256_hex(&pb), f[7], "grid row {idx}: points digest");
            assert_eq!(sha256_hex(&nb), f[8], "grid row {idx}: normals digest");
            assert!(pts[nvals..].iter().all(|&v| v == -9.0));
            assert!(nrm[nvals..].iter().all(|&v| v == -9.0));
            aggregate_bits.extend_from_slice(&pb);
            aggregate_bits.extend_from_slice(&nb);
        } else {
            assert!(
                pts.iter().all(|&v| v == -9.0),
                "grid row {idx}: refusal wrote pts"
            );
            assert!(
                nrm.iter().all(|&v| v == -9.0),
                "grid row {idx}: refusal wrote nrm"
            );
        }
        rows += 1;
    }

    assert_eq!(rows, 5);
    assert_eq!(ok_rows, 2);
    assert_eq!(
        sha256_hex(&aggregate_bits),
        "0e1e3b8f2c40e1a0ad460abbc5f5719d53c438fc57c45489d37740d2a1b65b02"
    );
}

#[test]
fn malformed_surface_display_params_calls_refuse_without_writing() {
    let first_line = include_str!("fixtures/surface_display_witnesses.txt")
        .lines()
        .find(|l| l.starts_with("display\t"))
        .unwrap();
    let rec = decode_hex(first_line.split('\t').nth(2).unwrap());
    let mut rec_aligned = vec![0.0f64; rec.len().div_ceil(8) + 16];
    unsafe {
        std::ptr::copy_nonoverlapping(
            rec.as_ptr(),
            rec_aligned.as_mut_ptr().cast::<u8>(),
            rec.len(),
        );
    }
    let mut out = [-9.0f64; 512];
    let mut count = [7usize; 2];
    let odd_out = unsafe { out.as_mut_ptr().cast::<u8>().add(1).cast::<f64>() };
    let odd_count = unsafe { count.as_mut_ptr().cast::<u8>().add(1).cast::<usize>() };
    let overlap_count = unsafe { out.as_mut_ptr().add(8).cast::<usize>() };

    let cases: [(&str, i32, i32); 13] = [
        ("direction 2", -2, unsafe {
            narwhal_pure_core_surface_display_params(
                rec.as_ptr(),
                rec.len(),
                2,
                0.01,
                1,
                out.as_mut_ptr(),
                512,
                count.as_mut_ptr(),
            )
        }),
        ("a NaN tolerance", -2, unsafe {
            narwhal_pure_core_surface_display_params(
                rec.as_ptr(),
                rec.len(),
                0,
                f64::NAN,
                1,
                out.as_mut_ptr(),
                512,
                count.as_mut_ptr(),
            )
        }),
        ("an infinite tolerance", -2, unsafe {
            narwhal_pure_core_surface_display_params(
                rec.as_ptr(),
                rec.len(),
                0,
                f64::INFINITY,
                1,
                out.as_mut_ptr(),
                512,
                count.as_mut_ptr(),
            )
        }),
        ("visible flag 2", -2, unsafe {
            narwhal_pure_core_surface_display_params(
                rec.as_ptr(),
                rec.len(),
                0,
                0.01,
                2,
                out.as_mut_ptr(),
                512,
                count.as_mut_ptr(),
            )
        }),
        ("not a record", 1, unsafe {
            narwhal_pure_core_surface_display_params(
                b"not a record".as_ptr(),
                12,
                0,
                0.01,
                1,
                out.as_mut_ptr(),
                512,
                count.as_mut_ptr(),
            )
        }),
        ("truncated record", 1, unsafe {
            narwhal_pure_core_surface_display_params(
                rec.as_ptr(),
                rec.len() - 1,
                0,
                0.01,
                1,
                out.as_mut_ptr(),
                512,
                count.as_mut_ptr(),
            )
        }),
        ("null record", -1, unsafe {
            narwhal_pure_core_surface_display_params(
                std::ptr::null(),
                rec.len(),
                0,
                0.01,
                1,
                out.as_mut_ptr(),
                512,
                count.as_mut_ptr(),
            )
        }),
        ("null parameters", -1, unsafe {
            narwhal_pure_core_surface_display_params(
                rec.as_ptr(),
                rec.len(),
                0,
                0.01,
                1,
                std::ptr::null_mut(),
                512,
                count.as_mut_ptr(),
            )
        }),
        ("null count", -1, unsafe {
            narwhal_pure_core_surface_display_params(
                rec.as_ptr(),
                rec.len(),
                0,
                0.01,
                1,
                out.as_mut_ptr(),
                512,
                std::ptr::null_mut(),
            )
        }),
        ("misaligned parameters", -1, unsafe {
            narwhal_pure_core_surface_display_params(
                rec.as_ptr(),
                rec.len(),
                0,
                0.01,
                1,
                odd_out,
                8,
                count.as_mut_ptr(),
            )
        }),
        ("misaligned count", -1, unsafe {
            narwhal_pure_core_surface_display_params(
                rec.as_ptr(),
                rec.len(),
                0,
                0.01,
                1,
                out.as_mut_ptr(),
                512,
                odd_count,
            )
        }),
        ("count inside the parameters", -1, unsafe {
            narwhal_pure_core_surface_display_params(
                rec.as_ptr(),
                rec.len(),
                0,
                0.01,
                1,
                out.as_mut_ptr(),
                512,
                overlap_count,
            )
        }),
        ("parameters over the record", -1, unsafe {
            narwhal_pure_core_surface_display_params(
                rec_aligned.as_ptr().cast::<u8>(),
                rec.len(),
                0,
                0.01,
                1,
                rec_aligned.as_mut_ptr(),
                8,
                count.as_mut_ptr(),
            )
        }),
    ];

    for (label, expected, got) in cases {
        assert_eq!(got, expected, "malformed display case {label}");
    }
    assert!(out.iter().all(|&v| v == -9.0));
    assert_eq!(count, [7, 7]);

    // Short buffer reports ROOM (4) and writes only count[0].
    let room = unsafe {
        narwhal_pure_core_surface_display_params(
            rec.as_ptr(),
            rec.len(),
            0,
            0.01,
            1,
            out.as_mut_ptr(),
            3,
            count.as_mut_ptr(),
        )
    };
    assert_eq!(room, 4);
    assert!(out.iter().all(|&v| v == -9.0));
    assert!(count[0] > 3);
    assert_eq!(count[1], 7);
    let need = count[0];

    // Full call writes exactly `need` parameters.
    let good = unsafe {
        narwhal_pure_core_surface_display_params(
            rec.as_ptr(),
            rec.len(),
            0,
            0.01,
            1,
            out.as_mut_ptr(),
            512,
            count.as_mut_ptr(),
        )
    };
    assert_eq!(good, 0);
    assert_eq!(count[0], need);
    assert!(out[..need].iter().all(|&v| v != -9.0));
    assert!(out[need..].iter().all(|&v| v == -9.0));
}

#[test]
fn malformed_surface_grid_calls_refuse_without_writing() {
    let first_line = include_str!("fixtures/surface_display_witnesses.txt")
        .lines()
        .find(|l| l.starts_with("grid\t"))
        .unwrap();
    let rec = decode_hex(first_line.split('\t').nth(2).unwrap());
    let mut us = [0.0f64, 0.3, 0.6, 1.0];
    let vs = [0.0f64, 0.5, 1.0];
    let bad = [0.0f64, f64::NAN, 1.0];
    let mut pts = [-9.0f64; 64];
    let mut nrm = [-9.0f64; 64];
    let odd_nrm = unsafe { nrm.as_mut_ptr().cast::<u8>().add(1).cast::<f64>() };
    let overlap_nrm = unsafe { pts.as_mut_ptr().add(8) };

    let cases: [(&str, i32, i32); 11] = [
        ("a NaN parameter", -2, unsafe {
            narwhal_pure_core_surface_grid(
                rec.as_ptr(),
                rec.len(),
                us.as_ptr(),
                4,
                bad.as_ptr(),
                3,
                pts.as_mut_ptr(),
                nrm.as_mut_ptr(),
                64,
            )
        }),
        ("short buffers", -3, unsafe {
            narwhal_pure_core_surface_grid(
                rec.as_ptr(),
                rec.len(),
                us.as_ptr(),
                4,
                vs.as_ptr(),
                3,
                pts.as_mut_ptr(),
                nrm.as_mut_ptr(),
                35,
            )
        }),
        ("too many nodes", -3, unsafe {
            narwhal_pure_core_surface_grid(
                rec.as_ptr(),
                rec.len(),
                us.as_ptr(),
                1 << 11,
                vs.as_ptr(),
                1 << 10,
                pts.as_mut_ptr(),
                nrm.as_mut_ptr(),
                64,
            )
        }),
        ("not a record", 1, unsafe {
            narwhal_pure_core_surface_grid(
                b"not a record".as_ptr(),
                12,
                us.as_ptr(),
                4,
                vs.as_ptr(),
                3,
                pts.as_mut_ptr(),
                nrm.as_mut_ptr(),
                64,
            )
        }),
        ("truncated record", 1, unsafe {
            narwhal_pure_core_surface_grid(
                rec.as_ptr(),
                rec.len() - 1,
                us.as_ptr(),
                4,
                vs.as_ptr(),
                3,
                pts.as_mut_ptr(),
                nrm.as_mut_ptr(),
                64,
            )
        }),
        ("null record", -1, unsafe {
            narwhal_pure_core_surface_grid(
                std::ptr::null(),
                rec.len(),
                us.as_ptr(),
                4,
                vs.as_ptr(),
                3,
                pts.as_mut_ptr(),
                nrm.as_mut_ptr(),
                64,
            )
        }),
        ("null parameters", -1, unsafe {
            narwhal_pure_core_surface_grid(
                rec.as_ptr(),
                rec.len(),
                std::ptr::null(),
                4,
                vs.as_ptr(),
                3,
                pts.as_mut_ptr(),
                nrm.as_mut_ptr(),
                64,
            )
        }),
        ("null points", -1, unsafe {
            narwhal_pure_core_surface_grid(
                rec.as_ptr(),
                rec.len(),
                us.as_ptr(),
                4,
                vs.as_ptr(),
                3,
                std::ptr::null_mut(),
                nrm.as_mut_ptr(),
                64,
            )
        }),
        ("misaligned normals", -1, unsafe {
            narwhal_pure_core_surface_grid(
                rec.as_ptr(),
                rec.len(),
                us.as_ptr(),
                4,
                vs.as_ptr(),
                3,
                pts.as_mut_ptr(),
                odd_nrm,
                36,
            )
        }),
        ("normals overlapping the points", -1, unsafe {
            narwhal_pure_core_surface_grid(
                rec.as_ptr(),
                rec.len(),
                us.as_ptr(),
                4,
                vs.as_ptr(),
                3,
                pts.as_mut_ptr(),
                overlap_nrm,
                36,
            )
        }),
        ("points overlapping the parameters", -1, unsafe {
            narwhal_pure_core_surface_grid(
                rec.as_ptr(),
                rec.len(),
                us.as_ptr(),
                4,
                vs.as_ptr(),
                3,
                us.as_mut_ptr(),
                nrm.as_mut_ptr(),
                36,
            )
        }),
    ];

    for (label, expected, got) in cases {
        assert_eq!(got, expected, "malformed grid case {label}");
    }
    assert!(pts.iter().all(|&v| v == -9.0));
    assert!(nrm.iter().all(|&v| v == -9.0));

    let good = unsafe {
        narwhal_pure_core_surface_grid(
            rec.as_ptr(),
            rec.len(),
            us.as_ptr(),
            4,
            vs.as_ptr(),
            3,
            pts.as_mut_ptr(),
            nrm.as_mut_ptr(),
            64,
        )
    };
    assert_eq!(good, 0);
    assert!(pts[..36].iter().all(|&v| v != -9.0));
    assert!(pts[36..].iter().all(|&v| v == -9.0));
}

const WINDOWS_CAPTURE: &str = include_str!("fixtures/surface_grid_windows_msvc.txt");

/// A record `surface_grid_windows_msvc.txt` holds by name.
fn windows_record(label: &str) -> Vec<u8> {
    let line = WINDOWS_CAPTURE
        .lines()
        .find(|l| l.starts_with(&format!("record\t{label}\t")))
        .unwrap();
    decode_hex(line.split('\t').nth(2).unwrap())
}

/// Largest difference, how many values differ in any bit, and the largest expected magnitude
/// (at least 1, so unit normals and points near the origin share one scale rule).
fn compare(got: &[f64], want: &[f64]) -> (f64, usize, f64) {
    let gap = got
        .iter()
        .zip(want)
        .map(|(g, w)| (g - w).abs())
        .fold(0.0, f64::max);
    let differ = got
        .iter()
        .zip(want)
        .filter(|(g, w)| g.to_bits() != w.to_bits())
        .count();
    let scale = want.iter().map(|w| w.abs()).fold(1.0, f64::max);
    (gap, differ, scale)
}

/// A second capture platform for the display grids: rhino3dm on Windows MSVC (the other grid
/// fixtures are Linux captures). Planes, NURBS surfaces and extrusions use no sin or cos, so
/// Rust must give their exact bits. A revolved surface does, and the Windows C library rounds
/// some of those one last bit away from `detmath` (fixtures/PORTABLE_MATH.md), so there each
/// value must agree within 4 rounding units of the row's largest coordinate (1.5 measured).
#[test]
fn analytic_and_userdata_surface_grids_match_the_windows_capture() {
    let row = |text: &'static str, row: usize| -> Vec<&'static str> {
        text.lines()
            .filter(|l| !l.starts_with('#'))
            .nth(row)
            .unwrap()
            .split('\t')
            .collect()
    };
    let mut wrong = Vec::new();
    let (mut exact, mut revolved) = (0usize, 0usize);
    for line in WINDOWS_CAPTURE.lines().filter(|l| l.starts_with("grid\t")) {
        let f: Vec<&str> = line.split('\t').collect();
        assert_eq!(f.len(), 7, "bad grid capture row");
        let (file, index) = f[1].split_once(':').unwrap();
        let index: usize = index.parse().unwrap();
        let (source, column) = match file {
            "frozen" => (
                row(
                    include_str!("fixtures/surface_records_frozen_linux.txt"),
                    index,
                ),
                1,
            ),
            "more" => (
                row(
                    include_str!("fixtures/surface_records_more_linux.txt"),
                    index,
                ),
                2,
            ),
            other => panic!("unknown source {other}"),
        };
        let label = f[2];
        assert_eq!(source[0], label, "{}: label", f[1]);
        let rec = decode_hex(source[column]);
        let (us, vs) = (decode_f64_le(f[3]), decode_f64_le(f[4]));
        let (want_pts, want_nrm) = (decode_f64_le(f[5]), decode_f64_le(f[6]));
        assert_eq!((us.len(), vs.len()), (6, 5), "{label}: grid size");
        assert_eq!((want_pts.len(), want_nrm.len()), (90, 90), "{label}");
        let (mut pts, mut nrm) = (vec![-9.0f64; 96], vec![-9.0f64; 96]);
        let rc = unsafe {
            narwhal_pure_core_surface_grid(
                rec.as_ptr(),
                rec.len(),
                us.as_ptr(),
                us.len(),
                vs.as_ptr(),
                vs.len(),
                pts.as_mut_ptr(),
                nrm.as_mut_ptr(),
                pts.len(),
            )
        };
        let uses_sin_cos =
            !(label.starts_with("ext-") || matches!(label, "plane" | "ud-plane" | "ud-nurbs"));
        if uses_sin_cos {
            revolved += 1;
        } else {
            exact += 1;
        }
        if rc != 0 {
            wrong.push(format!("{} {label}: status {rc}", f[1]));
            continue;
        }
        for (what, got, want) in [
            ("points", &pts[..90], &want_pts),
            ("normals", &nrm[..90], &want_nrm),
        ] {
            let (gap, differ, scale) = compare(got, want);
            let agrees = if uses_sin_cos {
                gap <= 4.0 * f64::EPSILON * scale
            } else {
                differ == 0
            };
            if !agrees || !got.iter().all(|v| v.is_finite()) {
                wrong.push(format!(
                    "{} {label} {what}: {differ} values differ, by up to {gap:e}",
                    f[1]
                ));
            }
        }
        assert!(pts[90..].iter().chain(&nrm[90..]).all(|&v| v == -9.0));
    }
    assert!(wrong.is_empty(), "{} differ: {wrong:#?}", wrong.len());
    assert_eq!((exact, revolved), (8, 13));
}

/// A flat surface over uneven knots 0, 1, 2.5, 3, 4, worked out by hand. It is straight along u,
/// so it needs one segment: just the domain ends when its knots are hidden. Where the object
/// shows its knots, each interior knot has a line, and the four spans share four segments by
/// width: 1, 1.5, 0.5 and 1. The 1.5 rounds to two, so that span is also split at 1.75.
#[test]
fn a_flat_surface_has_a_line_on_each_visible_interior_knot() {
    let rec = windows_record("flat-knots");
    for (visible, want) in [
        (1u8, &[0.0, 1.0, 1.75, 2.5, 3.0, 4.0][..]),
        (0, &[0.0, 4.0][..]),
    ] {
        let mut out = [-9.0f64; 16];
        let mut count = 0usize;
        let rc = unsafe {
            narwhal_pure_core_surface_display_params(
                rec.as_ptr(),
                rec.len(),
                0,
                0.01,
                visible,
                out.as_mut_ptr(),
                out.len(),
                &mut count,
            )
        };
        assert_eq!((rc, &out[..count]), (0, want), "knots visible {visible}");
    }
}

/// A bare extrusion of a 2-D arc is a record Rust does not read: both exports say so (status 1)
/// and write nothing, so the display draws no guessed grid.
#[test]
fn an_extrusion_of_a_2d_arc_is_refused_as_unread() {
    let rec = windows_record("extrusion-of-2d-arc");
    let mut out = [-9.0f64; 64];
    let mut count = 7usize;
    for direction in 0..2 {
        let rc = unsafe {
            narwhal_pure_core_surface_display_params(
                rec.as_ptr(),
                rec.len(),
                direction,
                0.01,
                0,
                out.as_mut_ptr(),
                out.len(),
                &mut count,
            )
        };
        assert_eq!((rc, count), (1, 7), "direction {direction}");
    }
    let params = [0.25f64, 0.5];
    let mut nrm = [-9.0f64; 64];
    let rc = unsafe {
        narwhal_pure_core_surface_grid(
            rec.as_ptr(),
            rec.len(),
            params.as_ptr(),
            2,
            params.as_ptr(),
            2,
            out.as_mut_ptr(),
            nrm.as_mut_ptr(),
            64,
        )
    };
    assert_eq!(rc, 1);
    assert!(out.iter().chain(&nrm).all(|&v| v == -9.0));
}
