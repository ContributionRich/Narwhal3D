// SPDX-License-Identifier: GPL-3.0-or-later
//! DrapePt (#1771): the first meeting of parallel rays with surfaces and meshes. Drape
//! (#1770): the surface through such points.
use narwhal_pure_core::drape::{drape, first_points, Face, Frame, Grid, Trim};
use narwhal_pure_core::project_ops::NurbsSurfaceData;

type P3 = [f64; 3];
/// Looking down: right is X, up is Y, depth is -Z.
const TOP: Frame = Frame([[1., 0., 0.], [0., 1., 0.], [0., 0., -1.]]);
const TOL: f64 = 1e-6;

fn surface<'a>(
    degree: [usize; 2],
    count: [usize; 2],
    knots: [&[f64]; 2],
    cvs: &'a [f64],
) -> NurbsSurfaceData<'a> {
    let [p, q] = degree;
    NurbsSurfaceData::new(p, q, count[0], count[1], knots[0], knots[1], cvs).expect("a surface")
}

fn flat(z: f64, side: f64) -> Vec<f64> {
    let s = side;
    vec![0., 0., z, 1., 0., s, z, 1., s, 0., z, 1., s, s, z, 1.]
}

fn plane(cvs: &[f64]) -> NurbsSurfaceData<'_> {
    surface([1, 1], [2, 2], [&[0., 1.], &[0., 1.]], cvs)
}

fn one(face: &Face<'_>, q: [f64; 2]) -> Option<P3> {
    face.first(q, f64::INFINITY).map(|h| h.1)
}

/// The straight sides of a polygon in the parameter plane.
fn sides(ring: &[[f64; 2]]) -> Vec<Vec<f64>> {
    (0..ring.len())
        .map(|k| {
            let (a, b) = (ring[k], ring[(k + 1) % ring.len()]);
            vec![a[0], a[1], 0., 1., b[0], b[1], 0., 1.]
        })
        .collect()
}

fn trims(sides: &[Vec<f64>]) -> Vec<Trim<'_>> {
    sides.iter().map(|c| (2, &[0., 1.][..], &c[..])).collect()
}

#[test]
fn a_grid_reaches_both_corners_when_the_spacing_divides_the_sides() {
    let g = Grid::over([0., 0.], [2., 2.], 1.).unwrap();
    assert_eq!((g.count, g.total()), ([3, 3], 9));
    assert_eq!(g.at(2, 1), [2., 1.]);
    // 0.3 / 0.1 is below 3 in floating point; the far side is not lost.
    assert_eq!(Grid::over([0., 0.], [0.3, 0.7], 0.1).unwrap().count, [4, 8]);
    // Toward the second corner, whichever way that is; the rest of a side is left over.
    let g = Grid::over([1., 5.], [-1.5, 6.], 1.).unwrap();
    assert_eq!((g.count, g.at(2, 1)), ([3, 2], [-1., 6.]));
    for (b, s) in [([0., 1.], 1.), ([1., 1.], 0.), ([1., 1.], f64::NAN)] {
        assert!(Grid::over([0., 0.], b, s).is_none(), "{b:?} {s}");
    }
}

#[test]
fn the_nearer_of_two_faces_is_met_and_a_miss_adds_nothing() {
    let (low, high) = (flat(1., 4.), flat(3., 2.));
    let (low, high) = (plane(&low), plane(&high));
    let faces = [&low, &high].map(|s| Face::new(TOP, s, &[], TOL).unwrap());
    let grid = Grid::over([1., 1.], [5., 1.5], 1.).unwrap();
    let got = first_points(TOP, &grid, &faces, &[], TOL);
    let z: Vec<Option<f64>> = got.iter().map(|p| p.map(|p| p[2])).collect();
    // x = 1 and the border x = 2 of the high face, then the low one to its border, then none.
    assert_eq!(z, [Some(3.), Some(3.), Some(1.), Some(1.), None]);
    // From below, the low face is first.
    let up = Frame([[1., 0., 0.], [0., -1., 0.], [0., 0., 1.]]);
    let faces = [&low, &high].map(|s| Face::new(up, s, &[], TOL).unwrap());
    let grid = Grid::over([1., -1.], [2., -1.5], 1.).unwrap();
    let got = first_points(up, &grid, &faces, &[], TOL);
    assert!(got.iter().all(|p| p.unwrap()[2] == 1.), "{got:?}");
}

