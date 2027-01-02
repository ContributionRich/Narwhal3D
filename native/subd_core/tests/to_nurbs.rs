//! ToNURBS patch layer (S6): exact bicubic patches on regular regions, the
//! named approximation `subd_ev_patch_approx` at extraordinary vertices with a
//! measured deviation, packing, watertight shared boundaries and refusals.
//!
//! openNURBS has no public SubD -> brep (MEASURED in S3), so there is no
//! patch-count oracle: packed counts come from the construction (one patch per
//! box side, as the reference help documents for packed faces).

mod common;

use std::fs;
use std::path::Path;

use narwhal_subd_core::{
    eval_bicubic, eval_patch, limit_points, regular_patch, to_nurbs, Cage, EvProcess,
    NurbsConversion, NurbsPatch, ToNurbsError, ToNurbsOptions, EV_PATCH_APPROX,
};

fn fixture(name: &str) -> Cage {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/limit")
        .join(name);
    let text = fs::read_to_string(path).expect("fixture");
    let (mut points, mut faces, mut creases, mut pins) = (vec![], vec![], vec![], vec![]);
    for line in text.lines() {
        let w: Vec<&str> = line.split_whitespace().collect();
        let num = |i: usize| w[i].parse::<usize>().unwrap();
        match w.first() {
            Some(&"v") => points.push([1, 2, 3].map(|i| w[i].parse::<f64>().unwrap())),
            Some(&"f") => faces.push((2..w.len()).map(num).collect::<Vec<_>>()),
            Some(&"c") => creases.push((num(1), num(2))),
            Some(&"p") => pins.push(num(1)),
            _ => {}
        }
    }
    let mut cage = Cage::from_faces(&points, &faces).expect("fixture cage");
    for (a, b) in creases {
        let e = common::edge(&cage, a, b);
        cage.set_edge_crease(e, true).unwrap();
    }
    for p in pins {
        let v = common::vertex(&cage, p);
        cage.set_corner(v, true).unwrap();
    }
    cage
}

/// An `n x m` quad torus: every vertex is smooth valence 4 (no EVs).
fn torus(n: usize, m: usize) -> Cage {
    use narwhal_detmath::DetMath;
    let mut points = Vec::new();
    for j in 0..m {
        for i in 0..n {
            let a = 2.0 * std::f64::consts::PI * i as f64 / n as f64;
            let b = 2.0 * std::f64::consts::PI * j as f64 / m as f64 + 0.3 * i as f64;
            let r = 3.0 + b.dcos();
            points.push([r * a.dcos(), r * a.dsin(), b.dsin() + 0.1 * i as f64]);
        }
    }
    let at = |i: usize, j: usize| (j % m) * n + i % n;
    let mut faces = Vec::new();
    for j in 0..m {
        for i in 0..n {
            faces.push([at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1)]);
        }
    }
    Cage::from_faces(&points, &faces).expect("torus")
}

fn opts(packed: bool, ev: EvProcess) -> ToNurbsOptions {
    ToNurbsOptions {
        packed,
        ev_process: ev,
        ..ToNurbsOptions::default()
    }
}

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]) * (a[0] - b[0]) + (a[1] - b[1]) * (a[1] - b[1]) + (a[2] - b[2]) * (a[2] - b[2]))
        .sqrt()
}

fn convert(cage: &Cage, packed: bool, ev: EvProcess) -> NurbsConversion {
    to_nurbs(cage, &opts(packed, ev)).expect("to_nurbs")
}

/// Grid parameters `(s, t)` of a cell with rotation `rot` -> face-local.
fn to_local(rot: u8, s: f64, t: f64) -> (f64, f64) {
    let (mut a, mut b) = (s, t);
    for _ in 0..rot {
        (a, b) = (1.0 - b, a);
    }
    (a, b)
}

/// The four sides of a patch as `(patch, fixed-u?, fixed value, length)`.
fn sides(p: &NurbsPatch) -> [(bool, f64, f64); 4] {
    let (w, h) = (*p.knots[0].last().unwrap(), *p.knots[1].last().unwrap());
    [(false, 0.0, w), (false, h, w), (true, 0.0, h), (true, w, h)]
}

