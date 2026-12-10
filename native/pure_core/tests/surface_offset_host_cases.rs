//! Surface offset C ABI witness replay and malformed-call safety tests.
//!
//! Covers the frozen Linux x86_64 openNURBS `Encode()` surface witness records
//! (within-tolerance, approximate, folded, room-only-writes-length, refusal)
//! and all 14 malformed C ABI refusal checks migrated from
//! `spike/test_surface_offset.py` and `spike/test_pure_core_surface_offset_gate.py`.

use narwhal_pure_core::surface_offset::narwhal_pure_core_surface_offset;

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

#[test]
fn frozen_surface_offset_witnesses_match_linux_capture() {
    let text = include_str!("fixtures/surface_offset_witnesses.txt");
    let mut rows = 0usize;
    let mut ok_rows = 0usize;
    let mut approx_rows = 0usize;
    let mut folded_rows = 0usize;
    let mut room_rows = 0usize;
    let mut aggregate_bits = Vec::new();

    for line in text.lines().filter(|l| !l.starts_with('#')) {
        let f: Vec<&str> = line.split('\t').collect();
        assert_eq!(f.len(), 10, "bad surface_offset_witnesses row");
        let idx: usize = f[0].parse().unwrap();
        let rec = decode_hex(f[1]);
        let distance = f64::from_bits(u64::from_str_radix(f[2], 16).unwrap());
        let tolerance = f64::from_bits(u64::from_str_radix(f[3], 16).unwrap());
        let max_refine: u32 = f[4].parse().unwrap();
        let cap: usize = f[5].parse().unwrap();
        let expected_rc: i32 = f[6].parse().unwrap();
        let expected_len: u64 = f[7].parse().unwrap();
        let expected_dev_bits = u64::from_str_radix(f[8], 16).unwrap();

        let mut out = vec![0xA5u8; cap.max(1)];
        let mut out_len = 7u64;
        let mut out_dev = -9.0f64;

        let rc = unsafe {
            narwhal_pure_core_surface_offset(
                rec.as_ptr(),
                rec.len(),
                distance,
                tolerance,
                max_refine,
                out.as_mut_ptr(),
                cap,
                &mut out_len,
                &mut out_dev,
            )
        };
        assert_eq!(rc, expected_rc, "witness row {idx}: status mismatch");

        match expected_rc {
            0 | 5 => {
                if expected_rc == 0 {
                    ok_rows += 1;
                } else {
                    approx_rows += 1;
                }
                assert_eq!(out_len, expected_len, "row {idx}: output length");
                assert_eq!(out_dev.to_bits(), expected_dev_bits, "row {idx}: deviation");
                let written = &out[..expected_len as usize];
                assert_eq!(sha256_hex(written), f[9], "row {idx}: output surface bytes");
                assert!(out[expected_len as usize..].iter().all(|&b| b == 0xA5));
                if expected_rc == 0 {
                    aggregate_bits.extend_from_slice(written);
                    aggregate_bits.extend_from_slice(&out_dev.to_bits().to_le_bytes());
                }
            }
            4 => {
                room_rows += 1;
                assert_eq!(out_len, expected_len, "row {idx}: room length");
                assert_eq!(out_dev, -9.0, "row {idx}: room must not write deviation");
                assert!(
                    out.iter().all(|&b| b == 0xA5),
                    "row {idx}: room must not write buffer"
                );
            }
            _ => {
                if expected_rc == 3 {
                    folded_rows += 1;
                }
                assert_eq!(out_len, 7, "row {idx}: refusal wrote length");
                assert_eq!(out_dev, -9.0, "row {idx}: refusal wrote deviation");
                assert!(
                    out.iter().all(|&b| b == 0xA5),
                    "row {idx}: refusal wrote buffer"
                );
            }
        }
        rows += 1;
    }

    assert_eq!(rows, 9);
    assert_eq!(ok_rows, 2);
    assert_eq!(approx_rows, 1);
    assert_eq!(folded_rows, 1);
    assert_eq!(room_rows, 1);
    assert_eq!(
        sha256_hex(&aggregate_bits),
        "6205d0311b01f7a5934e798d06f7d62426ccba18dcaf472c6d26820f785b52e3"
    );
}

