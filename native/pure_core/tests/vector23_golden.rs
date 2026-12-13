//! Original CPython 3.13 bytes captured BEFORE codec changes. No Python oracle
//! ships or executes here. 600 premeasurement + 144 numeric boundary + 6 title cases.
use narwhal_pure_core::vector_export::*;
use std::ptr;
const DATA: &str = include_str!("fixtures/vector23_golden.txt");
fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}
fn doubles(s: &str) -> Vec<f64> {
    if s.is_empty() {
        vec![]
    } else {
        s.split(',')
            .map(|s| f64::from_bits(u64::from_str_radix(s, 16).unwrap()))
            .collect()
    }
}
fn ints(s: &str) -> Vec<i64> {
    if s.is_empty() {
        vec![]
    } else {
        s.split(',').map(|v| v.parse().unwrap()).collect()
    }
}
fn ds(v: &[f64]) -> VectorDoublesV1 {
    VectorDoublesV1 {
        data: v.as_ptr(),
        len: v.len(),
    }
}
fn is(v: &[i64]) -> VectorIntsV1 {
    VectorIntsV1 {
        data: v.as_ptr(),
        len: v.len(),
    }
}
fn bs(v: &[u8]) -> VectorBytesV1 {
    VectorBytesV1 {
        data: v.as_ptr(),
        len: v.len(),
    }
}
fn fs(v: &[i32]) -> VectorFlagsV1 {
    VectorFlagsV1 {
        data: v.as_ptr(),
        len: v.len(),
    }
}
fn normalize_lf(text: &str) -> Vec<u8> {
    text.replace("\r\n", "\n").into_bytes()
}

#[test]
fn independent_original_bytes_all_744_cases() {
    let fingerprint = normalize_lf(DATA)
        .into_iter()
        .fold(0xcbf29ce484222325u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
        });
    assert_eq!(fingerprint, 0x2e9aaa66a86dd39c); // replaced with the independently frozen fingerprint
    let mut count = 0;
    for (index, line) in DATA.lines().enumerate() {
        let f: Vec<_> = line.split('|').collect();
        assert_eq!(f.len(), 16);
        let page = doubles(f[3]);
        let unit_mm = doubles(f[4])[0];
        let unit = hex(f[6]);
        let title = hex(f[7]);
        let counts = ints(f[8]);
        let closed: Vec<i32> = ints(f[9]).iter().map(|v| *v as i32).collect();
        let rgb = doubles(f[10]);
        let widths = doubles(f[11]);
        let bz = doubles(f[12]);
        let lens = ints(f[13]);
        let layers = hex(f[14]);
        let expected = hex(f[15]);
        assert_eq!(counts.len(), f[1].parse::<usize>().unwrap());
        let req = VectorRequestV1 {
            size: std::mem::size_of::<VectorRequestV1>(),
            format: f[0].parse().unwrap(),
            digits: f[5].parse().unwrap(),
            page_w_mm: page[0],
            page_h_mm: page[1],
            unit_mm,
            segments: f[2].parse().unwrap(),
            beziers: ds(&bz),
            counts: is(&counts),
            closed: fs(&closed),
            rgb: ds(&rgb),
            widths: ds(&widths),
            layers: bs(&layers),
            layer_lengths: is(&lens),
            title: bs(&title),
            unit: bs(&unit),
            title_parts: is(&[]),
        };
        let mut handle = ptr::null_mut();
        unsafe {
            assert_eq!(
                narwhal_pure_core_vector_encode_v1(&req, &mut handle),
                0,
                "case {index}"
            );
            assert!(!handle.is_null());
            let len = narwhal_pure_core_vector_len_v1(handle);
            assert_eq!(len, expected.len(), "case {index}");
            let mut out = vec![165; len + 5];
            let mut written = 99;
            assert_eq!(
                narwhal_pure_core_vector_copy_v1(handle, out.as_mut_ptr(), len - 1, &mut written),
                -3
            );
            assert_eq!(written, 99);
            assert!(out.iter().all(|v| *v == 165));
            assert_eq!(
                narwhal_pure_core_vector_copy_v1(handle, out.as_mut_ptr(), out.len(), &mut written),
                0
            );
            narwhal_pure_core_vector_free_v1(handle);
            assert_eq!(written, len);
            assert_eq!(&out[..len], expected, "case {index}");
            assert_eq!(&out[len..], &[165; 5]);
        }
        count += 1;
    }
    assert_eq!(count, 744);
}
fn empty() -> VectorRequestV1 {
    VectorRequestV1 {
        size: std::mem::size_of::<VectorRequestV1>(),
        format: 0,
        digits: 4,
        page_w_mm: 210.,
        page_h_mm: 297.,
        unit_mm: 1.,
        segments: 0,
        beziers: ds(&[]),
        counts: is(&[]),
        closed: fs(&[]),
        rgb: ds(&[]),
        widths: ds(&[]),
        layers: bs(&[]),
        layer_lengths: is(&[]),
        title: bs(&[]),
        unit: bs(&[]),
        title_parts: is(&[]),
    }
}
#[test]
fn invalid_metadata_and_input_are_transactional() {
    unsafe {
        let mut req = empty();
        let mut handle = ptr::dangling_mut::<VectorEncodedV1>();
        assert_eq!(
            narwhal_pure_core_vector_encode_v1(ptr::null(), &mut handle),
            -1
        );
        assert_eq!(handle, ptr::dangling_mut());
        assert_eq!(
            narwhal_pure_core_vector_encode_v1(&req, ptr::null_mut()),
            -1
        );
        req.size = 0;
        assert_eq!(narwhal_pure_core_vector_encode_v1(&req, &mut handle), -2);
        assert_eq!(handle, ptr::dangling_mut());
        req = empty();
        req.page_h_mm = f64::NAN;
        assert_eq!(narwhal_pure_core_vector_encode_v1(&req, &mut handle), -4);
        assert!(handle.is_null());
        req = empty();
        req.format = 1;
        req.unit_mm = 0.;
        assert_eq!(narwhal_pure_core_vector_encode_v1(&req, &mut handle), -5);
        assert!(handle.is_null());
        req = empty();
        req.digits = 4097;
        assert_eq!(narwhal_pure_core_vector_encode_v1(&req, &mut handle), -3);
        assert!(handle.is_null());
        req = empty();
        req.beziers.len = usize::MAX;
        assert_eq!(narwhal_pure_core_vector_encode_v1(&req, &mut handle), -1);
        req = empty();
        req.counts.len = 1_000_001;
        assert_eq!(narwhal_pure_core_vector_encode_v1(&req, &mut handle), -3);
        req = empty();
        let counts = [0];
        let closed = [0];
        let rgb = [0., 0., 0.];
        let widths = [0.25];
        let lengths = [1];
        req.counts = is(&counts);
        req.closed = fs(&closed);
        req.rgb = ds(&rgb);
        req.widths = ds(&widths);
        req.layer_lengths = is(&lengths);
        assert_eq!(narwhal_pure_core_vector_encode_v1(&req, &mut handle), -2);
        assert!(handle.is_null());
        req.layer_lengths = is(&[0]);
        req.rgb = VectorDoublesV1 {
            data: std::ptr::without_provenance::<f64>(1),
            len: 3,
        };
        assert_eq!(narwhal_pure_core_vector_encode_v1(&req, &mut handle), -1);
        assert_eq!(narwhal_pure_core_vector_len_v1(ptr::null()), 0);
        narwhal_pure_core_vector_free_v1(ptr::null_mut());
    }
}