fn side_point(p: &NurbsPatch, side: (bool, f64, f64), t: f64) -> [f64; 3] {
    if side.0 {
        eval_patch(p, side.1, t)
    } else {
        eval_patch(p, t, side.1)
    }
}

/// Distance from `x` to one patch side, refined from its nearest sample
/// `best` of `steps` by ternary search.
fn side_distance(
    p: &NurbsPatch,
    side: (bool, f64, f64),
    steps: usize,
    best: usize,
    x: [f64; 3],
) -> f64 {
    let h = side.2 / steps as f64;
    let (mut lo, mut hi) = (
        (best as f64 - 1.0).max(0.0) * h,
        (best as f64 + 1.0).min(steps as f64) * h,
    );
    for _ in 0..100 {
        let (m1, m2) = (lo + (hi - lo) / 3.0, hi - (hi - lo) / 3.0);
        if dist(side_point(p, side, m1), x) < dist(side_point(p, side, m2), x) {
            hi = m2;
        } else {
            lo = m1;
        }
    }
    dist(side_point(p, side, (lo + hi) / 2.0), x)
}

/// Every boundary sample of every patch lies on another patch's boundary
/// (all of them for a closed cage; some of them for an open one).
fn assert_watertight(name: &str, c: &NurbsConversion, closed: bool) {
    // (patch, side, steps, samples) of every side, 64 samples per cell.
    let mut dense = Vec::new();
    for (i, p) in c.patches.iter().enumerate() {
        for side in sides(p) {
            let steps = (64.0 * side.2) as usize;
            let pts: Vec<[f64; 3]> = (0..=steps)
                .map(|k| side_point(p, side, k as f64 * side.2 / steps as f64))
                .collect();
            dense.push((i, side, steps, pts));
        }
    }
    let mut shared = 0;
    for (i, p) in c.patches.iter().enumerate() {
        for side in sides(p) {
            let n = (8.0 * side.2) as usize;
            for s in 0..=n {
                let x = side_point(p, side, s as f64 * side.2 / n as f64);
                let mut near: Vec<(f64, usize, usize)> = dense
                    .iter()
                    .enumerate()
                    .filter(|(_, d)| d.0 != i)
                    .map(|(di, d)| {
                        let (k, e) =
                            d.3.iter()
                                .map(|q| dist(*q, x))
                                .enumerate()
                                .min_by(|a, b| a.1.total_cmp(&b.1))
                                .unwrap();
                        (e, di, k)
                    })
                    .collect();
                near.sort_by(|a, b| a.0.total_cmp(&b.0));
                let best = near
                    .iter()
                    .take(3)
                    .map(|&(_, di, k)| {
                        let d = &dense[di];
                        side_distance(&c.patches[d.0], d.1, d.2, k, x)
                    })
                    .fold(f64::INFINITY, f64::min);
                if closed {
                    assert!(best <= 1e-9, "{name}: gap {best:e} at {x:?} (patch {i})");
                }
                if best <= 1e-9 {
                    shared += 1;
                }
            }
        }
    }
    assert!(shared > 0, "{name}: no shared boundary");
}

#[test]
fn regular_regions_are_exact_bicubic_patches() {
    let cage = torus(5, 4);
    for (packed, count) in [(false, 20), (true, 1)] {
        let c = convert(&cage, packed, EvProcess::LocalG1);
        assert_eq!(c.patches.len(), count, "packed={packed}");
        assert_eq!((c.levels, c.max_ev_deviation), (0, 0.0));
        let mut checked = 0;
        for p in &c.patches {
            assert!(p.exact && p.approximation.is_none() && p.ev_corners.is_empty());
            assert_eq!(p.max_deviation, 0.0);
            for cell in &p.cells {
                let cp = regular_patch(&cage, cell.face).unwrap().expect("regular");
                for b in 0..7 {
                    for a in 0..7 {
                        let (s, t) = (a as f64 / 6.0, b as f64 / 6.0);
                        let (lu, lv) = to_local(cell.rot, s, t);
                        let want = eval_bicubic(&cp, lu, lv);
                        let got = eval_patch(p, cell.at[0] as f64 + s, cell.at[1] as f64 + t);
                        assert!(dist(got, want) <= 1e-12, "{got:?} != {want:?}");
                        checked += 1;
                    }
                }
            }
        }
        assert_eq!(checked, 20 * 49);
    }
}