/// Beside its own border a face is met within the tolerance, on the border; and what lies
/// behind another object is not met, however steep the face.
#[test]
fn a_border_counts_within_the_tolerance_and_a_farther_meeting_does_not() {
    let cvs = flat(3., 2.);
    let s = plane(&cvs);
    let f = Face::new(TOP, &s, &[], TOL).unwrap();
    assert_eq!(one(&f, [2. + 0.5 * TOL, 1.]), Some([2., 1., 3.]));
    assert_eq!(one(&f, [-0.5 * TOL, 1.]), Some([0., 1., 3.]));
    assert!(one(&f, [2. + 3. * TOL, 1.]).is_none());
    // z = 1000 x: at x = 0.5 the depth is -500.
    let steep = [
        [0., 0., 0., 1.],
        [0., 1., 0., 1.],
        [1., 0., 1000., 1.],
        [1., 1., 1000., 1.],
    ];
    let steep = steep.concat();
    let s = plane(&steep);
    let f = Face::new(TOP, &s, &[], TOL).unwrap();
    assert!(f.first([0.5, 0.5], -500.01).is_none());
    let (depth, p) = f.first([0.5, 0.5], -499.99).unwrap();
    assert!((depth + 500.).abs() < 1e-9 && (p[2] - 500.).abs() < 1e-9);
}

/// A cylinder of radius 1 along Y in four rational spans.
#[test]
fn a_cylinder_is_met_exactly_on_its_near_side() {
    let w = 0.5f64.sqrt();
    let ring: [[f64; 3]; 9] = [
        [1., 0., 1.],
        [1., 1., w],
        [0., 1., 1.],
        [-1., 1., w],
        [-1., 0., 1.],
        [-1., -1., w],
        [0., -1., 1.],
        [1., -1., w],
        [1., 0., 1.],
    ];
    let mut cvs = Vec::new();
    for [x, z, w] in ring {
        cvs.extend([x, 0., z, w, x, 5., z, w]);
    }
    let ku = [0., 0., 1., 1., 2., 2., 3., 3., 4., 4.];
    let s = surface([2, 1], [9, 2], [&ku, &[0., 1.]], &cvs);
    let f = Face::new(TOP, &s, &[], TOL).unwrap();
    for x in [-0.999, -0.6, -0.1, 0.0, 0.3, 0.8, 0.99] {
        let p = one(&f, [x, 2.5]).expect("on the cylinder");
        assert!((p[0] - x).abs() < 1e-14 && (p[1] - 2.5).abs() < 1e-14);
        assert!((p[2] - (1. - x * x).sqrt()).abs() < 1e-13, "{p:?} at {x}");
    }
    assert!(one(&f, [1.01, 2.5]).is_none());
    assert!(one(&f, [0.3, 5.01]).is_none());
}

