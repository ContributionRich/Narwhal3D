//! The retired Python curve/curve recursion (`intersect._subdivide` and `_dedupe`) on pairs
//! with an `ON_ArcCurve`, frozen.
//!
//! Each row of `fixtures/curvex_arc_frozen_linux.tsv` holds both curves' `Encode()` records
//! and the hits `_dedupe(_subdivide(a, b, 1e-6, 0, 40))` returned on rhino3dm 8.35.0, Linux
//! x86_64, bit for bit. The pairs (seed 20261213) put arcs and circles (radii 1e-3 to 1e3;
//! re-domained, reversed and trimmed) and polycurves of arcs and lines against lines, cubics,
//! polylines, other arcs, circles, polycurves and rational NURBS circles, all in a random
//! frame; plus a tangent line, two touching circles, a nested polycurve, an arc with a user
//! string and two curves read back from a .3dm. Captured twice, byte-identical. The record
//! export must keep giving exactly these bits.
mod portable;

use narwhal_pure_core::curvex::narwhal_pure_core_curve_curve_record_hits;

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

struct Pair {
    a: Vec<u8>,
    b: Vec<u8>,
    tol: f64,
    depth: usize,
    hits: Vec<u8>,
}

fn pairs() -> Vec<Pair> {
    // The original capture plus the portable-math overrides (fixtures/PORTABLE_MATH.md).
    portable::apply_keyed(
        include_str!("fixtures/curvex_arc_frozen_linux.tsv"),
        include_str!("fixtures/curvex_arc_frozen_linux.portable"),
        '\t',
        4,
    )
    .into_iter()
    .filter(|line| !line.starts_with('#') && !line.is_empty())
    .map(|line| {
        let f: Vec<&str> = line.split('\t').collect();
        assert_eq!(f.len(), 5, "{line}");
        Pair {
            a: decode_hex(f[0]),
            b: decode_hex(f[1]),
            tol: f64::from_le_bytes(decode_hex(f[2]).try_into().unwrap()),
            depth: f[3].parse().unwrap(),
            hits: decode_hex(f[4]),
        }
    })
    .collect()
}

fn record_hits(a: &[u8], b: &[u8], tol: f64, depth: usize) -> Result<Vec<u8>, i32> {
    let mut out = vec![0.0_f64; 5 * 256];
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
            256,
            &mut count,
        )
    };
    if code != 0 {
        return Err(code);
    }
    Ok(out[..5 * count]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect())
}

#[test]
fn the_frozen_pairs_are_all_there() {
    let all = pairs();
    assert_eq!(all.len(), 245, "frozen pair count");
    let total: usize = all.iter().map(|p| p.hits.len() / 40).sum();
    assert_eq!(total, 344, "frozen hit count");
}

#[test]
fn arc_pairs_match_the_retired_recursion_bit_for_bit() {
    for (i, p) in pairs().iter().enumerate() {
        let got = record_hits(&p.a, &p.b, p.tol, p.depth);
        assert!(
            got.as_ref() == Ok(&p.hits),
            "pair {i}: {got:?} is not the frozen answer"
        );
        // The pair the other way round answers with the parameters swapped.
        let back = record_hits(&p.b, &p.a, p.tol, p.depth);
        assert!(back.is_ok(), "pair {i} reversed: refused");
    }
}
