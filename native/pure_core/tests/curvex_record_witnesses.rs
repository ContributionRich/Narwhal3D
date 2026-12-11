//! Frozen witness pairs for `narwhal_pure_core_curve_curve_record_hits`.
//!
//! These are the pairs `native_intersect._polyline_witnesses()` used to build at runtime
//! (zigzag x cubic, closed quad x zigzag, a polyline split a hair short of a break,
//! LineCurves on shifted domains, four line crossings, and mixed PolyCurves). Each row
//! holds both curves' openNURBS `Encode()` records and the hits the SDK's own Python
//! recursion (`_dedupe(_subdivide(a, b, tol, 0, 40))` on rhino3dm 8.35.0, Linux x86_64)
//! returned, bit for bit. The runtime check that recomputed them in Python is retired:
//! the export must keep giving exactly these bits.
use narwhal_pure_core::curvex::narwhal_pure_core_curve_curve_record_hits;

struct Witness {
    a: Vec<u8>,
    b: Vec<u8>,
    tol: f64,
    depth: usize,
    hits: Vec<u8>,
}

fn decode_hex(hex: &str) -> Vec<u8> {
    if hex == "-" {
        return Vec::new();
    }
    assert_eq!(hex.len() % 2, 0);
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

fn witnesses() -> Vec<Witness> {
    include_str!("fixtures/curvex_record_witnesses_linux.tsv")
        .lines()
        .filter(|line| !line.starts_with('#') && !line.is_empty())
        .map(|line| {
            let f: Vec<&str> = line.split('\t').collect();
            assert_eq!(f.len(), 5, "{line}");
            Witness {
                a: decode_hex(f[0]),
                b: decode_hex(f[1]),
                tol: f64::from_le_bytes(decode_hex(f[2]).try_into().unwrap()),
                depth: f[3].parse().unwrap(),
                hits: decode_hex(f[4]),
            }
        })
        .collect()
}

fn record_hits(a: &[u8], b: &[u8], tol: f64, depth: usize) -> Vec<u8> {
    let mut out = vec![0.0_f64; 5 * 64];
    let mut count = 0_usize;
    let code = unsafe {
        narwhal_pure_core_curve_curve_record_hits(
            a.as_ptr(),
            a.len(),
            b.as_ptr(),
            b.len(),
            tol,
            depth,
            out.as_mut_ptr(),
            64,
            &mut count,
        )
    };
    assert_eq!(code, 0, "export refused a witness pair");
    out[..5 * count]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect()
}

#[test]
fn every_witness_pair_is_frozen() {
    let all = witnesses();
    assert_eq!(all.len(), 13, "the 13 retired runtime witness pairs");
    let total: usize = all.iter().map(|w| w.hits.len() / 40).sum();
    assert_eq!(total, 18, "frozen hit count");
    assert!(all.iter().all(|w| w.hits.len() % 40 == 0));
}

#[test]
fn record_hits_match_the_sdk_recursion_bit_for_bit() {
    for (i, w) in witnesses().iter().enumerate() {
        let got = record_hits(&w.a, &w.b, w.tol, w.depth);
        assert!(
            got == w.hits,
            "witness pair {i}: hits differ from the frozen SDK bits"
        );
    }
}
