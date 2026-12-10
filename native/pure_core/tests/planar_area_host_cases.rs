//! Planar curve area/centroid C ABI witness replay and malformed-call safety tests.
//!
//! Covers the frozen Linux x86_64 openNURBS `Encode()` curve witnesses
//! (periodic, clamped, rational, circle, polygon, PolylineCurve, PolyCurve,
//! open/non-region) and all 9 malformed C ABI refusal checks migrated from
//! `spike/test_planar_area.py`.

use narwhal_pure_core::planar_area::narwhal_pure_core_planar_area_centroid;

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
fn frozen_planar_area_witnesses_match_linux_capture() {
    let text = include_str!("fixtures/planar_area_witnesses.txt");
    let mut rows = 0usize;
    let mut ok_rows = 0usize;
    let mut no_region_rows = 0usize;
    let mut aggregate_bits = Vec::new();

    for line in text.lines().filter(|l| !l.starts_with('#')) {
        let f: Vec<&str> = line.split('\t').collect();
        assert_eq!(f.len(), 5, "bad planar_area_witnesses row");
        let idx: usize = f[0].parse().unwrap();
        let shape = decode_hex(f[1]);
        let rec = decode_hex(f[2]);
        let expected_rc: i32 = f[3].parse().unwrap();
        let shape_ptr = if shape.is_empty() {
            std::ptr::null()
        } else {
            shape.as_ptr()
        };

        let mut out = [-9.0f64; 16];
        let rc = unsafe {
            narwhal_pure_core_planar_area_centroid(
                shape_ptr,
                shape.len(),
                rec.as_ptr(),
                rec.len(),
                out.as_mut_ptr(),
            )
        };
        assert_eq!(rc, expected_rc, "planar_area row {idx}: status mismatch");

        if expected_rc == 0 {
            ok_rows += 1;
            let expected_bits: Vec<u64> = f[4]
                .split(',')
                .map(|s| u64::from_str_radix(s, 16).unwrap())
                .collect();
            assert_eq!(expected_bits.len(), 8);
            let got_bits: Vec<u64> = out[..8].iter().map(|v| v.to_bits()).collect();
            assert_eq!(
                got_bits, expected_bits,
                "planar_area row {idx}: output bits"
            );
            assert!(out[8..].iter().all(|&v| v == -9.0));
            for &b in &got_bits {
                aggregate_bits.extend_from_slice(&b.to_le_bytes());
            }
        } else {
            if expected_rc == 3 {
                no_region_rows += 1;
            }
            assert!(
                out.iter().all(|&v| v == -9.0),
                "planar_area row {idx}: refusal wrote out"
            );
        }
        rows += 1;
    }

    assert_eq!(rows, 12);
    assert_eq!(ok_rows, 9);
    assert_eq!(no_region_rows, 1);
    assert_eq!(
        sha256_hex(&aggregate_bits),
        "6ebb1c8fba48c260fbfcbfc35e931b628c414064f2503ad8ee5dce91f58c553b"
    );
}

#[test]
fn malformed_planar_area_calls_refuse_without_writing() {
    let first_line = include_str!("fixtures/planar_area_witnesses.txt")
        .lines()
        .find(|l| !l.starts_with('#'))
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
    let mut out = [-9.0f64; 16];
    let odd_out = unsafe { out.as_mut_ptr().cast::<u8>().add(1).cast::<f64>() };

    let cases: [(&str, i32, i32); 9] = [
        ("not a record", 1, unsafe {
            narwhal_pure_core_planar_area_centroid(
                std::ptr::null(),
                0,
                b"not a record".as_ptr(),
                12,
                out.as_mut_ptr(),
            )
        }),
        ("a shape that is not a record", 1, unsafe {
            narwhal_pure_core_planar_area_centroid(
                b"not a record".as_ptr(),
                12,
                rec.as_ptr(),
                rec.len(),
                out.as_mut_ptr(),
            )
        }),
        ("a null shape with a length", -1, unsafe {
            narwhal_pure_core_planar_area_centroid(
                std::ptr::null(),
                8,
                rec.as_ptr(),
                rec.len(),
                out.as_mut_ptr(),
            )
        }),
        ("result over the shape", -1, unsafe {
            narwhal_pure_core_planar_area_centroid(
                out.as_ptr().cast::<u8>(),
                64,
                rec.as_ptr(),
                rec.len(),
                out.as_mut_ptr(),
            )
        }),
        ("truncated record", 1, unsafe {
            narwhal_pure_core_planar_area_centroid(
                std::ptr::null(),
                0,
                rec.as_ptr(),
                rec.len() - 1,
                out.as_mut_ptr(),
            )
        }),
        ("null record", -1, unsafe {
            narwhal_pure_core_planar_area_centroid(
                std::ptr::null(),
                0,
                std::ptr::null(),
                rec.len(),
                out.as_mut_ptr(),
            )
        }),
        ("null result", -1, unsafe {
            narwhal_pure_core_planar_area_centroid(
                std::ptr::null(),
                0,
                rec.as_ptr(),
                rec.len(),
                std::ptr::null_mut(),
            )
        }),
        ("misaligned result", -1, unsafe {
            narwhal_pure_core_planar_area_centroid(
                std::ptr::null(),
                0,
                rec.as_ptr(),
                rec.len(),
                odd_out,
            )
        }),
        ("result over the record", -1, unsafe {
            narwhal_pure_core_planar_area_centroid(
                std::ptr::null(),
                0,
                rec_aligned.as_ptr().cast::<u8>(),
                rec.len(),
                rec_aligned.as_mut_ptr(),
            )
        }),
    ];

    for (label, expected, got) in cases {
        assert_eq!(got, expected, "malformed planar_area case {label}");
    }
    assert!(out.iter().all(|&v| v == -9.0));

    let good = unsafe {
        narwhal_pure_core_planar_area_centroid(
            std::ptr::null(),
            0,
            rec.as_ptr(),
            rec.len(),
            out.as_mut_ptr(),
        )
    };
    assert_eq!(good, 0);
    assert!(out[..8].iter().all(|&v| v != -9.0));
    assert!(out[8..].iter().all(|&v| v == -9.0));
}