/// One span of high degree that folds over itself: the topmost sheet, wherever it is, as a
/// dense sampling of the surface finds it.
#[test]
fn the_first_sheet_of_a_folded_surface_is_never_overlooked() {
    let (n, m) = (8usize, 6usize);
    let mut seed = 7u64;
    let mut random = || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) as f64 / (1u64 << 31) as f64
    };
    let ends = |p: usize| [vec![0.; p], vec![1.; p]].concat();
    let (ku, kv) = (ends(n - 1), ends(m - 1));
    let (mut met, mut layers) = (0, 0);
    for _ in 0..4 {
        let mut cvs = Vec::new();
        for i in 0..n {
            for j in 0..m {
                let x = i as f64 + 9. * (random() - 0.5);
                let y = j as f64 + 5. * (random() - 0.5);
                cvs.extend([x, y, 6. * random(), 1.0 + random()]);
            }
        }
        let s = surface([n - 1, m - 1], [n, m], [&ku, &kv], &cvs);
        let f = Face::new(TOP, &s, &[], TOL).unwrap();
        // The surface as fine triangles, for comparison only.
        let k = 160usize;
        let mut v: Vec<P3> = Vec::new();
        for a in 0..=k {
            for b in 0..=k {
                v.push(s.eval_point(a as f64 / k as f64, b as f64 / k as f64));
            }
        }
        let mut t = Vec::new();
        for a in 0..k {
            for b in 0..k {
                let at = |a: usize, b: usize| (a * (k + 1) + b) as u32;
                t.push([at(a, b), at(a + 1, b), at(a + 1, b + 1)]);
                t.push([at(a, b), at(a + 1, b + 1), at(a, b + 1)]);
            }
        }
        let grid = Grid::over([0.13, 0.17], [6.9, 4.9], 0.21).unwrap();
        let exact = first_points(TOP, &grid, std::slice::from_ref(&f), &[], TOL);
        let near = first_points(TOP, &grid, &[], &[(&v, &t)], TOL);
        let mut apart = 0;
        for (e, a) in exact.iter().zip(&near) {
            match (e, a) {
                (Some(e), Some(a)) => {
                    met += 1;
                    // Never below what the triangles show, but where a sheet turns back.
                    apart += usize::from((e[2] - a[2]).abs() > 0.02);
                }
                (None, None) => {}
                _ => apart += 1,
            }
        }
        // Rays that graze a fold may differ; those are few.
        assert!(apart * 50 <= exact.len(), "{apart} of {}", exact.len());
        let below = Frame([[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]]);
        let g = Face::new(below, &s, &[], TOL).unwrap();
        let other = first_points(below, &grid, std::slice::from_ref(&g), &[], TOL);
        layers += (exact.iter().zip(&other))
            .filter(|(a, b)| matches!((a, b), (Some(a), Some(b)) if a[2] - b[2] > 0.1))
            .count();
    }
    assert!(met > 500 && layers > 100, "{met} {layers}");
}

/// A square face with a square and a round hole: inside, in the holes and on the borders.
#[test]
fn trims_decide_and_their_borders_count() {
    let cvs = flat(2., 1.);
    let s = plane(&cvs);
    let outer = sides(&[[0.1, 0.1], [0.9, 0.1], [0.9, 0.9], [0.1, 0.9]]);
    let hole = sides(&[[0.2, 0.2], [0.2, 0.4], [0.4, 0.4], [0.4, 0.2]]);
    // A circle of radius 0.1 about (0.7, 0.7).
    let w = 0.5f64.sqrt();
    let unit: [[f64; 3]; 9] = [
        [1., 0., 1.],
        [1., 1., w],
        [0., 1., 1.],
        [-1., 1., w],
        [-1., 0., 1.],
        [-1., -1., w],
        [0., -1., 1.],
        [1., -1., w],
        [1., 0., 1.],
    ];
    let round: Vec<f64> = unit
        .iter()
        .flat_map(|[x, y, w]| [(0.7 + 0.1 * x) * w, (0.7 + 0.1 * y) * w, 0., *w])
        .collect();
    let knots = [0., 0., 1., 1., 2., 2., 3., 3., 4., 4.];
    let loops = [
        trims(&outer),
        trims(&hole),
        vec![(3, &knots[..], &round[..])],
    ];
    let f = Face::new(TOP, &s, &loops, TOL).unwrap();
    let on = |x: f64, y: f64| one(&f, [x, y]).is_some();
    assert!(on(0.5, 0.5) && on(0.15, 0.3) && on(0.5, 0.2) && on(0.5, 0.7));
    assert!(!on(0.05, 0.5) && !on(0.95, 0.5) && !on(0.5, 0.95));
    assert!(!on(0.3, 0.3) && !on(0.3, 0.2 + 1e-5) && !on(0.7, 0.7));
    // Borders and corners, and the circle to within the tolerance.
    assert!(on(0.1, 0.5) && on(0.9, 0.5) && on(0.5, 0.9) && on(0.9, 0.9) && on(0.1, 0.1));
    assert!(on(0.2, 0.3) && on(0.4, 0.4) && on(0.8, 0.7));
    assert!(!on(0.9 + 1e-5, 0.5) && !on(0.1 - 1e-5, 0.5));
    let r = 0.1 * w;
    assert!(!on(0.7 + r - 1e-5, 0.7 + r - 1e-5) && on(0.7 + r + 1e-5, 0.7 + r + 1e-5));
}

