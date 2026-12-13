//! Host-retired C-ABI coverage for `narwhal_pure_core_nurbs_curve_record`.
//!
//! Replaces the 14-case subprocess mutation probe and large random IEEE-754 bit-parity loop
//! previously in `spike/test_nurbs_data.py` and the duplicate gate checks in
//! `spike/test_pure_core_nurbs_record_gate.py`.
use narwhal_pure_core::nurbs_record::narwhal_pure_core_nurbs_curve_record;

const TCODE_CLASS: u32 = 0x0002_7FFA;
const TCODE_CLASS_UUID: u32 = 0x0002_FFFB;
const TCODE_CLASS_DATA: u32 = 0x0002_FFFC;
const TCODE_CLASS_END: u32 = 0x8002_7FFF;
const NURBS_CURVE_UUID: [u8; 16] = [
    0xdd, 0xd4, 0xd7, 0x4e, 0x47, 0xe9, 0xd3, 0x11, 0xbf, 0xe5, 0x00, 0x10, 0x83, 0x01, 0x22, 0xf0,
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

fn build_nurbs_record(
    version: u8,
    order: i32,
    rational: bool,
    knots: &[f64],
    cvs: &[[f64; 4]],
) -> Vec<u8> {
    let mut payload = Vec::new();
    payload.push(version);
    payload.extend(3i32.to_le_bytes());
    payload.extend((if rational { 1i32 } else { 0i32 }).to_le_bytes());
    payload.extend(order.to_le_bytes());
    payload.extend((cvs.len() as i32).to_le_bytes());
    payload.extend(0i32.to_le_bytes());
    payload.extend(0i32.to_le_bytes());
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
    if version >= 0x11 {
        payload.push(0u8);
    }
    let mut inner = chunk(TCODE_CLASS_UUID, &NURBS_CURVE_UUID, true);
    inner.extend(chunk(TCODE_CLASS_DATA, &payload, true));
    inner.extend(TCODE_CLASS_END.to_le_bytes());
    inner.extend(0i64.to_le_bytes());
    chunk(TCODE_CLASS, &inner, false)
}

fn call_record(data: &[u8]) -> (i32, [usize; 4], Vec<f64>, Vec<f64>) {
    let mut shape = [7usize; 4];
    let mut knots = vec![-9.0; (data.len() / 8).max(8)];
    let mut cvs = vec![-9.0; (data.len() / 6).max(16)];
    let status = unsafe {
        narwhal_pure_core_nurbs_curve_record(
            data.as_ptr(),
            data.len(),
            knots.as_mut_ptr(),
            knots.len(),
            cvs.as_mut_ptr(),
            cvs.len(),
            shape.as_mut_ptr(),
        )
    };
    (status, shape, knots, cvs)
}

#[test]
fn nurbs_record_roundtrip_degrees_rational_and_special_ieee754_bits() {
    let odd: [f64; 7] = [
        0.0,
        -0.0,
        5e-324,
        -2.2250738585072014e-308,
        1e300,
        -1e-300,
        1.0 / 3.0,
    ];
    let mut state = 20261114u64;
    let mut next = || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        state
    };

    for degree in 1usize..=9 {
        for &rational in &[false, true] {
            for &version in &[0x10u8, 0x11u8] {
                let order = degree + 1;
                let cv_count = degree + 1 + (next() as usize % 12);
                let knot_count = order + cv_count - 2;
                let mut knots: Vec<f64> = (0..knot_count)
                    .map(|i| if i == 0 { -0.0 } else { (i as f64) * 0.5 - 3.0 })
                    .collect();
                if knot_count > 3 {
                    knots[2] = knots[1]; // multiple knot
                }
                let cvs: Vec<[f64; 4]> = (0..cv_count)
                    .map(|i| {
                        let pick = |k: usize| odd[(i + k + degree) % odd.len()];
                        let w = if rational {
                            0.25 + ((next() % 17) as f64) * 0.5
                        } else {
                            1.0
                        };
                        [pick(0), pick(1), pick(2), w]
                    })
                    .collect();

                let rec = build_nurbs_record(version, order as i32, rational, &knots, &cvs);
                let (status, shape, got_knots, got_cvs) = call_record(&rec);
                assert_eq!(status, 0, "deg={degree} rat={rational} ver={version:#x}");
                assert_eq!(shape, [order, usize::from(rational), knot_count, cv_count]);
                for (i, &want) in knots.iter().enumerate() {
                    assert_eq!(
                        got_knots[i].to_bits(),
                        want.to_bits(),
                        "deg={degree} rat={rational} knot[{i}]"
                    );
                }
                for (i, want_cv) in cvs.iter().enumerate() {
                    for k in 0..4 {
                        assert_eq!(
                            got_cvs[4 * i + k].to_bits(),
                            want_cv[k].to_bits(),
                            "deg={degree} rat={rational} cv[{i}][{k}]"
                        );
                    }
                }
                assert!(got_knots[knot_count..].iter().all(|&v| v == -9.0));
                assert!(got_cvs[4 * cv_count..].iter().all(|&v| v == -9.0));
            }
        }
    }
}