#[test]
fn copy_alias_and_encode_metadata_are_all_or_nothing() {
    unsafe {
        let mut req = empty();
        let mut handle = ptr::null_mut();
        assert_eq!(narwhal_pure_core_vector_encode_v1(&req, &mut handle), 0);
        let mut output = vec![165u8; narwhal_pure_core_vector_len_v1(handle) + 16];
        let original = output.clone();
        let mut written = 99;
        assert_eq!(
            narwhal_pure_core_vector_copy_v1(
                handle,
                output.as_mut_ptr(),
                output.len(),
                ptr::null_mut()
            ),
            -1
        );
        assert_eq!(output, original);
        assert_eq!(
            narwhal_pure_core_vector_copy_v1(
                handle,
                output.as_mut_ptr(),
                output.len(),
                output.as_mut_ptr().cast()
            ),
            -2
        );
        assert_eq!(output, original);
        assert_eq!(
            narwhal_pure_core_vector_copy_v1(handle, output.as_mut_ptr(), usize::MAX, &mut written),
            -1
        );
        assert_eq!(written, 99);
        assert_eq!(output, original);
        narwhal_pure_core_vector_free_v1(handle);
        let address = (&mut req as *mut VectorRequestV1).cast::<*mut VectorEncodedV1>();
        assert_eq!(narwhal_pure_core_vector_encode_v1(&req, address), -2);
        assert_eq!(req.size, std::mem::size_of::<VectorRequestV1>());
        let mut slot = ptr::dangling_mut::<VectorEncodedV1>();
        req.title = VectorBytesV1 {
            data: (&slot as *const *mut VectorEncodedV1).cast(),
            len: std::mem::size_of_val(&slot),
        };
        assert_eq!(narwhal_pure_core_vector_encode_v1(&req, &mut slot), -2);
        assert_eq!(slot, ptr::dangling_mut());
    }
}

#[test]
fn owned_result_outlives_input_and_other_results() {
    unsafe {
        let mut title = b"before".to_vec();
        let mut req = empty();
        req.title = bs(&title);
        let mut first = ptr::null_mut();
        assert_eq!(narwhal_pure_core_vector_encode_v1(&req, &mut first), 0);
        title[0] = b'X';
        let mut second = ptr::null_mut();
        assert_eq!(narwhal_pure_core_vector_encode_v1(&req, &mut second), 0);
        for (handle, text) in [
            (first, b"(before)".as_slice()),
            (second, b"(Xefore)".as_slice()),
        ] {
            let n = narwhal_pure_core_vector_len_v1(handle);
            let mut out = vec![0; n];
            let mut count = 0;
            assert_eq!(
                narwhal_pure_core_vector_copy_v1(handle, out.as_mut_ptr(), n, &mut count),
                0
            );
            assert!(out.windows(text.len()).any(|w| w == text));
            narwhal_pure_core_vector_free_v1(handle);
        }
    }
}