#[test]
fn creased_box_is_exact_and_packs_one_patch_per_side() {
    let cage = fixture("box_crease_2x2x2.txt");
    for (packed, count) in [(false, 24), (true, 6)] {
        let c = convert(&cage, packed, EvProcess::LocalG1);
        assert_eq!(c.patches.len(), count);
        assert!(c.patches.iter().all(|p| p.exact && p.max_deviation == 0.0));
        assert_eq!(c.levels, 0);
        assert_watertight("crease box", &c, true);
    }
}

#[test]
fn packing_gives_one_patch_per_box_side() {
    for (name, unpacked) in [("box_1x1x1.txt", 6), ("box_3x2x4.txt", 52)] {
        let cage = fixture(name);
        assert_eq!(
            convert(&cage, false, EvProcess::None).patches.len(),
            unpacked
        );
        let packed = convert(&cage, true, EvProcess::None);
        assert_eq!(packed.patches.len(), 6, "{name}");
        let cells: usize = packed.patches.iter().map(|p| p.cells.len()).sum();
        assert_eq!(cells, unpacked, "{name}: every cage face packed once");
    }
}

#[test]
fn packing_stops_at_a_crease_leaving_a_region_side() {
    // A 4 x 2 sheet with a crease from (2,1) up to the boundary and right to
    // (4,1): (2,1) is a Crease vertex on the bottom row's top side whose
    // crease turns away from it, so the bottom row must not pack across it.
    let mut cage = common::grid(4, 2);
    for (a, b) in [(7, 12), (7, 8), (8, 9)] {
        let e = common::edge(&cage, a, b);
        cage.set_edge_crease(e, true).unwrap();
    }
    let loose = ToNurbsOptions {
        packed: true,
        tolerance: 0.01,
        ..ToNurbsOptions::default()
    };
    let c = to_nurbs(&cage, &loose).expect("packed sheet");
    let cells: usize = c.patches.iter().map(|p| p.cells.len()).sum();
    assert_eq!(cells, 8);
    assert!(c.patches.len() < 8, "some faces still pack");
    assert_watertight("creased sheet", &c, false);
}

#[test]
fn extraordinary_vertices_use_the_named_measured_approximation() {
    for name in [
        "box_1x1x1.txt",
        "box_3x2x4.txt",
        "pyramid.txt",
        "grid_pinned.txt",
    ] {
        let cage = fixture(name);
        // Level 1 holds every cage vertex and the n-gon face points.
        let level1 = narwhal_subd_core::subdivide(&cage).unwrap();
        let limits: Vec<[f64; 3]> = limit_points(&level1)
            .unwrap()
            .iter()
            .map(|l| l.point)
            .collect();
        for packed in [false, true] {
            for ev in [EvProcess::None, EvProcess::LocalG1] {
                let c = convert(&cage, packed, ev);
                let mut worst: f64 = 0.0;
                let mut approx = 0;
                for p in &c.patches {
                    if p.exact {
                        assert!(p.approximation.is_none() && p.ev_corners.is_empty());
                        assert_eq!(p.max_deviation, 0.0);
                        continue;
                    }
                    approx += 1;
                    assert_eq!(p.approximation, Some(EV_PATCH_APPROX));
                    assert_eq!(EV_PATCH_APPROX, "subd_ev_patch_approx");
                    // Measured, not assumed: a curved fit has a non-zero error
                    // (the flat pinned sheet can be fitted exactly).
                    if name != "grid_pinned.txt" {
                        assert!(p.max_deviation > 1e-7, "{name}: {}", p.max_deviation);
                    }
                    assert!(p.max_deviation <= 1e-3, "{name}: {}", p.max_deviation);
                    worst = worst.max(p.max_deviation);
                    let (w, h) = (*p.knots[0].last().unwrap(), *p.knots[1].last().unwrap());
                    for &(k, point) in &p.ev_corners {
                        let uv = [(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)][k as usize];
                        assert!(dist(eval_patch(p, uv.0, uv.1), point) <= 1e-12);
                        assert!(
                            limits.iter().any(|l| dist(*l, point) <= 1e-12),
                            "{name}: corner is not a cage limit point"
                        );
                    }
                }
                assert!(approx > 0, "{name}");
                assert_eq!(c.max_ev_deviation, worst);
                assert!(c.levels >= 2);
            }
        }
    }
}