#[test]
fn nurbs_record_all_14_malformed_mutations_refused_without_writes() {
    let base = build_nurbs_record(
        0x11,
        4,
        false,
        &[0.0, 0.0, 0.0, 1.0, 2.0, 2.0, 2.0],
        &[
            [0.0, 0.0, 0.0, 1.0],
            [1.0, 2.0, 0.0, 1.0],
            [3.0, 2.0, 0.0, 1.0],
            [4.0, 0.0, 0.0, 1.0],
            [5.0, -1.0, 0.0, 1.0],
        ],
    );
    assert_eq!(call_record(&base).0, 0, "unmodified record parses");

    let mutated = |offset: usize, bytes: &[u8]| -> Vec<u8> {
        let mut copy = base.clone();
        copy[offset..offset + bytes.len()].copy_from_slice(bytes);
        copy
    };

    let knot_count = i32::from_le_bytes(base[129..133].try_into().unwrap());
    let mut trailing = base.clone();
    trailing.extend_from_slice(b"extra");

    let cases: [(&str, Vec<u8>); 14] = [
        ("different class id", mutated(24, &[0u8; 16])),
        (
            "different outer typecode",
            mutated(0, &0x0002_7FFBu32.to_le_bytes()),
        ),
        ("chunk version 2.0", mutated(56, &[0x20])),
        ("dimension 2", mutated(57, &2i32.to_le_bytes())),
        ("is_rat 2", mutated(61, &2i32.to_le_bytes())),
        ("order 1", mutated(65, &1i32.to_le_bytes())),
        (
            "knot count off by one",
            mutated(129, &(knot_count + 1).to_le_bytes()),
        ),
        ("CV count 2^31 - 1", mutated(69, &i32::MAX.to_le_bytes())),
        (
            "data chunk longer than record",
            mutated(48, &1_000_000_000i64.to_le_bytes()),
        ),
        ("zeroed outer length", mutated(4, &0i64.to_le_bytes())),
        ("trailing bytes", trailing),
        ("missing last four bytes", base[..base.len() - 4].to_vec()),
        ("truncated record", base[..150].to_vec()),
        ("empty record", Vec::new()),
    ];

    for (name, bad) in cases {
        let (status, shape, knots, cvs) = call_record(&bad);
        assert_eq!(status, 1, "malformed case refused: {name}");
        assert_eq!(shape, [7; 4], "shape untouched: {name}");
        assert!(knots.iter().all(|&v| v == -9.0), "knots untouched: {name}");
        assert!(cvs.iter().all(|&v| v == -9.0), "cvs untouched: {name}");
    }
}

#[test]
fn nurbs_record_small_buffer_and_null_pointer_contracts() {
    let rec = build_nurbs_record(
        0x11,
        4,
        false,
        &[0.0, 0.0, 0.0, 1.0, 2.0, 2.0, 2.0],
        &[
            [0.0, 0.0, 0.0, 1.0],
            [1.0, 2.0, 0.0, 1.0],
            [3.0, 2.0, 0.0, 1.0],
            [4.0, 0.0, 0.0, 1.0],
            [5.0, -1.0, 0.0, 1.0],
        ],
    );
    let mut shape = [7usize; 4];
    let mut knots = [-9.0; 6]; // needs 7
    let mut cvs = [-9.0; 20];
    let status = unsafe {
        narwhal_pure_core_nurbs_curve_record(
            rec.as_ptr(),
            rec.len(),
            knots.as_mut_ptr(),
            knots.len(),
            cvs.as_mut_ptr(),
            cvs.len(),
            shape.as_mut_ptr(),
        )
    };
    assert_eq!(status, -3);
    assert_eq!(shape, [4, 0, 7, 5]);
    assert!(knots.iter().all(|&v| v == -9.0));
    assert!(cvs.iter().all(|&v| v == -9.0));

    // Null shape / null record / null output buffers return -1 and write nothing.
    let mut knots_ok = [-9.0; 7];
    let status_null_shape = unsafe {
        narwhal_pure_core_nurbs_curve_record(
            rec.as_ptr(),
            rec.len(),
            knots_ok.as_mut_ptr(),
            knots_ok.len(),
            cvs.as_mut_ptr(),
            cvs.len(),
            std::ptr::null_mut(),
        )
    };
    assert_eq!(status_null_shape, -1);
    assert!(knots_ok.iter().all(|&v| v == -9.0));
    assert!(cvs.iter().all(|&v| v == -9.0));

    shape = [7; 4];
    let status_null_rec = unsafe {
        narwhal_pure_core_nurbs_curve_record(
            std::ptr::null(),
            rec.len(),
            knots_ok.as_mut_ptr(),
            knots_ok.len(),
            cvs.as_mut_ptr(),
            cvs.len(),
            shape.as_mut_ptr(),
        )
    };
    assert_eq!(status_null_rec, -1);
    assert_eq!(shape, [7; 4]);
}
