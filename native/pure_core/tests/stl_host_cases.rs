//! STL file-format, round-trip, normal, degeneracy and refusal cases retired
//! from `spike/test_stl_writer.py` and computational checks from
//! `spike/test_native_stl.py`.

use narwhal_pure_core::stl::*;

const TRIANGLE: [f64; 9] = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];

/// A 0..1 cube as 12 triangles, wound CCW seen from outside.
const UNIT_CUBE: [f64; 12 * 9] = [
    // +z
    0.0, 0.0, 1.0, 1.0, 0.0, 1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 0.0, 1.0, 1.0,
    // -z
    1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0, 1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0,
    // +x
    1.0, 0.0, 0.0, 1.0, 1.0, 0.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 0.0, 1.0, 1.0, 0.0, 0.0,
    // -x
    0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0, 1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0,
    // +y
    1.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 0.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 0.0,
    // -y
    0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 1.0, 1.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0,
];

fn encode_stl(coords: &[f64], binary: bool, name: &[u8]) -> Vec<u8> {
    let count = coords.len() / 9;
    let size = unsafe {
        narwhal_pure_core_stl_size_owned(
            coords.as_ptr(),
            count,
            name.as_ptr(),
            name.len(),
            u8::from(binary),
        )
    };
    assert!(size >= 0, "unexpected size status {size}");
    let mut out = vec![0u8; size as usize];
    let rc = unsafe {
        narwhal_pure_core_stl_encode_owned(
            coords.as_ptr(),
            count,
            name.as_ptr(),
            name.len(),
            u8::from(binary),
            out.as_mut_ptr(),
            out.len(),
        )
    };
    assert_eq!(rc, 0);
    out
}

fn decode_stl_file(data: &[u8], mode: u8) -> Result<Vec<f64>, (i64, [i64; 3])> {
    let mut diag = [0i64; 3];
    let n = unsafe {
        narwhal_pure_core_stl_file_size(data.as_ptr(), data.len(), mode, diag.as_mut_ptr())
    };
    if n < 0 {
        return Err((n, diag));
    }
    let mut out = vec![0.0f64; n as usize];
    let rc = unsafe {
        narwhal_pure_core_stl_file_decode(
            data.as_ptr(),
            data.len(),
            mode,
            out.as_mut_ptr(),
            out.len(),
        )
    };
    assert_eq!(rc, 0);
    Ok(out)
}

fn f32_close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-6 * (1.0 + b.abs())
}

#[test]
fn binary_unit_cube_size_header_and_solid_prefix_fallback() {
    let data = encode_stl(&UNIT_CUBE, true, b"Narwhal 3D");
    assert_eq!(data.len(), 84 + 12 * 50);

    let header = &data[..80];
    assert_eq!(header.trim_ascii_end(), b"Narwhal 3D");
    assert!(!header.trim_ascii_start().starts_with(b"solid"));

    // A binary name starting with `solid` must fall back to `Narwhal 3D`.
    let fallback = encode_stl(&UNIT_CUBE, true, b"solid cube");
    assert_eq!(fallback.len(), 84 + 12 * 50);
    assert_eq!(fallback[..80].trim_ascii_end(), b"Narwhal 3D");
    assert!(!fallback[..80].trim_ascii_start().starts_with(b"solid"));
}

