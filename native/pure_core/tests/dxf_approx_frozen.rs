//! The retired Python DXF approximation (`export_commands._python_approx_points`), frozen.
//!
//! Each row of `fixtures/dxf_approx_frozen_linux.txt` is a curve's `Encode()` record, a
//! tolerance and an interval, and the retired route's answer on rhino3dm 8.35.0 Linux x86_64:
//! the point count and the SHA-256 of the points as little-endian doubles, or status 2 where
//! the route raised OverflowError. The curves are the old runtime witnesses, the old parity
//! suite's 120 random NURBS curves, and the curves it never covered because Rust declined
//! them: tilted ArcCurves (arcs and circles; odd, reversed, trimmed and sub-interval domains;
//! radii from 1e-6 to 1e8; arc segments of a polycurve; arcs read back from a .3dm), curves
//! carrying a user string, and zero-length LineCurves. Captured twice, byte-identical.

mod portable;

use narwhal_pure_core::dxf_approx::narwhal_pure_core_dxf_approx_points;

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

fn f64_hex(s: &str) -> f64 {
    f64::from_bits(u64::from_str_radix(s, 16).unwrap())
}

/// Status, points.
fn approx(record: &[u8], tol: f64, t0: f64, t1: f64) -> (i32, Vec<f64>) {
    let mut cap = 1usize << 12;
    loop {
        let mut out = vec![0.0f64; 3 * cap];
        let mut count = 0usize;
        let code = unsafe {
            narwhal_pure_core_dxf_approx_points(
                record.as_ptr(),
                record.len(),
                tol,
                t0,
                t1,
                out.as_mut_ptr(),
                cap,
                &mut count,
            )
        };
        if code == 4 {
            cap = count;
            continue;
        }
        out.truncate(if code == 0 { 3 * count } else { 0 });
        return (code, out);
    }
}

#[test]
fn frozen_python_route_answers_match_bit_for_bit() {
    // The original capture plus the portable-math overrides (fixtures/PORTABLE_MATH.md).
    let text = portable::apply_keyed(
        include_str!("fixtures/dxf_approx_frozen_linux.txt"),
        include_str!("fixtures/dxf_approx_frozen_linux.portable"),
        '\t',
        1,
    );
    let (mut rows, mut arcs, mut lines, mut user_data, mut refused) = (0, 0, 0, 0, 0);
    let mut wrong = Vec::new();
    for line in text.into_iter().filter(|l| !l.starts_with('#')) {
        let f: Vec<&str> = line.split('\t').collect();
        assert_eq!(f.len(), 9, "{line}");
        let record = decode_hex(f[2]);
        let (tol, t0, t1) = (f64_hex(f[3]), f64_hex(f[4]), f64_hex(f[5]));
        let status: i32 = f[6].parse().unwrap();
        let count: usize = f[7].parse().unwrap();
        let (code, points) = approx(&record, tol, t0, t1);
        let bytes: Vec<u8> = points.iter().flat_map(|v| v.to_le_bytes()).collect();
        let ok = code == status
            && points.len() == 3 * count
            && (status != 0 || sha256_hex(&bytes) == f[8]);
        if !ok {
            wrong.push(format!(
                "{} {} (status {code}, {} points)",
                f[0],
                f[1],
                points.len() / 3
            ));
        }
        rows += 1;
        arcs += f[1].starts_with("arc") as usize;
        lines += f[1].starts_with("line") as usize;
        user_data += (f[1] == "user-data") as usize;
        refused += (status != 0) as usize;
    }
    assert!(wrong.is_empty(), "rows differ: {wrong:?}");
    assert_eq!((rows, arcs, lines, user_data, refused), (536, 400, 6, 4, 1));
}