#[test]
fn raw_nonfinite_text_flags_and_overflow_refuse_without_handles() {
    unsafe {
        let mut req = empty();
        let mut handle = ptr::null_mut();
        req.page_w_mm = 1e308;
        assert_eq!(narwhal_pure_core_vector_encode_v1(&req, &mut handle), -4);
        assert!(handle.is_null());
        req = empty();
        req.format = 2;
        assert_eq!(narwhal_pure_core_vector_encode_v1(&req, &mut handle), -2);
        req = empty();
        req.format = 1;
        req.unit = bs(&[255]);
        assert_eq!(narwhal_pure_core_vector_encode_v1(&req, &mut handle), -2);
        let counts = [0, 0];
        let flags = [0, 0];
        let rgb = [0.0; 6];
        let widths = [0.25; 2];
        let lens = [1, 1];
        req.unit = bs(&[]);
        req.counts = is(&counts);
        req.closed = fs(&flags);
        req.rgb = ds(&rgb);
        req.widths = ds(&widths);
        req.layer_lengths = is(&lens);
        req.layers = bs(&[0xc3, 0xa9]);
        assert_eq!(
            narwhal_pure_core_vector_encode_v1(&req, &mut handle),
            -2,
            "individual layer boundaries must be UTF8"
        );
        let lens = [0, 0];
        req.layer_lengths = is(&lens);
        req.layers = bs(&[]);
        req.closed = fs(&[0, 7]);
        assert_eq!(narwhal_pure_core_vector_encode_v1(&req, &mut handle), -2);
        req.closed = fs(&flags);
        let rgb = [f64::INFINITY; 6];
        req.rgb = ds(&rgb);
        assert_eq!(narwhal_pure_core_vector_encode_v1(&req, &mut handle), -4);
        assert!(handle.is_null());

        // width_mm=nan, page_h_mm=inf, unit_mm=-1.0/nan/1e-320, digits=-1
        req = empty();
        req.format = 1;
        let one_count = [1i64];
        let one_closed = [0i32];
        let one_bz = [0.0, 0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0];
        let one_rgb = [0.0, 0.0, 0.0];
        let nan_width = [f64::NAN];
        let one_len = [0i64];
        req.segments = 1;
        req.beziers = ds(&one_bz);
        req.counts = is(&one_count);
        req.closed = fs(&one_closed);
        req.rgb = ds(&one_rgb);
        req.widths = ds(&nan_width);
        req.layer_lengths = is(&one_len);
        assert_eq!(narwhal_pure_core_vector_encode_v1(&req, &mut handle), -4);
        assert!(handle.is_null());

        req = empty();
        req.format = 1;
        req.page_h_mm = f64::INFINITY;
        assert_eq!(narwhal_pure_core_vector_encode_v1(&req, &mut handle), -4);
        assert!(handle.is_null());

        for bad_unit in [-1.0_f64, f64::NAN] {
            req = empty();
            req.format = 1;
            req.unit_mm = bad_unit;
            assert_eq!(narwhal_pure_core_vector_encode_v1(&req, &mut handle), -5);
            assert!(handle.is_null());
        }

        req = empty();
        req.format = 1;
        req.unit_mm = 1e-320;
        assert_eq!(narwhal_pure_core_vector_encode_v1(&req, &mut handle), -4);
        assert!(handle.is_null());

        req = empty();
        req.format = 1;
        req.digits = -1;
        assert_eq!(narwhal_pure_core_vector_encode_v1(&req, &mut handle), -3);
        assert!(handle.is_null());
    }
}

#[test]
fn copied_document_validation_is_native_and_bounded() {
    unsafe {
        let req = empty();
        let mut handle = ptr::null_mut();
        assert_eq!(narwhal_pure_core_vector_encode_v1(&req, &mut handle), 0);
        let n = narwhal_pure_core_vector_len_v1(handle);
        let mut out = vec![0; n];
        let mut count = 0;
        assert_eq!(
            narwhal_pure_core_vector_copy_v1(handle, out.as_mut_ptr(), n, &mut count),
            0
        );
        narwhal_pure_core_vector_free_v1(handle);
        assert_eq!(narwhal_pure_core_vector_validate_v1(0, out.as_ptr(), n), 0);
        let marker = b"startxref\n";
        let index = out.windows(marker.len()).position(|w| w == marker).unwrap() + marker.len();
        out[index] = b'x';
        assert_eq!(narwhal_pure_core_vector_validate_v1(0, out.as_ptr(), n), -6);
        let svg = b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<svg ></svg>\n";
        assert_eq!(
            narwhal_pure_core_vector_validate_v1(1, svg.as_ptr(), svg.len()),
            0
        );
        let mut corrupt = svg.to_vec();
        corrupt[svg.len() - 8] = 255;
        assert_eq!(
            narwhal_pure_core_vector_validate_v1(1, corrupt.as_ptr(), corrupt.len()),
            -6
        );
        assert_eq!(narwhal_pure_core_vector_validate_v1(1, ptr::null(), 1), -1);
        assert_eq!(
            narwhal_pure_core_vector_validate_v1(1, ptr::null(), usize::MAX),
            -3
        );
    }
}

#[test]
fn independent_original_nonstring_title_atoms() {
    let data = include_str!("fixtures/vector23_titles.txt");
    let mut count = 0;
    for row in data.lines() {
        let f: Vec<_> = row.split('|').collect();
        let lengths = ints(f[0]);
        let title = hex(f[1]);
        let expected = hex(f[2]);
        let mut req = empty();
        req.title = bs(&title);
        req.title_parts = is(&lengths);
        unsafe {
            let mut handle = ptr::null_mut();
            assert_eq!(narwhal_pure_core_vector_encode_v1(&req, &mut handle), 0);
            let n = narwhal_pure_core_vector_len_v1(handle);
            assert_eq!(n, expected.len());
            let mut out = vec![0; n];
            let mut written = 0;
            assert_eq!(
                narwhal_pure_core_vector_copy_v1(handle, out.as_mut_ptr(), n, &mut written),
                0
            );
            narwhal_pure_core_vector_free_v1(handle);
            assert_eq!(out, expected);
        }
        count += 1;
    }
    assert_eq!(count, 6);
}

