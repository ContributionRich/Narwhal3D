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

#[test]
fn analytic_and_userdata_surface_grids_match_frozen_captures() {
    // Rows from the already-frozen surface record fixtures evaluated on a 6x5 grid covering
    // domain endpoints (including sphere poles and cone apices). Captured twice, byte-identical,
    // against rhino3dm 8.35.0 on Windows MSVC; the non-transcendental cases (PlaneSurface,
    // NURBS with user data, and linear/polyline/NURBS Extrusions) are also bit-identical across
    // libm implementations.
    let frozen_rows: Vec<&str> = include_str!("fixtures/surface_records_frozen_linux.txt")
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .collect();
    let more_rows: Vec<&str> = include_str!("fixtures/surface_records_more_linux.txt")
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .collect();

    type Row = (
        bool,
        usize,
        &'static str,
        (u64, u64),
        (u64, u64),
        &'static str,
        &'static str,
        bool,
    );
    // (from_more, row_idx, label, u_dom_bits, v_dom_bits, pts_sha, nrm_sha, libm_independent)
    let cases: &[Row] = &[
        (
            false,
            0,
            "brep-cyl",
            (0x0000_0000_0000_0000, 0x4029_21fb_5444_2d18),
            (0x0000_0000_0000_0000, 0x4014_0000_0000_0000),
            "1eea9c086d5c22b55745dee82a3349db568550381072a20837ef90ce05f91eed",
            "672e757a18df7c26fd78b3aea8a2d1e2ffdfce751f9858a4396d9c40116e8e31",
            false,
        ),
        (
            false,
            1,
            "brep-sphere",
            (0x0000_0000_0000_0000, 0x4032_d97c_7f33_21d2),
            (0xc012_d97c_7f33_21d2, 0x4012_d97c_7f33_21d2),
            "87b397788fe7eb4de19648436fd1d991ec0c8e0806b58dead180c79cd3dbf9c3",
            "13406d9b7793bc81835e5a00d9c1b064fda63663093b2ffd7ef8ccdaa2a15e31",
            false,
        ),
        (
            false,
            26,
            "torus",
            (0x0000_0000_0000_0000, 0x4019_21fb_5444_2d18),
            (0x0000_0000_0000_0000, 0x405c_9dd3_1c8d_e110),
            "30e47fd03a6356d160fec85f3faca9fef88002cc27bcb185997c2f2a6ba8f6a9",
            "503e9ed51a8fc28daacb5d13de6fdc2f87891ee0e5a9e4c297ad8c5de9088fc9",
            false,
        ),
        (
            false,
            36,
            "rev-line",
            (0x0000_0000_0000_0000, 0x4019_21fb_5444_2d18),
            (0xbf31_f84d_b609_4702, 0x3faf_b8bc_e2c4_1114),
            "9a339dce47c103147ed40d831f781f8e4a2f93f62e005c7fd9498310592e436d",
            "f365d1fdcab98b867ba48b0d8716a9a3179e10b835515245383a223af0e13c59",
            false,
        ),
        (
            false,
            37,
            "rev-line-T",
            (0xbf31_f84d_b609_4702, 0x3faf_b8bc_e2c4_1114),
            (0x0000_0000_0000_0000, 0x4019_21fb_5444_2d18),
            "9ad7d1d909106473a364ac4bf8198e216ba1fb9966a6e73bfc0725c95ea48064",
            "77061b6f6b4ca6fda968f0695f4ace4e347a8b68a6262e2397e4958cb7b4ad7c",
            false,
        ),
        (
            false,
            38,
            "rev-line_on_axis",
            (0x0000_0000_0000_0000, 0x4019_21fb_5444_2d18),
            (0x0000_0000_0000_0000, 0x4031_c9d2_8d95_3178),
            "3ebbcf3dd68cec07504cc8147e9b561b06ea6a5a1f9be07780be3057c21db309",
            "75f4d10a4c6885cf3b34fe15133581c7d53f80dbbaec1916710eca97dde948fe",
            false,
        ),
        (
            false,
            40,
            "rev-arc",
            (0x0000_0000_0000_0000, 0x3fd4_907a_596c_c4f5),
            (0x0000_0000_0000_0000, 0x4022_65eb_a290_8868),
            "c870370b4bf479802dc49fb1fbb10d6f4baf8b7fcd7794b1e1ce8bd467b323de",
            "24836672c24c6d15a9d71306eabe5d37f439549b74569275771a3f5cdc419561",
            false,
        ),
        (
            false,
            43,
            "rev-nurbs",
            (0x3f2d_2df8_3828_6918, 0x4050_991d_507b_3325),
            (0xc048_8082_9e1d_d5da, 0xc048_5f8f_3e96_c0e0),
            "649312febc0d42b1e67166c804d40aafa0c2922bc34974dadeab744575c23240",
            "6e8aead200f56a840ac9403819b3c4997ff9aace01d651a3eabb329cfa9cfef7",
            false,
        ),
        (
            false,
            45,
            "rev-rational",
            (0xbfed_53cf_740e_ae40, 0xbfdb_46a8_5836_1e9e),
            (0x0000_0000_0000_0000, 0x4019_21fb_5444_2d18),
            "e084a34f724b8d93583cd43e43a34451c82390e5308b354b785e13948edb042c",
            "217e545322aa45fd35cd24678055ed450aa3dc3b269a63877dc502a148931f15",
            false,
        ),
        (
            false,
            214,
            "plane",
            (0x3f17_4511_f227_c3f0, 0x3fed_9b05_07d5_f1c1),
            (0x0000_0000_0000_0000, 0x4046_f3de_2658_39e2),
            "c658e9fa415400b657e8728868b7b4c855fe3d91d4d70994b0e400b42fa5a49e",
            "4f5362fb16d5edbb860ee457032472f054cbe70f916a2deb3cd9bfb4b24e59c0",
            true,
        ),
        (
            true,
            0,
            "ud-cyl",
            (0x0000_0000_0000_0000, 0x4048_341e_54fa_e4b8),
            (0x0000_0000_0000_0000, 0x400f_f26a_3ead_9ece),
            "eba85f7b94fce6bd66c578a06cccd31a0af07eeb8320a435840a3b7e442428ab",
            "a893138145e81a2d3523f3b5fd2b34c1c08259fe3636e1c1eae11558a6ce16aa",
            false,
        ),
        (
            true,
            1,
            "ud-sphere",
            (0x0000_0000_0000_0000, 0x4045_0a2d_cd3a_8d0f),
            (0xc025_0a2d_cd3a_8d0f, 0x4025_0a2d_cd3a_8d0f),
            "fbd4c80fac22a678323ef7cf9f98a1209dc0135244fde91744f10dd38a43fb7b",
            "9e877b9ee45c05d63941d5581b398862fdeae8b0151ae208117ebd29fe1aaa11",
            false,
        ),
        (
            true,
            2,
            "ud-plane",
            (0xbfcf_c263_6b18_2c00, 0x400f_9a77_fb15_43e0),
            (0xc003_a9f3_4b6a_8a0b, 0x4006_8aed_de6e_2b38),
            "870608a01c387c1bfe785ca18bc823f8e8b33ac99f18c279c47816d4a4105aaf",
            "0a9650c4565e2073d49d2a2c7dfbe8d7a37b368ddf095e1c337ba5901b3fdd22",
            true,
        ),
        (
            true,
            34,
            "ud-nurbs",
            (0x0000_0000_0000_0000, 0x3ff0_0000_0000_0000),
            (0x0000_0000_0000_0000, 0x3ff0_0000_0000_0000),
            "3531010ad787827a910890bad56bef9cc9c91785f9c1a95883e8c1146011bf04",
            "99ddeff3537c1f9982c61395d2e9e50bb04e818b5b9fec34eba4643342948e59",
            true,
        ),
        (
            true,
            38,
            "poly-open",
            (0x0000_0000_0000_0000, 0x4019_21fb_5444_2d18),
            (0x3ffd_e31d_a518_8e50, 0x4021_a140_dc4c_095e),
            "f0ced97ae6474edee1764ae64741aacab5d1939eda08b09742885a790522a93e",
            "a8e167eee49c359c687df4ff0a2bfd01d22ed0713c2c1a73cb8aa43b6ad7387a",
            false,
        ),
        (
            true,
            59,
            "poly-closed",
            (0x0000_0000_0000_0000, 0x4019_21fb_5444_2d18),
            (0x0000_0000_0000_0000, 0x4034_27c4_ff0e_20ce),
            "6a2982c5f5a1d4576dacc7de4ccac901a634cb1e360576f3bdea20b495b4aeca",
            "3f1041645afd750a6e69c598a2e1444d45c37781920c1d17a8609869a64ef54a",
            false,
        ),
        (
            true,
            105,
            "ext-circle",
            (0x0000_0000_0000_0000, 0x4019_21fb_5444_2d18),
            (0x0000_0000_0000_0000, 0x4027_2746_1e95_62dc),
            "03cdc9a150130d6b82c017558c55ab3043d256ee7998846b16df1892eff46e47",
            "dd90fb17ee2e09a434af042e5a1732b09accdb29277d4c20b89cc48832ca81d6",
            true,
        ),
        (
            true,
            110,
            "ext-rect",
            (0x0000_0000_0000_0000, 0x4010_0000_0000_0000),
            (0x0000_0000_0000_0000, 0x4022_3487_5d39_2bb4),
            "429953c965d86263c5409e1bc182c73589911ccbee1fc6b0f9fa47e9c717f8dc",
            "f4fa9b5f1185561e5cb3b781117c2071f8be9dbdbdfdcc5798ac7565984fd5e0",
            true,
        ),
        (
            true,
            115,
            "ext-line",
            (0x0000_0000_0000_0000, 0x4022_cd5b_8aa2_489b),
            (0x0000_0000_0000_0000, 0x4004_2953_e8c7_d883),
            "7b76cf992dd37e2651f84d274f83a40efba03f88f092bff5fad05da9eae7b364",
            "8255dd50cfc6fccbcaacbad30f2fd781f88c39f9cbe1c6931f4e005619e8506a",
            true,
        ),
        (
            true,
            120,
            "ext-polyline",
            (0x0000_0000_0000_0000, 0x4000_0000_0000_0000),
            (0x0000_0000_0000_0000, 0x4017_db6e_1815_7c74),
            "0918416eb4c815141ee7aec8e36c867f94d59ecf9ac7e22b0cbdc82e08b70852",
            "19bb8f7d2c855b42d8801bf4081892ab51f4d03def5c1c9f72dfc61a886138bb",
            true,
        ),
        (
            true,
            125,
            "ext-wave",
            (0x0000_0000_0000_0000, 0x3ff0_0000_0000_0000),
            (0x0000_0000_0000_0000, 0x4004_fc44_046b_397f),
            "7d1b6c61557768e9ba772299460c02ae20177466b02a6a26f9c8ec12124129f8",
            "81c584e717670e30b0126a8ffd039ac8739f5bf53cf052277a605a76ba6c2af7",
            true,
        ),
    ];

    for &(from_more, row_idx, label, (u0b, u1b), (v0b, v1b), exp_pts, exp_nrm, libm_indep) in cases
    {
        let fields: Vec<&str> = if from_more {
            more_rows[row_idx].split('\t').collect()
        } else {
            frozen_rows[row_idx].split('\t').collect()
        };
        assert_eq!(fields[0], label, "fixture row {row_idx} label mismatch");
        let rec = decode_hex(fields[if from_more { 2 } else { 1 }]);
        let (u0, u1) = (f64::from_bits(u0b), f64::from_bits(u1b));
        let (v0, v1) = (f64::from_bits(v0b), f64::from_bits(v1b));
        let us: Vec<f64> = (0..=5).map(|i| u0 + (u1 - u0) * i as f64 / 5.0).collect();
        let vs: Vec<f64> = (0..=4).map(|j| v0 + (v1 - v0) * j as f64 / 4.0).collect();
        let nvals = us.len() * vs.len() * 3;
        let mut pts = vec![-9.0f64; nvals + 6];
        let mut nrm = vec![-9.0f64; nvals + 6];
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
        assert_eq!(rc, 0, "{label}: expected status 0");
        assert!(
            pts[..nvals].iter().all(|v| v.is_finite()),
            "{label}: non-finite point"
        );
        assert!(
            nrm[..nvals].iter().all(|v| v.is_finite()),
            "{label}: non-finite normal"
        );
        for chunk in nrm[..nvals].chunks_exact(3) {
            let len = (chunk[0] * chunk[0] + chunk[1] * chunk[1] + chunk[2] * chunk[2]).sqrt();
            assert!(
                (len - 1.0).abs() < 1e-12,
                "{label}: expected unit normal (incl. poles/apex), got len={len}"
            );
        }
        assert!(
            pts[nvals..].iter().all(|&v| v == -9.0),
            "{label}: overwrote pts sentinel"
        );
        assert!(
            nrm[nvals..].iter().all(|&v| v == -9.0),
            "{label}: overwrote nrm sentinel"
        );
        if libm_indep || cfg!(all(target_os = "windows", target_env = "msvc")) {
            let pb = f64_slice_le_bytes(&pts[..nvals]);
            let nb = f64_slice_le_bytes(&nrm[..nvals]);
            assert_eq!(sha256_hex(&pb), exp_pts, "{label}: points digest");
            assert_eq!(sha256_hex(&nb), exp_nrm, "{label}: normals digest");
        }
    }
}