#[test]
fn approximated_patches_interpolate_the_limit_at_every_fine_vertex() {
    // At refinement k the patch knots sit on the fine cage's vertices, whose
    // limit points are exact: every knot-grid point but the extraordinary
    // corner's own span must be one of them, the corner being the EV's limit.
    let loose = ToNurbsOptions {
        tolerance: 0.01,
        ..ToNurbsOptions::default()
    };
    for (name, options) in [
        ("box_1x1x1.txt", opts(false, EvProcess::None)),
        ("box_1x1x1.txt", opts(true, EvProcess::LocalG1)),
        ("pyramid.txt", opts(false, EvProcess::LocalG1)),
        ("box_darts_smoothx.txt", loose),
    ] {
        let cage = fixture(name);
        let c = to_nurbs(&cage, &options).unwrap();
        let fine = narwhal_subd_core::subdivide_levels(&cage, 1 + c.levels).unwrap();
        let mut limits: Vec<[f64; 3]> = limit_points(&fine)
            .unwrap()
            .iter()
            .map(|l| l.point)
            .collect();
        limits.sort_by(|a, b| a[0].total_cmp(&b[0]));
        let mut checked = 0;
        for p in c.patches.iter().filter(|p| !p.exact) {
            let (w, h) = (*p.knots[0].last().unwrap(), *p.knots[1].last().unwrap());
            // Fine vertices per base cell: 2^(1+k), half that on an n-gon child.
            let n = 1usize << (1 + c.levels);
            let su = if p.cells[0].child.is_some() { n / 2 } else { n };
            for j in 0..=(h as usize * su) {
                for i in 0..=(w as usize * su) {
                    let (u, v) = (i as f64 / su as f64, j as f64 / su as f64);
                    let x = eval_patch(p, u, v);
                    let lo = limits.partition_point(|l| l[0] < x[0] - 1e-9);
                    let best = limits[lo..]
                        .iter()
                        .take_while(|l| l[0] <= x[0] + 1e-9)
                        .map(|l| dist(*l, x))
                        .fold(f64::INFINITY, f64::min);
                    assert!(best <= 1e-9, "{name}: ({u}, {v}) off the limit by {best:e}");
                    checked += 1;
                }
            }
        }
        assert!(checked > 100, "{name}");
    }
}

#[test]
fn shared_patch_boundaries_are_watertight() {
    for name in ["box_1x1x1.txt", "box_3x2x4.txt", "pyramid.txt"] {
        let cage = fixture(name);
        for packed in [false, true] {
            for ev in [EvProcess::None, EvProcess::LocalG1] {
                let c = convert(&cage, packed, ev);
                assert_watertight(name, &c, true);
            }
        }
    }
    let open = convert(&fixture("grid_pinned.txt"), false, EvProcess::LocalG1);
    assert_watertight("grid_pinned", &open, false);
}

#[test]
fn tagged_extraordinary_vertices_convert() {
    // Darts, a crease-end n-gon and a concave pinned corner: their sector
    // coefficient is not 1/2, so two more quads per corner are approximated.
    let loose = ToNurbsOptions {
        tolerance: 0.01,
        ..ToNurbsOptions::default()
    };
    for (name, closed) in [
        ("box_darts_smoothx.txt", true),
        ("pentagon_prism.txt", true),
        ("l_sheet_concave_corner.txt", false),
    ] {
        let c = to_nurbs(&fixture(name), &loose).expect(name);
        assert!(
            c.max_ev_deviation > 0.0 && c.max_ev_deviation <= 0.01,
            "{name}"
        );
        assert!(c
            .patches
            .iter()
            .any(|p| p.approximation == Some(EV_PATCH_APPROX)));
        assert_watertight(name, &c, closed);
    }
}