#[test]
fn empty_stroke_width_precision_is_in_preallocation_budget() {
    // Live bounded input buffers; reject before constructing hundreds of MiB of
    // high-precision widths. Empty strokes still emit their widths.
    let n = 100_000;
    let counts = vec![0; n];
    let closed = vec![0; n];
    let rgb = vec![0.0; 3 * n];
    let widths = vec![0.25; n];
    let lengths = vec![0; n];
    let mut req = empty();
    req.format = 1;
    req.digits = 4096;
    req.counts = is(&counts);
    req.closed = fs(&closed);
    req.rgb = ds(&rgb);
    req.widths = ds(&widths);
    req.layer_lengths = is(&lengths);
    let mut handle = std::ptr::null_mut();
    assert_eq!(
        unsafe { narwhal_pure_core_vector_encode_v1(&req, &mut handle) },
        -3
    );
    assert!(handle.is_null());
}

struct TestStroke<'a> {
    beziers: &'a [[f64; 8]],
    closed: bool,
    rgb: [f64; 3],
    width_mm: f64,
    layer: &'a str,
}

fn encode_doc(
    pdf: bool,
    strokes: &[TestStroke<'_>],
    page_w_mm: f64,
    page_h_mm: f64,
    title: &str,
    unit: Option<(&str, f64, i32)>,
) -> Vec<u8> {
    let mut bz = Vec::new();
    let mut counts = Vec::new();
    let mut closed = Vec::new();
    let mut rgb = Vec::new();
    let mut widths = Vec::new();
    let mut layers = Vec::new();
    let mut lens = Vec::new();
    for s in strokes {
        counts.push(s.beziers.len() as i64);
        for seg in s.beziers {
            bz.extend_from_slice(seg);
        }
        closed.push(i32::from(s.closed));
        rgb.extend_from_slice(&s.rgb);
        widths.push(s.width_mm);
        layers.extend_from_slice(s.layer.as_bytes());
        lens.push(s.layer.len() as i64);
    }
    let (unit_str, unit_mm, digits) = unit.unwrap_or(("", 1.0, 4));
    let title_bytes = title.as_bytes();
    let unit_bytes = unit_str.as_bytes();
    let req = VectorRequestV1 {
        size: std::mem::size_of::<VectorRequestV1>(),
        format: u32::from(!pdf),
        digits,
        page_w_mm,
        page_h_mm,
        unit_mm,
        segments: bz.len() / 8,
        beziers: ds(&bz),
        counts: is(&counts),
        closed: fs(&closed),
        rgb: ds(&rgb),
        widths: ds(&widths),
        layers: bs(&layers),
        layer_lengths: is(&lens),
        title: bs(title_bytes),
        unit: bs(unit_bytes),
        title_parts: is(&[]),
    };
    unsafe {
        let mut handle = ptr::null_mut();
        assert_eq!(narwhal_pure_core_vector_encode_v1(&req, &mut handle), 0);
        assert!(!handle.is_null());
        let len = narwhal_pure_core_vector_len_v1(handle);
        let mut out = vec![0u8; len];
        let mut written = 0;
        assert_eq!(
            narwhal_pure_core_vector_copy_v1(handle, out.as_mut_ptr(), len, &mut written),
            0
        );
        narwhal_pure_core_vector_free_v1(handle);
        assert_eq!(written, len);
        out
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
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64) * 8;
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[4 * i],
                chunk[4 * i + 1],
                chunk[4 * i + 2],
                chunk[4 * i + 3],
            ]);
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

fn pdf_content_stream(data: &[u8]) -> &str {
    let start = data
        .windows(7)
        .position(|w| w == b"stream\n")
        .expect("no stream keyword")
        + 7;
    let end = data[start..]
        .windows(10)
        .position(|w| w == b"\nendstream")
        .expect("no endstream keyword")
        + start;
    std::str::from_utf8(&data[start..end]).expect("ASCII content stream")
}

fn parse_xref(data: &[u8]) -> (usize, std::collections::BTreeMap<usize, usize>, usize) {
    let xref_pos = data
        .windows(6)
        .rposition(|w| w == b"\nxref\n")
        .expect("no xref table")
        + 1;
    let trailer_pos = data[xref_pos..]
        .windows(7)
        .position(|w| w == b"trailer")
        .expect("no trailer")
        + xref_pos;
    let block = &data[xref_pos..trailer_pos];
    let lines: Vec<&[u8]> = block.split_inclusive(|&b| b == b'\n').collect();
    assert_eq!(lines[0], b"xref\n");
    let count_line = std::str::from_utf8(lines[1]).unwrap().trim();
    let n: usize = count_line
        .strip_prefix("0 ")
        .expect("xref 0 N header")
        .parse()
        .unwrap();
    let mut offs = std::collections::BTreeMap::new();
    for k in 0..n {
        let entry = lines[2 + k];
        assert_eq!(entry.len(), 20, "xref entry must be 20 bytes");
        let off: usize = std::str::from_utf8(&entry[..10]).unwrap().parse().unwrap();
        let gen = &entry[11..16];
        let flag = entry[17];
        assert!(flag == b'n' || flag == b'f');
        if flag == b'n' {
            assert_eq!(gen, b"00000");
            offs.insert(k, off);
        }
    }
    let sx_pos = data
        .windows(10)
        .rposition(|w| w == b"startxref\n")
        .expect("no startxref")
        + 10;
    let sx_end = data[sx_pos..].iter().position(|&b| b == b'\n').unwrap() + sx_pos;
    let startxref: usize = std::str::from_utf8(&data[sx_pos..sx_end])
        .unwrap()
        .parse()
        .unwrap();
    (n, offs, startxref)
}