#[test]
fn binary_unit_cube_round_trip_and_outward_normals() {
    let data = encode_stl(&UNIT_CUBE, true, b"Narwhal 3D");
    let got = decode_stl_file(&data, 0).expect("binary cube decode");
    assert_eq!(got.len(), UNIT_CUBE.len());
    for (g, w) in got.iter().zip(UNIT_CUBE.iter()) {
        assert!(f32_close(*g, *w), "got={g} want={w}");
    }

    let count = u32::from_le_bytes(data[80..84].try_into().unwrap()) as usize;
    assert_eq!(count, 12);
    let (cx, cy, cz) = (0.5f64, 0.5f64, 0.5f64);
    for i in 0..count {
        let off = 84 + i * 50;
        let read_f32 = |at: usize| f32::from_le_bytes(data[at..at + 4].try_into().unwrap()) as f64;
        let (nx, ny, nz) = (read_f32(off), read_f32(off + 4), read_f32(off + 8));
        let v: Vec<f64> = (0..9).map(|k| read_f32(off + 12 + k * 4)).collect();
        let fx = (v[0] + v[3] + v[6]) / 3.0;
        let fy = (v[1] + v[4] + v[7]) / 3.0;
        let fz = (v[2] + v[5] + v[8]) / 3.0;
        let dot = (fx - cx) * nx + (fy - cy) * ny + (fz - cz) * nz;
        assert!(dot > 0.0, "facet {i} normal not outward: dot={dot}");
    }
}

#[test]
fn ascii_unit_cube_round_trip_and_solid_delimiters() {
    let data = encode_stl(&UNIT_CUBE, false, b"Narwhal 3D");
    let text = std::str::from_utf8(&data).expect("ASCII STL is UTF-8");
    assert!(text.starts_with("solid Narwhal 3D\n"));
    assert_eq!(text.trim_end().lines().last(), Some("endsolid Narwhal 3D"));

    let got = decode_stl_file(&data, 0).expect("ASCII cube decode");
    assert_eq!(got.len(), UNIT_CUBE.len());
    for (g, w) in got.iter().zip(UNIT_CUBE.iter()) {
        assert!(f32_close(*g, *w), "got={g} want={w}");
    }
}

