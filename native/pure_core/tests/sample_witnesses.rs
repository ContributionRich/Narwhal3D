//! Frozen witness curves for the line, polyline and polycurve (and arc) sample exports.
//!
//! These are the curves `native_nearest` used to generate at runtime (`_line_witness_curves`,
//! `_polyline_sample_witnesses`, `_polycurve_sample_witnesses`) to check the loaded rhino3dm's
//! own `PointAt` against Rust before routing samples natively: -0.0 ends, 1e-9 and 1e15
//! scales, shifted domains, a last parameter one ulp past T1, irregular doubles where a fused
//! multiply-add rounds differently, nested and reversed PolyCurves and a Bezier loop. Each row
//! holds the input and the SDK's `PointAt(T0 + (T1 - T0) * i / n)` bits (rhino3dm 8.35.0,
//! Linux x86_64). The runtime check is retired: the exports must keep giving these bits.
//!
//! The `arc` rows (10 ArcCurves: full circles, tilted planes, 1e-9 and 1e15 radii, shifted
//! domains, quarter and reversed half turns), the last 5 `polycurve` rows (arc segments, a
//! nested reversed one, and 40 arcs and 40 lines: 80 spans at 128 intervals, which the
//! retired Python span budget sent to PointAt) and the `edge` rows (BrepEdges of a cylinder,
//! trimmed planes and an extrusion: plain, reversed, on a proper sub-domain of their curve,
//! with ends 1e-12 inside interior knots, on reassigned domains, on one whose last sample
//! rounds below `T1`, so the proxy side and its tune-up
//! decides it; each after a `brep` row holding its Brep's record) were captured
//! the same way when the PointAt sampling twin was retired (rhino3dm 8.35.0 Linux x86_64,
//! captured twice, byte-identical).
use narwhal_pure_core::detmath::DetMath;
use narwhal_pure_core::line_samples::{
    narwhal_pure_core_brep_edge_samples, narwhal_pure_core_line_samples,
    narwhal_pure_core_polycurve_samples, narwhal_pure_core_polyline_samples,
};

struct Witness {
    kind: String,
    input: Vec<u8>,
    domain: Vec<f64>,
    /// For an `edge` row, the record of the Brep (the last `brep` row before it).
    brep: Vec<u8>,
    n: usize,
    points: Vec<f64>,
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

fn doubles(bytes: &[u8]) -> Vec<f64> {
    bytes
        .chunks_exact(8)
        .map(|c| f64::from_le_bytes(c.try_into().unwrap()))
        .collect()
}

fn witnesses() -> Vec<Witness> {
    let mut brep = Vec::new();
    include_str!("fixtures/sample_witnesses_linux.tsv")
        .lines()
        .filter(|line| !line.starts_with('#') && !line.is_empty())
        .filter_map(|line| {
            let f: Vec<&str> = line.split('\t').collect();
            assert_eq!(f.len(), 5, "{line}");
            if f[0] == "brep" {
                brep = decode_hex(f[1]);
                return None;
            }
            Some(Witness {
                kind: f[0].to_string(),
                input: decode_hex(f[1]),
                domain: doubles(&decode_hex(f[2])),
                brep: if f[0] == "edge" {
                    brep.clone()
                } else {
                    Vec::new()
                },
                n: f[3].parse().unwrap(),
                points: doubles(&decode_hex(f[4])),
            })
        })
        .collect()
}

fn samples(w: &Witness) -> Vec<f64> {
    let mut out = vec![f64::NAN; 3 * (w.n + 1)];
    let code = unsafe {
        match w.kind.as_str() {
            "line" => narwhal_pure_core_line_samples(
                doubles(&w.input).as_ptr(),
                w.domain[0],
                w.domain[1],
                w.n,
                out.as_mut_ptr(),
                out.len(),
            ),
            "polyline" => narwhal_pure_core_polyline_samples(
                w.input.as_ptr(),
                w.input.len(),
                w.n,
                out.as_mut_ptr(),
                out.len(),
            ),
            // An ArcCurve record goes through the polycurve export, which reads both.
            "polycurve" | "arc" => narwhal_pure_core_polycurve_samples(
                w.input.as_ptr(),
                w.input.len(),
                w.n,
                out.as_mut_ptr(),
                out.len(),
            ),
            "edge" => narwhal_pure_core_brep_edge_samples(
                w.brep.as_ptr(),
                w.brep.len(),
                w.input.as_ptr(),
                w.input.len(),
                w.n,
                out.as_mut_ptr(),
                out.len(),
            ),
            other => panic!("unknown witness kind {other}"),
        }
    };
    assert_eq!(code, 0, "{} witness refused", w.kind);
    out
}

fn bits(values: &[f64]) -> Vec<u64> {
    values.iter().map(|v| v.to_bits()).collect()
}

#[test]
fn every_witness_curve_is_frozen() {
    let all = witnesses();
    let count = |kind: &str| all.iter().filter(|w| w.kind == kind).count();
    assert_eq!(
        (
            count("line"),
            count("polyline"),
            count("polycurve"),
            count("arc"),
            count("edge")
        ),
        (8, 8, 11, 20, 46)
    );
    assert!(all
        .iter()
        .filter(|w| w.kind == "edge")
        .all(|w| !w.brep.is_empty()));
    for w in &all {
        assert_eq!(w.points.len(), 3 * (w.n + 1), "{} sample count", w.kind);
        assert_eq!(w.domain.len(), if w.kind == "line" { 2 } else { 0 });
    }
}

#[test]
fn samples_match_the_sdk_point_at_bit_for_bit() {
    for (i, w) in witnesses().iter().enumerate() {
        assert_eq!(
            bits(&samples(w)),
            bits(&w.points),
            "witness {i} ({}, n={}): samples differ from the frozen SDK bits",
            w.kind,
            w.n
        );
    }
}

#[test]
fn a_fused_multiply_add_misses_the_line_witnesses() {
    // ON_LineCurve::Evaluate + ON_Line::PointAt as an FMA-contracting SDK build computes
    // them: the frozen bits must tell the two apart, or they could not catch that build.
    let mut differs = 0;
    for w in witnesses().iter().filter(|w| w.kind == "line") {
        let e = doubles(&w.input);
        let (t0, t1) = (w.domain[0], w.domain[1]);
        let mut fused = Vec::new();
        for i in 0..=w.n {
            let t = t0 + (t1 - t0) * i as f64 / w.n as f64;
            let u = if t == t1 { 1.0 } else { (t - t0) / (t1 - t0) };
            for k in 0..3 {
                fused.push(if u < 0.5 {
                    u.dmul_add(e[3 + k] - e[k], e[k])
                } else {
                    (1.0 - u).dmul_add(e[k] - e[3 + k], e[3 + k])
                });
            }
        }
        differs += usize::from(bits(&fused) != bits(&w.points));
    }
    assert!(differs > 0, "no line witness separates a fused build");
}
