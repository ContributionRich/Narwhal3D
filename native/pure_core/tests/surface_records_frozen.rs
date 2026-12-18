//! Display grid lines of `ON_PlaneSurface` and `ON_RevSurface` records, frozen against the
//! Python route.
//!
//! Each row of `fixtures/surface_records_frozen_linux.txt` is a surface's `Encode()` record and
//! the answer of `bridge._python_surface_axis_params` on rhino3dm 8.35.0 Linux x86_64 along
//! both directions (the parameter count and the SHA-256 of the parameters as little-endian
//! doubles). The surfaces are brep cylinder walls and spheres at random sizes and frames, tori,
//! extrusion caps, random PlaneSurfaces (odd domains, domains other than their extents), and
//! random RevSurfaces about random axes: line, cone-apex, arc, circle, NURBS and rational
//! profiles, partial and whole turns, start angles off zero, odd domains in either direction,
//! and the same records with `m_bTransposed` flipped. Captured twice, and again under the
//! gate's libm preload, byte-identical. Every row must be placed by Rust with those bits.

mod portable;

use narwhal_pure_core::surface_display::narwhal_pure_core_surface_display_params;
use narwhal_pure_core::surface_offset::narwhal_pure_core_surface_grid;

fn decode_hex(s: &str) -> Vec<u8> {
    assert_eq!(s.len() % 2, 0);
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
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

/// Status and parameters along `direction`, with knot lines when `knots` is 1 (only a
/// NurbsSurface exposes them).
fn display(record: &[u8], direction: u32, tolerance: f64, knots: u8) -> (i32, Vec<f64>) {
    let mut cap = 1usize << 10;
    loop {
        let mut out = vec![0.0f64; cap];
        let mut count = 0usize;
        let code = unsafe {
            narwhal_pure_core_surface_display_params(
                record.as_ptr(),
                record.len(),
                direction,
                tolerance,
                knots,
                out.as_mut_ptr(),
                cap,
                &mut count,
            )
        };
        if code == 4 {
            cap = count;
            continue;
        }
        out.truncate(if code == 0 { count } else { 0 });
        return (code, out);
    }
}

#[test]
fn frozen_python_route_answers_match_bit_for_bit() {
    let text = include_str!("fixtures/surface_records_frozen_linux.txt");
    let mut kinds = std::collections::BTreeMap::new();
    let mut wrong = Vec::new();
    for (row, line) in text.lines().filter(|l| !l.starts_with('#')).enumerate() {
        let f: Vec<&str> = line.split('\t').collect();
        assert_eq!(f.len(), 7, "{line}");
        let record = decode_hex(f[1]);
        let tolerance = f64::from_bits(u64::from_str_radix(f[2], 16).unwrap());
        for direction in 0..2u32 {
            let count: usize = f[3 + 2 * direction as usize].parse().unwrap();
            let (code, params) = display(&record, direction, tolerance, 0);
            let bytes: Vec<u8> = params.iter().flat_map(|v| v.to_le_bytes()).collect();
            if code != 0
                || params.len() != count
                || sha256_hex(&bytes) != f[4 + 2 * direction as usize]
            {
                wrong.push(format!(
                    "{row} {} dir {direction}: status {code}, {} params",
                    f[0],
                    params.len()
                ));
            }
        }
        *kinds.entry(f[0]).or_insert(0usize) += 1;
    }
    assert!(wrong.is_empty(), "rows differ: {wrong:?}");
    let kinds: Vec<(&str, usize)> = kinds.into_iter().collect();
    assert_eq!(
        kinds,
        [
            ("brep-cyl", 13),
            ("brep-sphere", 13),
            ("extrusion-cap", 2),
            ("plane", 40),
            ("rev-arc", 20),
            ("rev-arc-T", 12),
            ("rev-circle", 20),
            ("rev-circle-T", 6),
            ("rev-line", 20),
            ("rev-line-T", 11),
            ("rev-line_on_axis", 20),
            ("rev-line_on_axis-T", 10),
            ("rev-nurbs", 20),
            ("rev-nurbs-T", 13),
            ("rev-rational", 20),
            ("rev-rational-T", 6),
            ("torus", 10),
        ]
    );
}

/// One fixture of `fixtures/surface_records_more_linux.txt` rows (label, knots flag, record,
/// tolerance, then count and SHA-256 per direction): the rows that differ, and the row count per
/// label.
fn more_rows(lines: Vec<&str>) -> (Vec<String>, Vec<(String, usize)>) {
    let mut kinds = std::collections::BTreeMap::new();
    let mut wrong = Vec::new();
    for (row, line) in lines
        .into_iter()
        .filter(|l| !l.starts_with('#'))
        .enumerate()
    {
        let f: Vec<&str> = line.split('\t').collect();
        assert_eq!(f.len(), 8, "{line}");
        let knots: u8 = f[1].parse().unwrap();
        let record = decode_hex(f[2]);
        let tolerance = f64::from_bits(u64::from_str_radix(f[3], 16).unwrap());
        for direction in 0..2u32 {
            let count: usize = f[4 + 2 * direction as usize].parse().unwrap();
            let (code, params) = display(&record, direction, tolerance, knots);
            let bytes: Vec<u8> = params.iter().flat_map(|v| v.to_le_bytes()).collect();
            if code != 0
                || params.len() != count
                || sha256_hex(&bytes) != f[5 + 2 * direction as usize]
            {
                wrong.push(format!(
                    "{row} {} dir {direction}: status {code}, {} params",
                    f[0],
                    params.len()
                ));
            }
        }
        *kinds.entry(f[0].to_string()).or_insert(0usize) += 1;
    }
    (wrong, kinds.into_iter().collect())
}

/// Records carrying user data (user strings on the surface, or on a revolved profile), a
/// polycurve profile, and bare extrusions: placed by Rust with the Python route's bits.
#[test]
fn more_frozen_python_route_answers_match_bit_for_bit() {
    let (wrong, kinds) = more_rows(portable::apply_keyed(
        include_str!("fixtures/surface_records_more_linux.txt"),
        include_str!("fixtures/surface_records_more_linux.portable"),
        '\t',
        4,
    ));
    assert!(wrong.is_empty(), "rows differ: {wrong:?}");
    let kinds: Vec<(&str, usize)> = kinds.iter().map(|(k, n)| (k.as_str(), *n)).collect();
    assert_eq!(
        kinds,
        [
            ("ext-circle", 4),
            ("ext-circle-T", 1),
            ("ext-holes", 3),
            ("ext-line", 4),
            ("ext-line-T", 1),
            ("ext-miter", 10),
            ("ext-poly-closed", 4),
            ("ext-poly-closed-T", 1),
            ("ext-poly-open", 4),
            ("ext-poly-open-T", 1),
            ("ext-polyline", 4),
            ("ext-polyline-T", 1),
            ("ext-rational", 4),
            ("ext-rational-T", 1),
            ("ext-rect", 4),
            ("ext-rect-T", 1),
            ("ext-wave", 4),
            ("ext-wave-T", 1),
            ("poly-back-and-forth", 1),
            ("poly-closed", 6),
            ("poly-closed-T", 4),
            ("poly-closed-arcs", 3),
            ("poly-closed-arcs-T", 2),
            ("poly-closed-lines", 3),
            ("poly-closed-lines-T", 2),
            ("poly-gap", 2),
            ("poly-inner-gap-arc", 6),
            ("poly-inner-gap-line", 6),
            ("poly-nested", 4),
            ("poly-open", 10),
            ("poly-open-T", 4),
            ("poly-open-lines", 4),
            ("poly-open-lines-T", 3),
            ("poly-polyline", 4),
            ("poly-single", 3),
            ("poly-single-near-circle", 2),
            ("poly-tiny-gap", 2),
            ("polyline", 12),
            ("polyline-T", 3),
            ("ud-cyl", 6),
            ("ud-nurbs", 4),
            ("ud-plane", 6),
            ("ud-profile-arc", 1),
            ("ud-profile-line", 1),
            ("ud-profile-nurbs", 1),
            ("ud-profile-rational", 1),
            ("ud-rev-arc", 3),
            ("ud-rev-line", 3),
            ("ud-rev-nurbs", 3),
            ("ud-rev-rational", 3),
            ("ud-sphere", 6),
        ]
    );
}

/// Every surface the retired runtime parity suite routed (120 random spheres, cylinders,
/// revolved profiles and rational and non-rational bumps with repeated knots, seed 20261125,
/// bare and as brep faces; the knot-dense surface that needs a second call; the runtime
/// witnesses; its analytic cases) and every face of the app's own producers (primitives,
/// extrusions, revolves, lofts, sweeps, pipes, booleans, fillets, chamfers, shells, offsets),
/// with the retired Python route's answer on rhino3dm 8.35.0 Linux x86_64 (captured twice,
/// byte-identical). Rust is now the only route: every row must be placed with those bits.
#[test]
fn retired_suite_and_producer_answers_match_bit_for_bit() {
    let (wrong, kinds) = more_rows(portable::apply_keyed(
        include_str!("fixtures/surface_display_random_linux.txt"),
        include_str!("fixtures/surface_display_random_linux.portable"),
        '\t',
        4,
    ));
    assert!(wrong.is_empty(), "rows differ: {wrong:?}");
    let total: usize = kinds.iter().map(|(_, n)| n).sum();
    let app: usize = kinds
        .iter()
        .filter(|(k, _)| k.starts_with("app-"))
        .map(|(_, n)| n)
        .sum();
    let random: usize = kinds
        .iter()
        .filter(|(k, _)| k.starts_with("rand-"))
        .map(|(_, n)| n)
        .sum();
    assert_eq!((total, app, random), (284, 151, 120));
}

/// `surface.PointAt` / `surface.NormalAt` over `us` x `vs` through the grid export.
fn grid(record: &[u8], us: &[f64], vs: &[f64]) -> (i32, Vec<f64>, Vec<f64>) {
    let n = 3 * us.len() * vs.len();
    let (mut points, mut normals) = (vec![0.0f64; n], vec![0.0f64; n]);
    let code = unsafe {
        narwhal_pure_core_surface_grid(
            record.as_ptr(),
            record.len(),
            us.as_ptr(),
            us.len(),
            vs.as_ptr(),
            vs.len(),
            points.as_mut_ptr(),
            normals.as_mut_ptr(),
            n,
        )
    };
    (code, points, normals)
}

fn hex_doubles(s: &str) -> Vec<f64> {
    s.split(',')
        .map(|h| f64::from_le_bytes(decode_hex(h).try_into().unwrap()))
        .collect()
}

/// The record a `surface_grid_*` row names: `frozen:<row>`, `more:<row>` or `random:<row>` (a
/// row of the display fixtures), or `hex` with the record inline.
fn grid_record(source: &str, inline: &str) -> Vec<u8> {
    let (file, column) = match source.split(':').next().unwrap() {
        "frozen" => (include_str!("fixtures/surface_records_frozen_linux.txt"), 1),
        "more" => (include_str!("fixtures/surface_records_more_linux.txt"), 2),
        "random" => (include_str!("fixtures/surface_display_random_linux.txt"), 2),
        "hex" => return decode_hex(inline),
        other => panic!("unknown source {other}"),
    };
    let row: usize = source.split(':').nth(1).unwrap().parse().unwrap();
    let line = file
        .lines()
        .filter(|l| !l.starts_with('#'))
        .nth(row)
        .unwrap();
    decode_hex(line.split('\t').nth(column).unwrap())
}

/// The display grid of `bridge._build_grid` (PointAt and NormalAt at every node), frozen from
/// the retired Python route on rhino3dm 8.35.0 Linux x86_64 (captured twice, and again under
/// the gate's libm preload, byte-identical) for every record of the display fixtures above
/// (planes, revolved surfaces of every profile class, transposed twins, odd domains,
/// extrusions, user data, the retired suite's NURBS surfaces and the app's producer faces)
/// and for cones and spheres whose poles lie on a domain edge, profiles meeting the axis at
/// an interior polyline vertex, NURBS knot or polycurve joint, and brep sphere faces, each
/// with its transposed twin, and extrusions whose profile stops (a repeated control point, at
/// its start and at an interior knot). The grid holds each domain end, six interior nodes and every
/// span end, so the singular-point branch runs from each side. Rust is the only route.
#[test]
fn surface_grid_matches_the_python_route_bit_for_bit() {
    // The original capture plus the portable-math overrides (fixtures/PORTABLE_MATH.md).
    let text = portable::apply_keyed(
        include_str!("fixtures/surface_grid_frozen_linux.txt"),
        include_str!("fixtures/surface_grid_frozen_linux.portable"),
        '\t',
        5,
    );
    let mut wrong = Vec::new();
    let mut sources = std::collections::BTreeMap::new();
    let mut nodes = 0;
    for (row, line) in text.into_iter().filter(|l| !l.starts_with('#')).enumerate() {
        let f: Vec<&str> = line.split('\t').collect();
        assert_eq!(f.len(), 7, "{line}");
        let record = grid_record(f[1], f[2]);
        let (us, vs) = (hex_doubles(f[3]), hex_doubles(f[4]));
        let (code, points, normals) = grid(&record, &us, &vs);
        let bytes = |v: &[f64]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
        if code != 0 || sha256_hex(&bytes(&points)) != f[5] || sha256_hex(&bytes(&normals)) != f[6]
        {
            wrong.push(format!("{row} {} ({}): status {code}", f[0], f[1]));
        }
        nodes += us.len() * vs.len();
        *sources
            .entry(f[1].split(':').next().unwrap())
            .or_insert(0usize) += 1;
    }
    assert!(wrong.is_empty(), "{} rows differ: {wrong:?}", wrong.len());
    let sources: Vec<(&str, usize)> = sources.into_iter().collect();
    assert_eq!(
        sources,
        [
            ("frozen", 256),
            ("hex", 122),
            ("more", 177),
            ("random", 284)
        ]
    );
    assert!(nodes > 50_000, "{nodes} nodes");
}

/// rhino3dm's NormalAt bits at the poles (each end of a revolved profile that meets the axis,
/// at the first, middle and last node around), node by node: the singular-point branch of
/// `ON_Surface::EvNormal` through `ON_EvNormal` from the side the edge names.
#[test]
fn surface_grid_normals_at_the_poles_match_rhino3dm() {
    let grid_rows: Vec<&str> = include_str!("fixtures/surface_grid_frozen_linux.txt")
        .lines()
        .filter(|l| !l.starts_with('#'))
        .collect();
    let mut wrong = Vec::new();
    let mut count = 0;
    for line in include_str!("fixtures/surface_grid_poles_linux.txt")
        .lines()
        .filter(|l| !l.starts_with('#'))
    {
        let f: Vec<&str> = line.split('\t').collect();
        assert_eq!(f.len(), 7, "{line}");
        let row: usize = f[0].parse().unwrap();
        let g: Vec<&str> = grid_rows[row].split('\t').collect();
        assert_eq!(g[0], f[1]);
        let record = grid_record(g[1], g[2]);
        let d = |s: &str| hex_doubles(s)[0];
        let (code, _, n) = grid(&record, &[d(f[2])], &[d(f[3])]);
        let want = [d(f[4]), d(f[5]), d(f[6])];
        if code != 0 || n.iter().zip(want).any(|(a, b)| a.to_bits() != b.to_bits()) {
            wrong.push(format!("{line}: status {code}, got {n:?}"));
        }
        count += 1;
    }
    assert!(wrong.is_empty(), "{} nodes differ: {wrong:?}", wrong.len());
    assert!(count > 500, "{count} pole nodes");
}
