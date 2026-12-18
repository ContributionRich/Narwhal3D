//! Display-only polygon preview ops 12 (star) and 13 (edge-polygon frame) of the
//! preview sampler, replayed through the C ABI against bits captured once from the
//! retired CPython 3.13 `preview._variant_preview` star branch and
//! `preview.preview_polygon` edge branch (Linux glibc libm; 380,000 randomized
//! cases on random CPlanes matched end to end before the Python was deleted).
mod portable;

use narwhal_pure_core::detmath::DetMath;
use narwhal_pure_core::preview_primitives::{
    narwhal_pure_core_preview_sample_v1 as sample, Metadata,
};

fn hex_list(field: &str) -> Vec<u64> {
    field
        .split(',')
        .filter(|v| !v.is_empty())
        .map(|v| u64::from_str_radix(v, 16).unwrap())
        .collect()
}

fn run(op: u32, d: &[f64], n: usize, flags: u32, cap: usize) -> (i32, Metadata, Vec<f64>) {
    let mut out = vec![-7.0; cap.max(1)];
    let mut meta = Metadata::default();
    let code = unsafe {
        sample(
            op,
            d.as_ptr(),
            d.len(),
            n,
            flags,
            out.as_mut_ptr(),
            cap,
            &mut meta,
        )
    };
    (code, meta, out)
}

#[test]
fn polygons_match_retired_python_bits_through_c_abi() {
    let mut seen = [0usize; 2];
    // The original capture plus the portable-math overrides (fixtures/PORTABLE_MATH.md).
    for line in portable::apply_keyed(
        include_str!("data/preview_polygon_frozen.tsv"),
        include_str!("data/preview_polygon_frozen.portable"),
        '\t',
        4,
    ) {
        if line.starts_with('#') {
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        let (op, n, flags): (u32, usize, u32) = (
            f[0].parse().unwrap(),
            f[1].parse().unwrap(),
            f[2].parse().unwrap(),
        );
        let d: Vec<f64> = hex_list(f[3]).into_iter().map(f64::from_bits).collect();
        let lengths: Vec<usize> = f[4]
            .split(',')
            .filter(|v| !v.is_empty())
            .map(|v| v.parse().unwrap())
            .collect();
        let bits = hex_list(f[5]);
        let (code, meta, out) = run(op, &d, n, flags, bits.len());
        assert_eq!(code, 0, "op {op} data {d:?}");
        assert_eq!(&meta.lengths[..meta.rows], &lengths[..]);
        assert_eq!(meta.values, bits.len());
        let got: Vec<u64> = out[..bits.len()].iter().map(|v| v.to_bits()).collect();
        assert_eq!(got, bits, "op {op} sides {n} flags {flags} data {d:?}");
        seen[(op - 12) as usize] += 1;
    }
    assert_eq!(seen, [68, 34]);
}

#[test]
fn star_and_edge_polygon_shapes_and_refusals() {
    // Stage 1: the live pentagon through (2, 0); every vertex at radius 2.
    let d = [0., 0., 2., 0., 1., 1.];
    let (code, meta, out) = run(12, &d, 5, 1, 18);
    assert_eq!((code, meta.rows, meta.lengths[0]), (0, 1, 6));
    for p in out.chunks_exact(3) {
        assert!((p[0].dhypot(p[1]) - 2.0).abs() < 1e-12 && p[2] == 0.0);
    }
    // Stage 2: 11 vertices alternating radius 2 and the cursor's radius sqrt(2).
    let (code, meta, out) = run(12, &d, 5, 2, 33);
    assert_eq!((code, meta.lengths[0]), (0, 11));
    for (k, p) in out.chunks_exact(3).enumerate() {
        let r = if k % 2 == 0 { 2.0 } else { 2f64.sqrt() };
        assert!((p[0].dhypot(p[1]) - r).abs() < 1e-12);
    }
    // A vanishing outer radius draws nothing.
    let (code, meta, _) = run(12, &[1., 1., 1., 1., 0., 0.], 5, 2, 33);
    assert_eq!((code, meta.rows), (0, 0));
    // Square on the edge (0,0)-(2,0): centre (1, 1) to the left, circumradius sqrt(2).
    let (code, meta, out) = run(13, &[0., 0., 3., 2., 0., 1.], 4, 0, 6);
    assert_eq!((code, meta.rows), (0, 1));
    assert!((out[0] - 1.0).abs() < 1e-12 && (out[1] - 1.0).abs() < 1e-12 && out[2] == 3.0);
    assert!((out[3] - 2f64.sqrt()).abs() < 1e-12);
    // Flip puts the centre on the right.
    let (_, _, out) = run(13, &[0., 0., 3., 2., 0., -1.], 4, 0, 6);
    assert!((out[1] + 1.0).abs() < 1e-12);
    let (code, meta, _) = run(13, &[1., 1., 0., 1., 1., 1.], 4, 0, 6);
    assert_eq!((code, meta.rows), (0, 0));
    for (op, d, n, flags) in [
        (12, [0., 0., 1., 0., 0., 0.], 5, 0),
        (12, [0., 0., 1., 0., 0., 0.], 5, 3),
        (13, [0., 0., 0., 1., 0., 1.], 2, 0),
        (13, [0., 0., 0., 1., 0., 0.5], 4, 0),
        (13, [0., 0., 0., 1., 0., 1.], 4, 1),
    ] {
        let (code, meta, _) = run(op, &d, n, flags, 64);
        assert_eq!(
            (code, meta),
            (-2, Metadata::default()),
            "op {op} n {n} flags {flags}"
        );
    }
}