#[test]
fn degenerate_zero_area_triangle_is_kept_with_zero_normal() {
    let deg = [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    let data = encode_stl(&deg, true, b"Narwhal 3D");
    assert_eq!(data.len(), 84 + 50);
    assert_eq!(u32::from_le_bytes(data[80..84].try_into().unwrap()), 1);
    let nx = f32::from_le_bytes(data[84..88].try_into().unwrap());
    let ny = f32::from_le_bytes(data[88..92].try_into().unwrap());
    let nz = f32::from_le_bytes(data[92..96].try_into().unwrap());
    assert_eq!((nx, ny, nz), (0.0, 0.0, 0.0));

    let got = decode_stl_file(&data, 0).expect("degenerate triangle decode");
    assert_eq!(got.len(), 9);
    assert_eq!(got, deg);
}

#[test]
fn binary_truncation_and_facet_count_mismatch_are_rejected() {
    let full = encode_stl(&UNIT_CUBE, true, b"Narwhal 3D");

    // 80 bytes: facet count is missing -> explicit binary mode must reject.
    let (rc, diag) = decode_stl_file(&full[..80], 1).unwrap_err();
    assert_eq!(rc, -20);
    assert_eq!(diag, [-20, 0, 0]);

    // Drop one facet: count still says 12, file is short by 50 bytes.
    let (rc, diag) = decode_stl_file(&full[..full.len() - 50], 1).unwrap_err();
    assert_eq!(rc, -21);
    assert_eq!(diag, [-21, 12, 84 + 12 * 50]);
}

#[test]
fn incomplete_ascii_facets_are_rejected_and_complete_facet_reads_back() {
    // Unclosed facet.
    let bad1 = b"solid cube\n  facet normal 0 0 1\n    vertex 0 0 0\nendsolid cube\n";
    let (rc, _) = decode_stl_file(bad1, 2).unwrap_err();
    assert_eq!(rc, -10);

    // 2-vertex facet.
    let bad2 = b"solid cube\n  facet normal 0 0 1\n    vertex 0 0 0\n    vertex 1 0 0\n  endfacet\nendsolid cube\n";
    let (rc, diag) = decode_stl_file(bad2, 2).unwrap_err();
    assert_eq!(rc, -15);
    assert_eq!(diag[1], 2);

    // Complete facet without outer loop (legacy ASCII compatibility).
    let good = b"solid cube\n  facet normal 0 0 1\n    vertex 0 0 0\n    vertex 1 0 0\n    vertex 0 1 0\n  endfacet\nendsolid cube\n";
    let got = decode_stl_file(good, 2).expect("complete ASCII facet");
    assert_eq!(got, TRIANGLE);
}

// Independent single-triangle fixtures retired from `spike/test_native_stl.py`.
const INDEPENDENT_ASCII: &[u8] = b"solid Narwhal 3D\n  facet normal 0 0 1\n  outer loop\n    vertex 0 0 0\n    vertex 1 0 0\n    vertex 0 1 0\n  endloop\n  endfacet\nendsolid Narwhal 3D\n";
const INDEPENDENT_ASCII_LEN: usize = 143;
const INDEPENDENT_ASCII_LINES: usize = 9;
const INDEPENDENT_ASCII_FNV1A: u64 = 0xa7e9_c81f_2f6b_8dcd;
const INDEPENDENT_BINARY_LEN: usize = 134;
const INDEPENDENT_BINARY_FNV1A: u64 = 0xa2ce_cd54_483d_21f3;

fn fnv1a_64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

fn normalize_crlf(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
            out.push(b'\n');
            i += 2;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

fn independent_binary_fixture() -> Vec<u8> {
    let mut data = Vec::with_capacity(INDEPENDENT_BINARY_LEN);
    data.extend_from_slice(b"Narwhal 3D");
    data.resize(80, b' ');
    data.extend_from_slice(&1u32.to_le_bytes());
    for value in [
        0.0f32, 0.0, 1.0, // outward normal
        0.0, 0.0, 0.0, // v0
        1.0, 0.0, 0.0, // v1
        0.0, 1.0, 0.0, // v2
    ] {
        data.extend_from_slice(&value.to_le_bytes());
    }
    data.extend_from_slice(&0u16.to_le_bytes());
    data
}

fn verify_fixture_calibration(ascii: &[u8], binary: &[u8]) -> Result<(), &'static str> {
    let normalized_ascii = normalize_crlf(ascii);
    if normalized_ascii.len() != INDEPENDENT_ASCII_LEN {
        return Err("ascii byte length mismatch");
    }
    let text = std::str::from_utf8(&normalized_ascii).map_err(|_| "ascii not utf-8")?;
    if text.lines().count() != INDEPENDENT_ASCII_LINES {
        return Err("ascii line count mismatch");
    }
    if !text.starts_with("solid Narwhal 3D\n") || !text.ends_with("endsolid Narwhal 3D\n") {
        return Err("ascii solid delimiter schema mismatch");
    }
    if fnv1a_64(&normalized_ascii) != INDEPENDENT_ASCII_FNV1A {
        return Err("ascii FNV-1a hash mismatch");
    }
    if binary.len() != INDEPENDENT_BINARY_LEN {
        return Err("binary byte length mismatch");
    }
    if !binary[..80].starts_with(b"Narwhal 3D") || !binary[10..80].iter().all(|b| *b == b' ') {
        return Err("binary header schema mismatch");
    }
    let count = u32::from_le_bytes(binary[80..84].try_into().map_err(|_| "count slice")?);
    if count != 1 {
        return Err("binary facet count mismatch");
    }
    let attr = u16::from_le_bytes(binary[132..134].try_into().map_err(|_| "attr slice")?);
    if attr != 0 {
        return Err("binary attribute count mismatch");
    }
    if fnv1a_64(binary) != INDEPENDENT_BINARY_FNV1A {
        return Err("binary FNV-1a hash mismatch");
    }
    Ok(())
}

#[test]
fn test_21_independent_ascii_and_binary_literal_decode_and_encode() {
    let binary = independent_binary_fixture();
    verify_fixture_calibration(INDEPENDENT_ASCII, &binary).expect("independent fixtures calibrate");

    // Prove calibration catches both truncation and single-byte edits.
    assert!(
        verify_fixture_calibration(&INDEPENDENT_ASCII[..INDEPENDENT_ASCII.len() - 1], &binary)
            .is_err()
    );
    let mut edited_ascii = INDEPENDENT_ASCII.to_vec();
    edited_ascii[33] = b'2';
    assert!(verify_fixture_calibration(&edited_ascii, &binary).is_err());
    assert!(verify_fixture_calibration(INDEPENDENT_ASCII, &binary[..binary.len() - 1]).is_err());
    let mut edited_binary = binary.clone();
    edited_binary[95] ^= 0x80;
    assert!(verify_fixture_calibration(INDEPENDENT_ASCII, &edited_binary).is_err());

    // Decode independent literal bytes directly (never encode-then-decode).
    assert_eq!(decode_stl_file(&binary, 0).expect("auto binary"), TRIANGLE);
    assert_eq!(
        decode_stl_file(&binary, 1).expect("explicit binary"),
        TRIANGLE
    );
    assert_eq!(
        decode_stl_file(INDEPENDENT_ASCII, 0).expect("auto ascii"),
        TRIANGLE
    );
    assert_eq!(
        decode_stl_file(INDEPENDENT_ASCII, 2).expect("explicit ascii"),
        TRIANGLE
    );

    // Encode known CCW triangle and assert literal outward normals before full byte equality.
    let encoded_binary = encode_stl(&TRIANGLE, true, b"Narwhal 3D");
    assert_eq!(encoded_binary.len(), INDEPENDENT_BINARY_LEN);
    let nx = f32::from_le_bytes(encoded_binary[84..88].try_into().unwrap());
    let ny = f32::from_le_bytes(encoded_binary[88..92].try_into().unwrap());
    let nz = f32::from_le_bytes(encoded_binary[92..96].try_into().unwrap());
    assert_eq!(
        (nx, ny, nz),
        (0.0, 0.0, 1.0),
        "binary outward normal must be +Z"
    );
    assert_eq!(encoded_binary, binary);

    let encoded_ascii = encode_stl(&TRIANGLE, false, b"Narwhal 3D");
    let encoded_text = std::str::from_utf8(&encoded_ascii).expect("encoded ASCII is UTF-8");
    assert!(
        encoded_text.contains("  facet normal 0 0 1\n"),
        "ASCII outward normal must be literal `0 0 1`, got:\n{encoded_text}"
    );
    assert_eq!(encoded_ascii, INDEPENDENT_ASCII);
}

#[test]
fn test_21_facet_normal_outward_and_zero_area_literal_contract() {
    let mut n = [f64::NAN; 3];
    assert_eq!(
        unsafe { narwhal_pure_core_stl_normal(TRIANGLE.as_ptr(), n.as_mut_ptr()) },
        0
    );
    assert_eq!(
        n,
        [0.0, 0.0, 1.0],
        "CCW XY triangle must have literal +Z normal"
    );

    let reversed = [0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0];
    assert_eq!(
        unsafe { narwhal_pure_core_stl_normal(reversed.as_ptr(), n.as_mut_ptr()) },
        0
    );
    assert_eq!(
        n,
        [0.0, 0.0, -1.0],
        "CW XY triangle must have literal -Z normal"
    );

    let deg = [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    assert_eq!(
        unsafe { narwhal_pure_core_stl_normal(deg.as_ptr(), n.as_mut_ptr()) },
        0
    );
    assert_eq!(
        n,
        [0.0, 0.0, 0.0],
        "zero-area triangle must produce zero normal"
    );

    let ascii_deg = encode_stl(&deg, false, b"Narwhal 3D");
    let text = std::str::from_utf8(&ascii_deg).expect("ASCII degenerate is UTF-8");
    assert!(text.contains("  facet normal 0 0 0\n"));
    assert_eq!(
        decode_stl_file(&ascii_deg, 2).expect("degenerate ASCII decode"),
        deg
    );
}