#[test]
fn pdf_structure_xref_coordinates_and_mediabox() {
    let stroke = TestStroke {
        beziers: &[[10.0, 20.0, 30.0, 40.0, 50.0, 60.0, 70.0, 80.0]],
        closed: true,
        rgb: [1.0, 0.0, 0.0],
        width_mm: 0.5,
        layer: "",
    };
    let data = encode_doc(true, &[stroke], 210.0, 297.0, "A Draw", None);
    let text: String = data.iter().map(|&b| char::from(b)).collect();

    // xref offsets point at `N 0 obj`, startxref points at `xref`, 20-byte entries
    let (n, offs, startxref) = parse_xref(&data);
    assert!(offs.contains_key(&1) && offs.contains_key(&5));
    for (objnum, off) in &offs {
        let expected = format!("{objnum} 0 obj");
        assert_eq!(&data[*off..*off + expected.len()], expected.as_bytes());
    }
    assert_eq!(&data[startxref..startxref + 4], b"xref");

    // trailer /Size, /Root, /Info
    assert!(text.contains(&format!("/Size {n}")));
    assert!(text.contains("/Root 1 0 R"));
    assert!(text.contains("/Info 5 0 R"));

    // Content stream: 10mm -> 28.3465pt, (10,20)mm -> 28.3465 56.6929 m, c, h, S, RG, w
    let cs = pdf_content_stream(&data);
    assert!(cs.contains("28.3465"));
    assert!(cs.contains("28.3465 56.6929 m"));
    let lines: Vec<&str> = cs.lines().collect();
    assert_eq!(lines.iter().filter(|l| l.ends_with(" c")).count(), 1);
    assert!(lines.contains(&"h"));
    assert_eq!(lines.last(), Some(&"S"));
    assert!(cs.contains("1.0000 0.0000 0.0000 RG"));
    assert!(cs.contains("1.4173 w"));

    // A4 MediaBox in points (210x297 mm -> 595.2756 x 841.8898 pt)
    let mb_start = text.find("/MediaBox [0 0 ").expect("MediaBox") + 15;
    let mb_end = text[mb_start..].find(']').unwrap() + mb_start;
    let dims: Vec<f64> = text[mb_start..mb_end]
        .split_whitespace()
        .map(|v| v.parse().unwrap())
        .collect();
    let mm_to_pt = 72.0 / 25.4;
    assert!((dims[0] - 210.0 * mm_to_pt).abs() <= 1e-3);
    assert!((dims[1] - 297.0 * mm_to_pt).abs() <= 1e-3);

    // Info dict /Title and /Producer
    assert!(text.contains("/Title (A Draw)"));
    assert!(text.contains("/Producer (Narwhal 3D)"));

    // Empty strokes produce a valid blank PDF
    let blank = encode_doc(true, &[], 210.0, 297.0, "", None);
    assert!(blank.starts_with(b"%PDF-1.4"));
    assert!(blank.windows(7).any(|w| w == b"stream\n"));
    assert!(blank.windows(9).any(|w| w == b"endstream"));
}

#[test]
fn reference_pdf_and_svg_sha256_byte_identity() {
    let strokes = [
        TestStroke {
            beziers: &[[10.0, 20.0, 30.0, 40.0, 50.0, 60.0, 70.0, 80.0]],
            closed: false,
            rgb: [1.0, 0.0, 0.0],
            width_mm: 0.5,
            layer: "",
        },
        TestStroke {
            beziers: &[
                [0.0, 0.0, 20.0, 10.0, 40.0, 10.0, 60.0, 0.0],
                [60.0, 0.0, 80.0, 10.0, 100.0, 10.0, 120.0, 0.0],
            ],
            closed: true,
            rgb: [0.0, 0.5, 1.0],
            width_mm: 1.0,
            layer: "",
        },
    ];
    let pdf = encode_doc(true, &strokes, 210.0, 297.0, "ref", None);
    assert_eq!(
        sha256_hex(&pdf),
        "f27a33fce8f37c0d85e7d4e2c7f9daac8a705945211c3918fcb7788a2157b81f"
    );
    let svg = encode_doc(false, &strokes, 210.0, 297.0, "", None);
    assert_eq!(
        sha256_hex(&svg),
        "1698c19afe809ccba1700789f9b370d758711af57cf5396dc7506eee5bcacb4a"
    );
}

