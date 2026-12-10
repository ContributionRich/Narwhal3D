//! Independent original Python inputs, IEEE areas and exact ordered/partial triples.
use narwhal_pure_core::earclip::{
    narwhal_pure_core_ear_clip_display as clip, narwhal_pure_core_earclip_signed_area_v1 as area,
};
fn values(s: &str) -> Vec<f64> {
    if s.is_empty() {
        vec![]
    } else {
        s.split(',')
            .map(|v| f64::from_bits(u64::from_str_radix(v, 16).unwrap()))
            .collect()
    }
}
fn indices(s: &str) -> Vec<u64> {
    if s.is_empty() {
        vec![]
    } else {
        s.split(',').map(|v| v.parse().unwrap()).collect()
    }
}
#[test]
fn original_108_loops_exact_order_partial_and_area_bits() {
    let rows: Vec<_> = include_str!("fixtures/earclip24_original.txt")
        .lines()
        .collect();
    assert_eq!(rows.len(), 108);
    let mut partial = 0;
    for row in rows {
        let f: Vec<_> = row.split('|').collect();
        assert_eq!(f.len(), 4);
        let xy = values(f[1]);
        let n = xy.len() / 2;
        let expected = indices(f[3]);
        let capacity = n.saturating_sub(2) * 3;
        let mut out = vec![u64::MAX; capacity + 8];
        let mut count = u64::MAX;
        assert_eq!(
            unsafe { clip(xy.as_ptr(), n, out.as_mut_ptr(), capacity, &mut count) },
            0,
            "{}",
            f[0]
        );
        assert_eq!(count as usize, expected.len() / 3, "{}", f[0]);
        assert_eq!(&out[..expected.len()], expected, "{}", f[0]);
        assert!(
            out[expected.len()..].iter().all(|v| *v == u64::MAX),
            "{}",
            f[0]
        );
        if n >= 3 && expected.len() / 3 != n - 2 {
            partial += 1;
        }
        let mut actual = f64::from_bits(0x7ff8000000000024);
        count = u64::MAX;
        assert_eq!(
            unsafe { area(xy.as_ptr(), n, &mut actual, &mut count) },
            0,
            "{}",
            f[0]
        );
        assert_eq!(count, 1);
        assert_eq!(
            actual.to_bits(),
            u64::from_str_radix(f[2], 16).unwrap(),
            "{}",
            f[0]
        );
    }
    assert_eq!(partial, 16);
}
#[test]
fn legacy_refusals_preserve_payload_and_clear_count() {
    let good = [0., 0., 1., 0., 1., 1., 0., 1.];
    let mut out = [77u64; 9];
    let mut count = 123;
    assert_eq!(
        unsafe { clip(good.as_ptr(), 4, out.as_mut_ptr(), 5, &mut count) },
        -3
    );
    assert_eq!(count, 0);
    assert_eq!(out, [77; 9]);
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let xy = [0., 0., 1., 0., bad, 1., 0., 1.];
        count = 123;
        assert_eq!(
            unsafe { clip(xy.as_ptr(), 4, out.as_mut_ptr(), 9, &mut count) },
            -2
        );
        assert_eq!(count, 0);
        assert_eq!(out, [77; 9]);
    }
    count = 123;
    assert_eq!(
        unsafe { clip(std::ptr::null(), 4, out.as_mut_ptr(), 9, &mut count) },
        -1
    );
    assert_eq!(count, 0);
    assert_eq!(out, [77; 9]);
    assert_eq!(
        unsafe { clip(good.as_ptr(), 4, out.as_mut_ptr(), 9, std::ptr::null_mut()) },
        -1
    );
    count = 123;
    assert_eq!(
        unsafe {
            clip(
                std::ptr::null(),
                (1 << 20) + 1,
                out.as_mut_ptr(),
                9,
                &mut count,
            )
        },
        -2
    );
    assert_eq!(count, 0);
    assert_eq!(out, [77; 9]);
    assert_eq!(
        unsafe { clip(std::ptr::null(), 0, std::ptr::null_mut(), 0, &mut count) },
        0
    );
    assert_eq!(count, 0);
}
#[test]
fn signed_area_refusals_are_atomic_and_empty_is_native_zero() {
    let mut out = 123.;
    let mut count = 99;
    assert_eq!(
        unsafe { area(std::ptr::null(), 1, &mut out, &mut count) },
        -1
    );
    assert_eq!((out, count), (123., 0));
    count = 99;
    assert_eq!(
        unsafe { area(std::ptr::null(), (1 << 20) + 1, &mut out, &mut count) },
        -2
    );
    assert_eq!((out, count), (123., 0));
    assert_eq!(
        unsafe { area(std::ptr::null(), 0, &mut out, std::ptr::null_mut()) },
        -1
    );
    assert_eq!(out, 123.);
    assert_eq!(
        unsafe { area(std::ptr::null(), 0, std::ptr::null_mut(), &mut count) },
        -1
    );
    assert_eq!(count, 0);
    assert_eq!(
        unsafe { area(std::ptr::null(), 0, &mut out, &mut count) },
        0
    );
    assert_eq!(out.to_bits(), 0f64.to_bits());
    assert_eq!(count, 1);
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

fn normalize_lf(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

#[test]
fn original_capture_provenance_and_safety_fixture_hashes() {
    let prov = include_str!("fixtures/earclip24_provenance.json");
    assert!(prov.contains("\"original_loops\": 75"));
    assert!(prov.contains("\"adversarial_loops\": 33"));
    assert!(prov.contains("\"total_loops\": 108"));
    assert!(prov.contains(
        "\"original_sha256\": \"d5b19449f846d5d4c9d11f4da9f1ee70497887d269162a70ddeb8681c3546501\""
    ));
    let orig_bytes = normalize_lf(include_bytes!("fixtures/earclip24_original.txt"));
    let orig_digest = "602978c2b2c08dc56b27efe09ffb25ec7824e8cd712717b4bcec482669abab65";
    assert!(prov.contains(orig_digest));
    assert_eq!(sha256_hex(&orig_bytes), orig_digest);
    // Tamper guard: flipping one byte must change the SHA-256 digest.
    let mut tampered = orig_bytes.clone();
    tampered[0] ^= 1;
    assert_ne!(sha256_hex(&tampered), orig_digest);

    let safety_bytes = normalize_lf(include_bytes!("fixtures/earclip24_safety.json"));
    let safety_digest = "f2cfc291f0d1b6109061281696c6cfafcef561079ae687e9f6b5be70501b09d3";
    assert!(prov.contains(safety_digest));
    assert_eq!(sha256_hex(&safety_bytes), safety_digest);
}

#[test]
fn safety_nonfinite_clip_refused_and_area_ieee_bits_exact() {
    let text = include_str!("fixtures/earclip24_safety.json");
    let mut rows = 0usize;
    let mut cursor = text;
    while let Some(pb_idx) = cursor.find("\"points_bits\": [") {
        cursor = &cursor[pb_idx + "\"points_bits\": [".len()..];
        let end_arr = cursor.find(']').unwrap();
        let arr_str = &cursor[..end_arr];
        let xy: Vec<f64> = arr_str
            .split('"')
            .enumerate()
            .filter(|(i, _)| i % 2 == 1)
            .map(|(_, s)| s)
            .map(|hex| f64::from_bits(u64::from_str_radix(hex, 16).unwrap()))
            .collect();
        cursor = &cursor[end_arr..];
        let ab_idx = cursor.find("\"area_bits\": \"").unwrap();
        cursor = &cursor[ab_idx + "\"area_bits\": \"".len()..];
        let end_ab = cursor.find('"').unwrap();
        let expected_area_bits = u64::from_str_radix(&cursor[..end_ab], 16).unwrap();
        cursor = &cursor[end_ab..];

        let n = xy.len() / 2;
        let mut out = vec![77u64; n.saturating_sub(2) * 3 + 4];
        let mut count = 123u64;
        assert_eq!(
            unsafe { clip(xy.as_ptr(), n, out.as_mut_ptr(), out.len(), &mut count) },
            -2,
            "row {rows}: nonfinite loop must be refused"
        );
        assert_eq!(count, 0);
        assert!(out.iter().all(|&v| v == 77));

        let mut actual_area = 0.0f64;
        count = 99;
        assert_eq!(
            unsafe { area(xy.as_ptr(), n, &mut actual_area, &mut count) },
            0,
            "row {rows}: signed_area must preserve IEEE semantics"
        );
        assert_eq!(count, 1);
        assert_eq!(actual_area.to_bits(), expected_area_bits, "row {rows}");
        rows += 1;
    }
    assert!(rows > 0, "earclip24_safety.json must contain rows");
}
