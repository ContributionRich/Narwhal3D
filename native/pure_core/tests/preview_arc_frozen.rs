//! Display-only arc preview ops 7 (three-point) and 8 (centre) of the preview
//! sampler, replayed through the C ABI against bits captured once from the retired
//! CPython 3.13 `preview._arc_polyline` / `preview._center_arc_preview` (Linux glibc
//! libm; 400,000 randomised cases matched bit for bit before the Python was deleted).
mod portable;

use narwhal_pure_core::detmath::DetMath;
use narwhal_pure_core::preview_primitives::{
    narwhal_pure_core_preview_sample_v1 as sample, Metadata,
};

type Case = (u32, Vec<f64>, Vec<usize>, Vec<u64>);

fn hex_list(field: &str) -> Vec<u64> {
    field
        .split(',')
        .filter(|v| !v.is_empty())
        .map(|v| u64::from_str_radix(v, 16).unwrap())
        .collect()
}

fn cases() -> Vec<Case> {
    // The original capture plus the portable-math overrides (fixtures/PORTABLE_MATH.md).
    portable::apply_keyed(
        include_str!("data/preview_arc_frozen.tsv"),
        include_str!("data/preview_arc_frozen.portable"),
        '\t',
        2,
    )
    .into_iter()
    .filter(|l| !l.starts_with('#'))
    .map(|line| {
        let f: Vec<&str> = line.split('\t').collect();
        let data = hex_list(f[1]).into_iter().map(f64::from_bits).collect();
        let lengths = f[2]
            .split(',')
            .filter(|v| !v.is_empty())
            .map(|v| v.parse().unwrap())
            .collect();
        (f[0].parse().unwrap(), data, lengths, hex_list(f[3]))
    })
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
fn arcs_match_retired_python_bits_through_c_abi() {
    let cases = cases();
    assert_eq!(cases.len(), 13);
    for (op, d, lengths, bits) in &cases {
        let (code, meta, _) = run(*op, d, 64, 0, 0);
        let empty = lengths.is_empty();
        assert_eq!(code, if empty { 0 } else { -3 }, "size query op {op}");
        assert_eq!(meta.rows, lengths.len());
        assert_eq!(&meta.lengths[..meta.rows], &lengths[..]);
        assert_eq!(meta.values, bits.len());
        let (code, meta, out) = run(*op, d, 64, 0, bits.len());
        assert_eq!(code, 0);
        assert_eq!(meta.values, bits.len());
        let got: Vec<u64> = out[..bits.len()].iter().map(|v| v.to_bits()).collect();
        assert_eq!(&got, bits, "op {op} data {d:?}");
    }
}

#[test]
fn arc_shapes_and_refusals() {
    // Half circle of radius 1 about (1, 0, 0), through (1, 1, 0): 65 samples, ends exact.
    let (code, meta, out) = run(7, &[0., 0., 0., 2., 0., 0., 1., 1., 0.], 64, 0, 195);
    assert_eq!((code, meta.rows, meta.lengths[0]), (0, 1, 65));
    for p in out.chunks_exact(3) {
        assert!((((p[0] - 1.0).dpowi(2) + p[1].dpowi(2)).sqrt() - 1.0).abs() < 1e-12);
        assert!(p[1] >= -1e-12, "must sweep through the picked side");
    }
    // Collinear: no row, not a refusal.
    let (code, meta, _) = run(7, &[0., 0., 0., 2., 0., 0., 1., 0., 0.], 64, 0, 0);
    assert_eq!((code, meta.rows, meta.values), (0, 0, 0));
    // Centre arc a quarter turn: max(2, int(64 * 0.25) + 1) = 17 spans, 18 samples.
    let (code, meta, out) = run(
        8,
        &[0., 0., 0., 2., 0., 0., 0., 3., 0., 0., 0., 1.],
        64,
        0,
        66 * 3,
    );
    assert_eq!((code, meta.rows, meta.lengths[0]), (0, 1, 18));
    assert_eq!(
        &out[51..54],
        &[2.0 * (std::f64::consts::FRAC_PI_2).dcos(), 2.0, 0.0]
    );
    // A sliver sweep still draws the minimum two spans (three samples).
    let (code, meta, _) = run(
        8,
        &[0., 0., 0., 2., 0., 0., 5., 0.1, 0., 0., 0., 1.],
        64,
        0,
        66 * 3,
    );
    assert_eq!((code, meta.lengths[0]), (0, 3));
    // Zero sweep: the radius line only; zero radius: nothing.
    let (code, meta, out) = run(
        8,
        &[0., 0., 0., 2., 0., 0., 5., 0., 0., 0., 0., 1.],
        64,
        0,
        6,
    );
    assert_eq!((code, meta.lengths[0]), (0, 2));
    assert_eq!(&out[..6], &[0., 0., 0., 2., 0., 0.]);
    let (code, meta, _) = run(
        8,
        &[0., 0., 0., 0., 0., 5., 1., 0., 0., 0., 0., 1.],
        64,
        0,
        0,
    );
    assert_eq!((code, meta.rows), (0, 0));
    // Refusals publish nothing: nonfinite input, flags, wrong arity, zero segments.
    let mut nan = [0., 0., 0., 2., 0., 0., 1., 1., 0.];
    nan[4] = f64::NAN;
    for (op, d, n, flags) in [
        (7, &nan[..], 64, 0),
        (7, &[0., 0., 0., 2., 0., 0., 1., 1., 0.][..], 64, 1),
        (8, &[0., 0., 0., 2., 0., 0., 1., 1., 0.][..], 64, 0),
        (7, &[0., 0., 0., 2., 0., 0., 1., 1., 0.][..], 0, 0),
    ] {
        let (code, meta, out) = run(op, d, n, flags, 195);
        assert_eq!(code, -2);
        assert_eq!(meta, Metadata::default());
        assert!(out.iter().all(|v| *v == -7.0));
    }
}

#[test]
fn parabolas_and_conics_match_retired_python_bits_through_c_abi() {
    let mut seen = 0;
    for line in include_str!("data/preview_conics_frozen.tsv").lines() {
        if line.starts_with('#') {
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        let (op, flags): (u32, u32) = (f[0].parse().unwrap(), f[1].parse().unwrap());
        let d: Vec<f64> = hex_list(f[2]).into_iter().map(f64::from_bits).collect();
        let lengths: Vec<usize> = f[3].split(',').map(|v| v.parse().unwrap()).collect();
        let bits = hex_list(f[4]);
        let (code, meta, out) = run(op, &d, 64, flags, bits.len());
        assert_eq!(code, 0, "op {op} flags {flags}");
        assert_eq!(&meta.lengths[..meta.rows], &lengths[..]);
        let got: Vec<u64> = out[..bits.len()].iter().map(|v| v.to_bits()).collect();
        assert_eq!(got, bits, "op {op} flags {flags} data {d:?}");
        seen += 1;
    }
    assert_eq!(seen, 69);
}

#[test]
fn parabola_and_conic_shapes_and_refusals() {
    // Vertex (0,0,0), focus (0,1,0): y = x^2 / 4, symmetric about the axis.
    let (code, meta, out) = run(9, &[0., 0., 0., 0., 1., 0., 2., 1., 0.], 64, 1, 195);
    assert_eq!((code, meta.rows, meta.lengths[0]), (0, 1, 65));
    for p in out.chunks_exact(3) {
        assert!((p[1] - p[0] * p[0] / 4.0).abs() < 1e-12, "{p:?}");
    }
    assert_eq!((out[0], out[192]), (-2.0, 2.0));
    // Half: starts at the vertex.
    let (_, _, half) = run(9, &[0., 0., 0., 0., 1., 0., 2., 1., 0.], 64, 3, 195);
    assert_eq!(&half[..3], &[0., 0., 0.]);
    // Conic through an inside point passes through it; outside: polygon only.
    let q = [1.0, 0.5, 0.0];
    let d = [0., 0., 0., 1., 2., 0., 2., 0., 0., q[0], q[1], q[2]];
    let (code, meta, out) = run(10, &d, 64, 0, 204);
    assert_eq!(
        (code, meta.rows, meta.lengths[..2].to_vec()),
        (0, 2, vec![3, 65])
    );
    let best = out[9..]
        .chunks_exact(3)
        .map(|p| (p[0] - q[0]).dhypot(p[1] - q[1]))
        .fold(f64::MAX, f64::min);
    assert!(best < 0.02, "{best}");
    // Beyond the end-side edge only (l2 < 0 while l0, l1 > 0): polygon only.
    let mut beyond = d;
    beyond[9..11].copy_from_slice(&[0.5, 1.5]);
    let (code, meta, _) = run(10, &beyond, 64, 0, 204);
    assert_eq!((code, meta.rows), (0, 1));
    let mut outside = d;
    outside[10] = 5.0;
    let (code, meta, _) = run(10, &outside, 64, 0, 204);
    assert_eq!((code, meta.rows), (0, 1));
    for (op, flags) in [(9, 4), (10, 1)] {
        let (code, meta, _) = run(op, &d[..if op == 9 { 9 } else { 12 }], 64, flags, 204);
        assert_eq!((code, meta), (-2, Metadata::default()));
    }
}

#[test]
fn diameter_and_foci_ellipses() {
    // Diameter (0,0,0)-(4,0,0), second axis through (2,1,0): semi-axes 2 and 1.
    let d = [0., 0., 0., 4., 0., 0., 2., 1., 0., 0., 0., 1.];
    let (code, meta, out) = run(11, &d, 64, 0, 195);
    assert_eq!((code, meta.rows, meta.lengths[0]), (0, 1, 65));
    for p in out.chunks_exact(3) {
        assert!((((p[0] - 2.0) / 2.0).dpowi(2) + p[1].dpowi(2) - 1.0).abs() < 1e-12);
    }
    // Foci (-3,0,0),(3,0,0) through (0,4,0): a = 5, b = 4.
    let d = [-3., 0., 0., 3., 0., 0., 0., 4., 0., 0., 0., 1.];
    let (_, _, out) = run(11, &d, 64, 1, 195);
    for p in out.chunks_exact(3) {
        assert!(((p[0] / 5.0).dpowi(2) + (p[1] / 4.0).dpowi(2) - 1.0).abs() < 1e-12);
    }
    // A point on the focal segment cannot bound an ellipse: the foci line only.
    let d = [-3., 0., 0., 3., 0., 0., 1., 0., 0., 0., 0., 1.];
    let (code, meta, _) = run(11, &d, 64, 1, 195);
    assert_eq!((code, meta.rows, meta.lengths[0]), (0, 1, 2));
    let (code, _, _) = run(11, &d, 64, 2, 195);
    assert_eq!(code, -2);
}