#[test]
fn pdf_layers_ocg_bdc_emc_and_xref() {
    let strokes = [
        TestStroke {
            beziers: &[[10.0, 20.0, 30.0, 40.0, 50.0, 60.0, 70.0, 80.0]],
            closed: false,
            rgb: [1.0, 0.0, 0.0],
            width_mm: 0.5,
            layer: "Top",
        },
        TestStroke {
            beziers: &[[0.0, 0.0, 20.0, 10.0, 40.0, 10.0, 60.0, 0.0]],
            closed: true,
            rgb: [0.0, 1.0, 0.0],
            width_mm: 1.0,
            layer: "Walls (x2)",
        },
        TestStroke {
            beziers: &[[5.0, 5.0, 15.0, 15.0, 25.0, 15.0, 35.0, 5.0]],
            closed: false,
            rgb: [0.0, 0.0, 1.0],
            width_mm: 0.5,
            layer: "Top",
        },
    ];
    let data = encode_doc(true, &strokes, 210.0, 297.0, "layers", None);
    let text: String = data.iter().map(|&b| char::from(b)).collect();

    // Two OCG objects with escaped PDF names
    assert_eq!(text.matches("/Type /OCG").count(), 2);
    assert!(text.contains("/Name (Top)"));
    assert!(text.contains("/Name (Walls \\(x2\\))"));
    assert!(!text.contains("/Name (Walls (x2))"));

    // Every /OC /L<n> BDC has a matching EMC (3 layered strokes)
    let cs = pdf_content_stream(&data);
    let bdc = cs
        .lines()
        .filter(|l| l.starts_with("/OC /L") && l.ends_with(" BDC"))
        .count();
    let emc = cs.matches("EMC").count();
    assert_eq!(bdc, 3);
    assert_eq!(emc, 3);

    // OCProperties /OCGs /Order and page /Resources /Properties
    assert!(text.contains("/OCProperties"));
    assert!(text.contains("/OCGs ["));
    assert!(text.contains("/Order ["));
    assert!(text.contains("/Properties << /L0 6 0 R /L1 7 0 R >>"));

    // xref offsets remain valid for all 7 objects (table entry count 8)
    let (n, offs, _) = parse_xref(&data);
    assert_eq!(n, 8);
    assert!(offs.contains_key(&6) && offs.contains_key(&7));
    for (objnum, off) in &offs {
        let expected = format!("{objnum} 0 obj");
        assert_eq!(&data[*off..*off + expected.len()], expected.as_bytes());
    }
}