#[test]
fn malformed_surface_offset_calls_refuse_without_writing() {
    let second_line = include_str!("fixtures/surface_offset_witnesses.txt")
        .lines()
        .filter(|l| !l.starts_with('#'))
        .nth(1)
        .unwrap();
    let rec = decode_hex(second_line.split('\t').nth(1).unwrap());
    let mut out = vec![0xA5u8; 65536];
    let mut length = 7u64;
    let mut dev = -9.0f64;
    let mut shared = vec![0.0f64; 8192];
    unsafe {
        std::ptr::copy_nonoverlapping(rec.as_ptr(), shared.as_mut_ptr().cast::<u8>(), rec.len());
    }
    let odd_len = unsafe { shared.as_mut_ptr().cast::<u8>().add(1).cast::<u64>() };
    let overlap_len = unsafe { out.as_mut_ptr().add(64).cast::<u64>() };

    let cases: [(&str, i32, i32); 14] = [
        ("zero distance", -2, unsafe {
            narwhal_pure_core_surface_offset(
                rec.as_ptr(),
                rec.len(),
                0.0,
                0.01,
                6,
                out.as_mut_ptr(),
                out.len(),
                &mut length,
                &mut dev,
            )
        }),
        ("infinite distance", -2, unsafe {
            narwhal_pure_core_surface_offset(
                rec.as_ptr(),
                rec.len(),
                f64::INFINITY,
                0.01,
                6,
                out.as_mut_ptr(),
                out.len(),
                &mut length,
                &mut dev,
            )
        }),
        ("NaN tolerance", -2, unsafe {
            narwhal_pure_core_surface_offset(
                rec.as_ptr(),
                rec.len(),
                0.3,
                f64::NAN,
                6,
                out.as_mut_ptr(),
                out.len(),
                &mut length,
                &mut dev,
            )
        }),
        ("eleven rounds", -2, unsafe {
            narwhal_pure_core_surface_offset(
                rec.as_ptr(),
                rec.len(),
                0.3,
                0.01,
                11,
                out.as_mut_ptr(),
                out.len(),
                &mut length,
                &mut dev,
            )
        }),
        ("not a record", 1, unsafe {
            narwhal_pure_core_surface_offset(
                b"not a record".as_ptr(),
                12,
                0.3,
                0.01,
                6,
                out.as_mut_ptr(),
                out.len(),
                &mut length,
                &mut dev,
            )
        }),
        ("truncated record", 1, unsafe {
            narwhal_pure_core_surface_offset(
                rec.as_ptr(),
                rec.len() - 1,
                0.3,
                0.01,
                6,
                out.as_mut_ptr(),
                out.len(),
                &mut length,
                &mut dev,
            )
        }),
        ("empty record", 1, unsafe {
            narwhal_pure_core_surface_offset(
                std::ptr::null(),
                0,
                0.3,
                0.01,
                6,
                out.as_mut_ptr(),
                out.len(),
                &mut length,
                &mut dev,
            )
        }),
        ("null record", -1, unsafe {
            narwhal_pure_core_surface_offset(
                std::ptr::null(),
                rec.len(),
                0.3,
                0.01,
                6,
                out.as_mut_ptr(),
                out.len(),
                &mut length,
                &mut dev,
            )
        }),
        ("null output", -1, unsafe {
            narwhal_pure_core_surface_offset(
                rec.as_ptr(),
                rec.len(),
                0.3,
                0.01,
                6,
                std::ptr::null_mut(),
                out.len(),
                &mut length,
                &mut dev,
            )
        }),
        ("null length", -1, unsafe {
            narwhal_pure_core_surface_offset(
                rec.as_ptr(),
                rec.len(),
                0.3,
                0.01,
                6,
                out.as_mut_ptr(),
                out.len(),
                std::ptr::null_mut(),
                &mut dev,
            )
        }),
        ("null deviation", -1, unsafe {
            narwhal_pure_core_surface_offset(
                rec.as_ptr(),
                rec.len(),
                0.3,
                0.01,
                6,
                out.as_mut_ptr(),
                out.len(),
                &mut length,
                std::ptr::null_mut(),
            )
        }),
        ("misaligned length", -1, unsafe {
            narwhal_pure_core_surface_offset(
                rec.as_ptr(),
                rec.len(),
                0.3,
                0.01,
                6,
                out.as_mut_ptr(),
                out.len(),
                odd_len,
                &mut dev,
            )
        }),
        ("output overlapping the record", -1, unsafe {
            narwhal_pure_core_surface_offset(
                shared.as_ptr().cast::<u8>(),
                rec.len(),
                0.3,
                0.01,
                6,
                shared.as_mut_ptr().cast::<u8>(),
                4096,
                &mut length,
                &mut dev,
            )
        }),
        ("length inside the output", -1, unsafe {
            narwhal_pure_core_surface_offset(
                rec.as_ptr(),
                rec.len(),
                0.3,
                0.01,
                6,
                out.as_mut_ptr(),
                out.len(),
                overlap_len,
                &mut dev,
            )
        }),
    ];

    for (label, expected, got) in cases {
        assert_eq!(got, expected, "malformed case {label}");
    }
    assert!(out.iter().all(|&b| b == 0xA5));
    assert_eq!(length, 7);
    assert_eq!(dev, -9.0);
}