fn unit(a: [f64; 3]) -> [f64; 3] {
    let l = dist(a, [0.0; 3]);
    a.map(|x| x / l)
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Largest |cos| between a corner tangent and the limit normal at a cube EV.
fn worst_corner_tilt(ev: EvProcess) -> f64 {
    let cage = common::cube();
    let limits = limit_points(&cage).unwrap();
    let c = convert(&cage, false, ev);
    let mut worst: f64 = 0.0;
    for p in &c.patches {
        let cell = p.cells[0];
        let vs = cage.face_vertices(cell.face).unwrap();
        let [mu, mv] = p.count;
        for &(k, point) in &p.ev_corners {
            let v = vs[(cell.rot as usize + k as usize) % 4];
            let l = limits.iter().find(|l| l.vertex == v).unwrap();
            assert!(dist(l.point, point) <= 1e-12);
            let n = l.normal_at(cell.face).unwrap();
            let (ci, cj) = [(0, 0), (mu - 1, 0), (mu - 1, mv - 1), (0, mv - 1)][k as usize];
            let di = if ci == 0 { 1 } else { mu - 2 };
            let dj = if cj == 0 { 1 } else { mv - 2 };
            for q in [p.control[cj * mu + di], p.control[dj * mu + ci]] {
                let t = unit([0, 1, 2].map(|i| q[i] - point[i]));
                worst = worst.max(dot(t, n).abs());
            }
        }
    }
    worst
}

#[test]
fn local_g1_is_tangent_to_the_limit_at_extraordinary_vertices() {
    assert!(worst_corner_tilt(EvProcess::LocalG1) <= 1e-12);
    // The unmodified fit is not G1 there: this input can expose the bug.
    assert!(worst_corner_tilt(EvProcess::None) > 1e-3);
}

#[test]
fn refinement_grows_until_the_tolerance_is_met() {
    let cage = common::cube();
    let base = convert(&cage, true, EvProcess::LocalG1);
    let tight = ToNurbsOptions {
        packed: true,
        tolerance: base.max_ev_deviation / 3.0,
        ..ToNurbsOptions::default()
    };
    let finer = to_nurbs(&cage, &tight).unwrap();
    assert!(finer.levels > base.levels);
    assert!(finer.max_ev_deviation <= tight.tolerance);
    let impossible = ToNurbsOptions {
        tolerance: 1e-12,
        max_levels: 3,
        ..ToNurbsOptions::default()
    };
    match to_nurbs(&cage, &impossible) {
        Err(ToNurbsError::ToleranceNotMet {
            deviation, levels, ..
        }) => assert!(deviation > 1e-12 && levels == 3),
        other => panic!("expected ToleranceNotMet, got {other:?}"),
    }
}

#[test]
fn unimplemented_options_are_refused_by_name() {
    let cage = common::cube();
    for ev in [
        EvProcess::LocalG1x,
        EvProcess::LocalG1xx,
        EvProcess::LocalG2,
    ] {
        let err = to_nurbs(&cage, &opts(false, ev)).unwrap_err();
        assert_eq!(err, ToNurbsError::NotImplemented(ev));
        assert!(err.to_string().contains("not implemented yet"));
        assert!(err.to_string().contains(ev.name()));
    }
    for tolerance in [0.0, -1.0, f64::NAN] {
        let o = ToNurbsOptions {
            tolerance,
            ..ToNurbsOptions::default()
        };
        assert_eq!(to_nurbs(&cage, &o), Err(ToNurbsError::InvalidTolerance));
    }
    assert_eq!(
        to_nurbs(&Cage::new(), &ToNurbsOptions::default()),
        Err(ToNurbsError::EmptyCage)
    );
}