#[test]
fn a_mesh_is_met_on_its_nearest_triangle() {
    // A unit box from z = 0 to 1 as twelve triangles, and a slanted triangle above a part.
    let v: Vec<P3> = (0..8)
        .map(|k| [(k & 1) as f64, (k >> 1 & 1) as f64, (k >> 2) as f64])
        .collect();
    let quads = [
        [0, 1, 3, 2],
        [4, 5, 7, 6],
        [0, 1, 5, 4],
        [2, 3, 7, 6],
        [0, 2, 6, 4],
        [1, 3, 7, 5],
    ];
    let t: Vec<[u32; 3]> = quads
        .iter()
        .flat_map(|q| [[q[0], q[1], q[2]], [q[0], q[2], q[3]]])
        .collect();
    let roof = [[-1., 0., 2.], [0.5, 0., 5.], [-1., 1., 2.]];
    let grid = Grid::over([0., 0.], [1.5, 1.], 0.5).unwrap();
    let meshes: [(&[P3], &[[u32; 3]]); 2] = [(&v, &t), (&roof, &[[0, 1, 2]])];
    let got = first_points(TOP, &grid, &[], &meshes, TOL);
    let z: Vec<Option<f64>> = got.iter().map(|p| p.map(|p| p[2])).collect();
    let (a, b, one) = (Some(4.), Some(5.), Some(1.));
    assert_eq!(z[..4], [a, b, one, None]);
    assert_eq!(z[4..], [one, one, one, None, one, one, one, None]);
    assert_eq!(got[5], Some([0.5, 0.5, 1.]));
}

#[test]
fn a_covering_grid_reaches_every_side_with_even_steps() {
    // The corners in any order; the steps at most the spacing, and at least three.
    let g = Grid::covering([5., 1.], [1., 8.], 1.5).unwrap();
    assert_eq!((g.start, g.count), ([1., 1.], [4, 6]));
    assert!((g.step[0] - 4. / 3.).abs() < 1e-15 && (g.step[1] - 1.4).abs() < 1e-15);
    let end = g.at(3, 5);
    assert!((end[0] - 5.).abs() < 1e-14 && (end[1] - 8.).abs() < 1e-14);
    // 0.3 / 0.1 is a little less than 3, 0.6 / 0.1 a little less than 6.
    assert_eq!(
        Grid::covering([0., 0.], [0.3, 0.6], 0.1).unwrap().count,
        [4, 7]
    );
    assert_eq!(
        Grid::covering([0., 0.], [1.1, 7.7], 0.11).unwrap().count,
        [11, 71]
    );
    assert_eq!(
        Grid::covering([0., 0.], [1., 1.], 9.).unwrap().count,
        [4, 4]
    );
    for (b, s) in [([0., 1.], 1.), ([1., 1.], 0.), ([1., f64::NAN], 1.)] {
        assert!(Grid::covering([0., 0.], b, s).is_none());
    }
    let h = g.halved();
    assert_eq!((h.start, h.count), (g.start, [7, 11]));
    assert_eq!(h.at(6, 10), g.at(3, 5));
}

#[test]
fn a_counted_grid_has_its_counts_and_both_corners() {
    let g = Grid::counted([1., 5.], [-1.5, 6.], [6, 3]).unwrap();
    assert_eq!((g.start, g.step, g.count), ([1., 5.], [-0.5, 0.5], [6, 3]));
    assert_eq!((g.at(5, 2), g.total()), ([-1.5, 6.], 18));
    for count in [[1, 3], [3, 1], [0, 0]] {
        assert!(Grid::counted([0., 0.], [1., 1.], count).is_none());
    }
    for b in [[0., 1.], [1., 0.], [f64::NAN, 1.], [1., f64::INFINITY]] {
        assert!(Grid::counted([0., 0.], b, [4, 4]).is_none(), "{b:?}");
    }
}

/// What rays that all meet the height field `z` see.
fn field(frame: Frame, g: &Grid, z: impl Fn(f64, f64) -> f64) -> Vec<Option<P3>> {
    let h = g.halved();
    (0..h.total())
        .map(|k| {
            let [x, y] = h.at(k % h.count[0], k / h.count[0]);
            Some(frame.world([x, y, z(x, y)]))
        })
        .collect()
}