#[test]
fn svg_structure_y_flip_colors_and_layers() {
    // Y-flip and mm viewBox
    let flip = encode_doc(
        false,
        &[TestStroke {
            beziers: &[[0.0, 0.0, 0.0, 50.0, 100.0, 50.0, 100.0, 0.0]],
            closed: false,
            rgb: [0.0, 0.0, 0.0],
            width_mm: 0.25,
            layer: "",
        }],
        210.0,
        297.0,
        "",
        None,
    );
    let flip_text = std::str::from_utf8(&flip).unwrap();
    assert!(flip_text.contains(r#"xmlns="http://www.w3.org/2000/svg""#));
    assert!(flip_text.contains(r#"width="210.0000""#));
    assert!(flip_text.contains(r#"height="297.0000""#));
    assert!(flip_text.contains(r#"viewBox="0 0 210.0000 297.0000""#));
    assert!(flip_text.contains(r#"d="M 0.0000 297.0000 "#));
    assert!(flip_text.contains(r#"fill="none""#));
    assert!(flip_text.contains(r#"stroke-width="0.2500""#));

    // One <path> per stroke with stroke colour
    let two = encode_doc(
        false,
        &[
            TestStroke {
                beziers: &[[0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0]],
                closed: false,
                rgb: [0.0, 0.0, 1.0],
                width_mm: 0.25,
                layer: "",
            },
            TestStroke {
                beziers: &[[0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0]],
                closed: false,
                rgb: [0.0, 1.0, 0.0],
                width_mm: 0.25,
                layer: "",
            },
        ],
        210.0,
        297.0,
        "",
        None,
    );
    let two_text = std::str::from_utf8(&two).unwrap();
    assert_eq!(two_text.matches("<path ").count(), 2);
    assert!(two_text.contains(r#"stroke="rgb(0,0,255)""#));
    assert!(two_text.contains(r#"stroke="rgb(0,255,0)""#));

    // Unclamped RGB matches legacy integer rounding
    let unclamped = encode_doc(
        false,
        &[TestStroke {
            beziers: &[[0.0, 0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0]],
            closed: false,
            rgb: [-0.1, 1.2, 0.5],
            width_mm: 0.25,
            layer: "",
        }],
        210.0,
        297.0,
        "",
        None,
    );
    assert!(std::str::from_utf8(&unclamped)
        .unwrap()
        .contains("rgb(-26,306,128)"));

    // Labelled groups per layer in first-seen order (Top: 2 paths, Walls (x2): 1 path)
    let layered = encode_doc(
        false,
        &[
            TestStroke {
                beziers: &[[10.0, 20.0, 30.0, 40.0, 50.0, 60.0, 70.0, 80.0]],
                closed: false,
                rgb: [1.0, 0.0, 0.0],
                width_mm: 0.5,
                layer: "Top",
            },
            TestStroke {
                beziers: &[[0.0, 0.0, 20.0, 10.0, 40.0, 10.0, 60.0, 0.0]],
                closed: true,
                rgb: [0.0, 1.0, 0.0],
                width_mm: 1.0,
                layer: "Walls (x2)",
            },
            TestStroke {
                beziers: &[[5.0, 5.0, 15.0, 15.0, 25.0, 15.0, 35.0, 5.0]],
                closed: false,
                rgb: [0.0, 0.0, 1.0],
                width_mm: 0.5,
                layer: "Top",
            },
        ],
        210.0,
        297.0,
        "",
        None,
    );
    let layered_text = std::str::from_utf8(&layered).unwrap();
    assert!(
        layered_text.contains(r#"xmlns:inkscape="http://www.inkscape.org/namespaces/inkscape""#)
    );
    assert_eq!(layered_text.matches("<g ").count(), 2);
    let g0 = layered_text
        .find(r#"<g id="layer-0" inkscape:groupmode="layer" inkscape:label="Top">"#)
        .expect("layer-0 Top");
    let g0_end = layered_text[g0..].find("</g>").unwrap() + g0;
    let g1 = layered_text
        .find(r#"<g id="layer-1" inkscape:groupmode="layer" inkscape:label="Walls (x2)">"#)
        .expect("layer-1 Walls (x2)");
    let g1_end = layered_text[g1..].find("</g>").unwrap() + g1;
    assert!(g0 < g1);
    assert_eq!(layered_text[g0..g0_end].matches("<path ").count(), 2);
    assert_eq!(layered_text[g1..g1_end].matches("<path ").count(), 1);

    // XML-special characters escaped in layer labels
    let escaped = encode_doc(
        false,
        &[TestStroke {
            beziers: &[[0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0]],
            closed: false,
            rgb: [0.0, 0.0, 1.0],
            width_mm: 0.25,
            layer: r#"A & B <"c">"#,
        }],
        210.0,
        297.0,
        "",
        None,
    );
    assert!(std::str::from_utf8(&escaped)
        .unwrap()
        .contains(r#"inkscape:label="A &amp; B &lt;&quot;c&quot;&gt;""#));

    // Unlayered stroke stays outside any <g> group
    let mixed = encode_doc(
        false,
        &[
            TestStroke {
                beziers: &[[0.0, 0.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0]],
                closed: false,
                rgb: [0.0, 0.0, 1.0],
                width_mm: 0.25,
                layer: "Top",
            },
            TestStroke {
                beziers: &[[4.0, 4.0, 5.0, 5.0, 6.0, 6.0, 7.0, 7.0]],
                closed: false,
                rgb: [1.0, 1.0, 0.0],
                width_mm: 0.25,
                layer: "",
            },
        ],
        210.0,
        297.0,
        "",
        None,
    );
    let mixed_text = std::str::from_utf8(&mixed).unwrap();
    let g_start = mixed_text.find("<g ").unwrap();
    let g_end = mixed_text.find("</g>").unwrap();
    assert_eq!(mixed_text[g_start..g_end].matches("<path ").count(), 1);
    let outside_paths = mixed_text[..g_start].matches("<path ").count()
        + mixed_text[g_end..].matches("<path ").count();
    assert_eq!(outside_paths, 1);
}

const TITLES_DATA: &str = include_str!("fixtures/vector23_titles.txt");
const GOLDEN_SHA256: &str = "83cee4db03dec50a35f767881c399a7e917ab6e5b68b6374fdd186e001cf7e6a";
const TITLES_SHA256: &str = "b0e3be1f468939ef0d57a7a924f74abe8e296b679b24e3bbda69fdcfe0346f3f";

fn calibrate_fixture<'a>(
    raw: &'a str,
    expected_rows: usize,
    expected_fields: usize,
    expected_sha256: &str,
) -> Result<Vec<Vec<&'a str>>, String> {
    let digest = sha256_hex(&normalize_lf(raw));
    if digest != expected_sha256 {
        return Err(format!(
            "fixture SHA-256 mismatch: got {digest}, expected {expected_sha256}"
        ));
    }
    let rows: Vec<Vec<&'a str>> = raw
        .lines()
        .map(|line| line.split('|').collect::<Vec<_>>())
        .collect();
    if rows.len() != expected_rows {
        return Err(format!(
            "fixture row count mismatch: got {}, expected {expected_rows}",
            rows.len()
        ));
    }
    for (idx, row) in rows.iter().enumerate() {
        if row.len() != expected_fields {
            return Err(format!(
                "fixture row {idx} field count mismatch: got {}, expected {expected_fields}",
                row.len()
            ));
        }
    }
    Ok(rows)
}

#[test]
fn test_23_golden_fixture_calibration_and_tamper_guards() {
    let rows = calibrate_fixture(DATA, 744, 16, GOLDEN_SHA256)
        .expect("canonical LF golden fixture must calibrate");
    assert_eq!(rows.len(), 744);
    for (idx, f) in rows.iter().enumerate() {
        let format: u32 = f[0].parse().unwrap();
        assert!(format == 0 || format == 1, "row {idx} format");
        let stroke_count: usize = f[1].parse().unwrap();
        let segment_count: usize = f[2].parse().unwrap();
        let counts = ints(f[8]);
        let closed = ints(f[9]);
        let rgb = doubles(f[10]);
        let widths = doubles(f[11]);
        let bz = doubles(f[12]);
        let lens = ints(f[13]);
        assert_eq!(counts.len(), stroke_count, "row {idx} counts");
        assert_eq!(closed.len(), stroke_count, "row {idx} closed");
        assert_eq!(rgb.len(), 3 * stroke_count, "row {idx} rgb");
        assert_eq!(widths.len(), stroke_count, "row {idx} widths");
        assert_eq!(lens.len(), stroke_count, "row {idx} layer_lengths");
        assert_eq!(
            counts.iter().sum::<i64>() as usize,
            segment_count,
            "row {idx} segment_count"
        );
        assert_eq!(bz.len(), 8 * segment_count, "row {idx} beziers");
    }

    // Truncated copy (drop last row) must fail calibration.
    let truncated: String = DATA.lines().take(743).collect::<Vec<_>>().join("\n") + "\n";
    assert!(calibrate_fixture(&truncated, 744, 16, GOLDEN_SHA256).is_err());

    // Edited copy (flip first character) must fail calibration.
    let mut edited = DATA.to_string();
    let replacement = if edited.starts_with('0') { "1" } else { "0" };
    edited.replace_range(0..1, replacement);
    assert!(calibrate_fixture(&edited, 744, 16, GOLDEN_SHA256).is_err());
}

#[test]
fn test_23_title_fixture_calibration_and_exact_bytes() {
    let rows = calibrate_fixture(TITLES_DATA, 6, 3, TITLES_SHA256)
        .expect("canonical LF title fixture must calibrate");
    assert_eq!(rows.len(), 6);

    // Truncated copy (drop last row) must fail calibration.
    let truncated: String = TITLES_DATA.lines().take(5).collect::<Vec<_>>().join("\n") + "\n";
    assert!(calibrate_fixture(&truncated, 6, 3, TITLES_SHA256).is_err());

    // Edited copy (flip one byte) must fail calibration.
    let mut edited = TITLES_DATA.to_string();
    let replacement = if edited.starts_with('4') { "5" } else { "4" };
    edited.replace_range(0..1, replacement);
    assert!(calibrate_fixture(&edited, 6, 3, TITLES_SHA256).is_err());

    let expected_titles: [&[u8]; 6] = [
        b"/Title (A(B))",
        b"/Title (a\\b)",
        b"/Title (\\(abc\\))",
        b"/Title ()",
        b"/Title (abc\xe9\\(\\))",
        b"/Title (A\\(B)C)",
    ];
    for (idx, f) in rows.iter().enumerate() {
        let lengths = ints(f[0]);
        let title = hex(f[1]);
        let expected = hex(f[2]);
        assert_eq!(
            lengths.iter().sum::<i64>() as usize,
            title.len(),
            "title row {idx} atom lengths must sum to title byte length"
        );
        let mut req = empty();
        req.title = bs(&title);
        req.title_parts = is(&lengths);
        let out = unsafe {
            let mut handle = ptr::null_mut();
            assert_eq!(
                narwhal_pure_core_vector_encode_v1(&req, &mut handle),
                0,
                "title row {idx}"
            );
            let n = narwhal_pure_core_vector_len_v1(handle);
            assert_eq!(n, expected.len(), "title row {idx} byte length");
            let mut buf = vec![0u8; n];
            let mut written = 0;
            assert_eq!(
                narwhal_pure_core_vector_copy_v1(handle, buf.as_mut_ptr(), n, &mut written),
                0,
                "title row {idx}"
            );
            narwhal_pure_core_vector_free_v1(handle);
            assert_eq!(written, n, "title row {idx} written");
            buf
        };
        assert_eq!(out, expected, "title row {idx} exact PDF byte identity");
        assert!(
            out.windows(expected_titles[idx].len())
                .any(|w| w == expected_titles[idx]),
            "title row {idx} literal /Title atom"
        );
        let mediabox = b"/MediaBox [0 0 595.2756 841.8898]";
        assert!(
            out.windows(mediabox.len()).any(|w| w == mediabox),
            "title row {idx} A4 MediaBox"
        );
        let (n_objs, offs, startxref) = parse_xref(&out);
        assert_eq!(n_objs, 6, "title row {idx} xref count");
        assert_eq!(&out[startxref..startxref + 4], b"xref");
        for (objnum, off) in &offs {
            let marker = format!("{objnum} 0 obj");
            assert_eq!(&out[*off..*off + marker.len()], marker.as_bytes());
        }
    }
}

#[test]
fn test_23_svg_unicode_layer_escape_and_unicode_unit_precision() {
    let bz = [[0.0, 0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0]];
    let svg = encode_doc(
        false,
        &[
            TestStroke {
                beziers: &bz,
                closed: false,
                rgb: [0.0, 0.0, 0.0],
                width_mm: 0.25,
                layer: "Ω & <\"é\">",
            },
            TestStroke {
                beziers: &bz,
                closed: true,
                rgb: [1.0, 0.5, 0.0],
                width_mm: 0.5,
                layer: "Second",
            },
        ],
        210.0,
        297.0,
        "",
        Some(("微米", 0.001, 13)),
    );
    let text = std::str::from_utf8(&svg).expect("valid UTF-8 SVG");
    assert!(text.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<svg "));
    assert!(text.ends_with("</svg>\n"));
    assert!(text.contains(r#"width="210000.0000000000000微米""#));
    assert!(text.contains(r#"height="297000.0000000000000微米""#));
    assert!(text.contains(r#"viewBox="0 0 210000.0000000000000 297000.0000000000000""#));
    assert!(text.contains(
        r#"d="M 0.0000000000000 297000.0000000000000 C 1000.0000000000000 295000.0000000000000 3000.0000000000000 293000.0000000000000 5000.0000000000000 291000.0000000000000""#
    ));
    assert!(text.contains(r#"stroke="rgb(0,0,0)" stroke-width="250.0000000000000""#));
    assert!(text.contains(r#"stroke="rgb(255,128,0)" stroke-width="500.0000000000000""#));
    let g0 = text
        .find(r#"<g id="layer-0" inkscape:groupmode="layer" inkscape:label="Ω &amp; &lt;&quot;é&quot;&gt;">"#)
        .expect("escaped Unicode layer-0");
    let g1 = text
        .find(r#"<g id="layer-1" inkscape:groupmode="layer" inkscape:label="Second">"#)
        .expect("layer-1");
    assert!(g0 < g1, "SVG layers must appear in first-seen order");
}
