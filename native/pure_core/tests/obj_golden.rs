//! Independent original CPython OBJ captures, frozen before retirement.
//! Only mesh export records o/v/f; no generated reference serializer.
use narwhal_pure_core::obj::narwhal_pure_core_obj_encode_into as encode;
fn numbers<T: std::str::FromStr>(s: &str) -> Vec<T>
where
    T::Err: std::fmt::Debug,
{
    if s.is_empty() {
        vec![]
    } else {
        s.split(',').map(|x| x.parse().unwrap()).collect()
    }
}
fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}
#[test]
fn original_python_bytes() {
    let rows: Vec<_> = include_str!("fixtures/obj_original22.txt")
        .lines()
        .collect();
    assert_eq!(rows.len(), 84);
    for (case, row) in rows.iter().enumerate() {
        let f: Vec<_> = row.split('|').collect();
        assert_eq!(f.len(), 8);
        let v: Vec<f64> = numbers(f[0]);
        let names = hex(f[1]);
        let nl: Vec<i64> = numbers(f[2]);
        let vc: Vec<i64> = numbers(f[3]);
        let fc: Vec<i64> = numbers(f[4]);
        let arity: Vec<i64> = numbers(f[5]);
        let idx: Vec<i32> = numbers(f[6]);
        let expected = hex(f[7]);
        let mut out = vec![
            0;
            13 + names.len()
                + 4 * nl.len()
                + 80 * (v.len() / 3)
                + ((v.len() / 3).max(1).to_string().len() + 2) * idx.len()
                + 3 * arity.len()
        ];
        let mut written = -1;
        let rc = unsafe {
            encode(
                v.as_ptr(),
                (v.len() / 3) as i64,
                names.as_ptr(),
                names.len() as i64,
                nl.as_ptr(),
                vc.as_ptr(),
                fc.as_ptr(),
                arity.as_ptr(),
                arity.len() as i64,
                idx.as_ptr(),
                idx.len() as i64,
                nl.len() as i64,
                out.as_mut_ptr(),
                out.len(),
                &mut written,
            )
        };
        assert_eq!(rc, 0, "case {case}");
        assert_eq!(written, expected.len() as i64);
        assert_eq!(&out[..written as usize], expected, "case {case}");
    }
}
#[test]
fn invalid_mesh_does_not_publish_output() {
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let v = [0., 0., bad, 1., 0., 0., 0., 1., 0.];
        let mut out = [0xa5; 1024];
        let mut written = -77;
        let rc = unsafe {
            encode(
                v.as_ptr(),
                3,
                b"x".as_ptr(),
                1,
                [1].as_ptr(),
                [3].as_ptr(),
                [1].as_ptr(),
                [3].as_ptr(),
                1,
                [0, 1, 2].as_ptr(),
                3,
                1,
                out.as_mut_ptr(),
                out.len(),
                &mut written,
            )
        };
        assert_eq!(rc, -2);
        assert_eq!(written, -77);
        assert_eq!(out, [0xa5; 1024]);
    }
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
    let mut buf = data.to_vec();
    buf.push(0x80);
    while buf.len() % 64 != 56 {
        buf.push(0);
    }
    buf.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in buf.chunks_exact(64) {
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

fn verify_fixture_pin(lf_bytes: &[u8]) -> Result<usize, String> {
    const EXPECTED_ROWS: usize = 84;
    const EXPECTED_LF_LEN: usize = 471_186;
    const EXPECTED_LF_SHA256: &str =
        "62fc0beea76b577fbb502078b8fa05cc971ae2bc180a6830b8dede87115ba5e0";

    if lf_bytes.len() != EXPECTED_LF_LEN {
        return Err(format!(
            "byte length mismatch: got {}, expected {EXPECTED_LF_LEN}",
            lf_bytes.len()
        ));
    }
    let digest = sha256_hex(lf_bytes);
    if digest != EXPECTED_LF_SHA256 {
        return Err(format!(
            "sha256 mismatch: got {digest}, expected {EXPECTED_LF_SHA256}"
        ));
    }
    let text = std::str::from_utf8(lf_bytes).map_err(|e| format!("utf8: {e}"))?;
    let rows: Vec<&str> = text.lines().collect();
    if rows.len() != EXPECTED_ROWS {
        return Err(format!(
            "row count mismatch: got {}, expected {EXPECTED_ROWS}",
            rows.len()
        ));
    }
    for (case, row) in rows.iter().enumerate() {
        let f: Vec<&str> = row.split('|').collect();
        if f.len() != 8 {
            return Err(format!("case {case}: expected 8 fields, got {}", f.len()));
        }
        if !f[1].len().is_multiple_of(2) || f[7].is_empty() || !f[7].len().is_multiple_of(2) {
            return Err(format!("case {case}: invalid hex payload length"));
        }
        let v: Vec<f64> = numbers(f[0]);
        let names = hex(f[1]);
        let nl: Vec<i64> = numbers(f[2]);
        let vc: Vec<i64> = numbers(f[3]);
        let fc: Vec<i64> = numbers(f[4]);
        let arity: Vec<i64> = numbers(f[5]);
        let idx: Vec<i32> = numbers(f[6]);
        let expected = hex(f[7]);
        if !v.len().is_multiple_of(3)
            || nl.len() != vc.len()
            || nl.len() != fc.len()
            || nl.iter().sum::<i64>() != names.len() as i64
            || vc.iter().sum::<i64>() != (v.len() / 3) as i64
            || fc.iter().sum::<i64>() != arity.len() as i64
            || arity.iter().sum::<i64>() != idx.len() as i64
            || !expected.starts_with(b"# Narwhal 3D\n")
        {
            return Err(format!("case {case}: schema invariant failed"));
        }
    }
    Ok(rows.len())
}

#[test]
fn test_22_obj_original22_fixture_pin_schema_and_tamper_detection() {
    let raw = include_bytes!("fixtures/obj_original22.txt");
    let lf_bytes: Vec<u8> = raw.iter().copied().filter(|&b| b != b'\r').collect();
    assert_eq!(verify_fixture_pin(&lf_bytes), Ok(84));

    // A truncated copy (dropping the final row) must fail calibration.
    let last_nl = lf_bytes[..lf_bytes.len() - 1]
        .iter()
        .rposition(|&b| b == b'\n')
        .expect("multiple rows");
    let truncated = &lf_bytes[..=last_nl];
    assert!(verify_fixture_pin(truncated).is_err());

    // A single-byte edited copy of the same length must fail SHA-256 calibration.
    let mut edited = lf_bytes.clone();
    edited[0] ^= 0x01;
    assert!(verify_fixture_pin(&edited).is_err());
}