/// A cubic depth is met exactly everywhere, in a slanted view too, over a rectangle that is
/// longer one way than the other.
#[test]
fn a_cubic_depth_is_draped_exactly() {
    let slanted = Frame([[0.6, 0.8, 0.], [0., 0., 1.], [0.8, -0.6, 0.]]);
    let z = |x: f64, y: f64| 0.2 * x * x * x - x * y * y + 0.5 * y * y * y + x - 3.;
    for frame in [TOP, slanted] {
        let g = Grid::covering([-1., 0.], [2., 1.5], 0.4).unwrap();
        let d = drape(frame, &g, &field(frame, &g, z), 100.).unwrap();
        assert_eq!(
            (d.missed, d.surface.degree, d.surface.count),
            (0, [3, 3], [9, 5])
        );
        assert!(d.deviation < 1e-12, "{}", d.deviation);
        for (u, v) in [(0., 0.), (3., 1.5), (0.123, 1.4), (2.71, 0.05), (1.5, 0.77)] {
            let p = frame.local(d.surface.point(u, v));
            let want = [u - 1., v, z(u - 1., v)];
            assert!(
                (0..3).all(|k| (p[k] - want[k]).abs() < 1e-12),
                "{p:?} {want:?}"
            );
        }
    }
}

/// The surface passes through the points of the grid, and what lies between them is
/// measured, not hidden.
#[test]
fn the_deviation_between_the_points_is_measured() {
    let g = Grid::covering([0., 0.], [4., 3.], 1.).unwrap();
    let mut seen = field(TOP, &g, |_, _| 0.);
    // A spike of 0.75 midway between points, 9 rays a row: place (3, 2) of the halved grid.
    seen[2 * 9 + 3] = Some([1.5, 1., 0.75]);
    let d = drape(TOP, &g, &seen, 1.).unwrap();
    assert!((d.deviation - 0.75).abs() < 1e-12, "{}", d.deviation);
    assert!(d.surface.poles.iter().all(|p| p[2].abs() < 1e-12));
    // The same spike on a point: the surface goes there and nothing is missed.
    let mut seen = field(TOP, &g, |_, _| 0.);
    seen[2 * 9 + 4] = Some([2., 1., 0.75]);
    let d = drape(TOP, &g, &seen, 1.).unwrap();
    assert!((d.surface.point(2., 1.)[2] - 0.75).abs() < 1e-12);
    assert!(d.surface.point(1., 1.)[2].abs() < 1e-12);
    assert!(d.deviation > 0.1, "it swings between the points");
}

#[test]
fn where_nothing_is_met_the_surface_lies_at_the_floor() {
    let g = Grid::covering([0., 0.], [3., 3.], 1.).unwrap();
    let mut seen = vec![None; g.halved().total()];
    assert!(drape(TOP, &g, &seen, 2.).is_none(), "nothing at all");
    seen[8] = Some([0.5, 0.5, 4.]);
    assert!(drape(TOP, &g, &seen, 2.).is_none(), "only between points");
    // Row 2 of 7 rays: the point (1, 1) at depth 1, and (2, 1) at depth 5, below the floor.
    seen[2 * 7 + 2] = Some([1., 1., -1.]);
    seen[2 * 7 + 4] = Some([2., 1., -5.]);
    let d = drape(TOP, &g, &seen, 2.).unwrap();
    assert_eq!(d.missed, 15);
    assert!((d.surface.point(1., 1.)[2] + 1.).abs() < 1e-12);
    for (u, v) in [(2., 1.), (0., 0.), (3., 3.)] {
        assert!((d.surface.point(u, v)[2] + 2.).abs() < 1e-12);
    }
    // A meeting at the very floor counts.
    let all = field(TOP, &g, |_, _| 2.);
    assert_eq!(drape(TOP, &g, &all, 2.).unwrap().missed, 0);
    assert!(drape(TOP, &g, &all[1..], 2.).is_none(), "a ray too few");
    assert!(drape(TOP, &g, &all, f64::INFINITY).is_none());
}
