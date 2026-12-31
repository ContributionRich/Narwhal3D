//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! Acceptance tests for PolylineOnMesh (`mesh_path`, #1648), MeshSplit (#1654) and
//! MeshTrim (#1744), both `mesh_split`.
use narwhal_pure_core::detmath::DetMath;
use narwhal_pure_core::mesh_path::{closest_point, polyline_on_mesh, PathRefused, Tri, P3};
use narwhal_pure_core::mesh_split::{
    area, curtain, split, split_and_cuts, trim, wall, Piece, Split, Trimmed,
};
use narwhal_pure_core::nearest::Nurbs;

/// A box [0,2]x[0,3]x[0,1] meshed as openNURBS stores MeshBox: each side its own four
/// vertices (unwelded), two triangles.
fn mesh_box() -> (Vec<P3>, Vec<Tri>) {
    let c = |i: usize| {
        [
            2.0 * (i & 1) as f64,
            3.0 * ((i >> 1) & 1) as f64,
            ((i >> 2) & 1) as f64,
        ]
    };
    let sides = [
        [0, 2, 3, 1],
        [4, 5, 7, 6],
        [0, 1, 5, 4],
        [2, 6, 7, 3],
        [0, 4, 6, 2],
        [1, 3, 7, 5],
    ];
    let (mut v, mut t) = (Vec::new(), Vec::new());
    for s in sides {
        let b = v.len() as u32;
        v.extend(s.map(c));
        t.push([b, b + 1, b + 2]);
        t.push([b, b + 2, b + 3]);
    }
    (v, t)
}

/// An n x n grid of the square [x0,x1]x[y0,y1] in plane z (or the other axes, `axes`).
fn sheet(n: u32, lo: [f64; 2], hi: [f64; 2], at: f64, axes: [usize; 3]) -> (Vec<P3>, Vec<Tri>) {
    let mut v = Vec::new();
    for j in 0..=n {
        for i in 0..=n {
            let mut p = [0.0; 3];
            p[axes[0]] = lo[0] + (hi[0] - lo[0]) * i as f64 / n as f64;
            p[axes[1]] = lo[1] + (hi[1] - lo[1]) * j as f64 / n as f64;
            p[axes[2]] = at;
            v.push(p);
        }
    }
    let mut t = Vec::new();
    for j in 0..n {
        for i in 0..n {
            let a = j * (n + 1) + i;
            t.push([a, a + 1, a + n + 2]);
            t.push([a, a + n + 2, a + n + 1]);
        }
    }
    (v, t)
}

#[test]
fn polyline_on_flat_mesh_is_straight() {
    let (v, t) = sheet(4, [0.0, 0.0], [4.0, 4.0], 0.0, [0, 1, 2]);
    let p = polyline_on_mesh(&v, &t, [0.3, 0.2, 0.0], [3.7, 2.9, 0.0], 1e-6).unwrap();
    assert_eq!(p, vec![[0.3, 0.2, 0.0], [3.7, 2.9, 0.0]]);
}

#[test]
fn polyline_on_box_bends_over_the_shared_edge() {
    let (v, t) = mesh_box();
    // Top (z = 1) to the side x = 2.
    let a = [0.5, 1.0, 1.0];
    let b = [2.0, 2.0, 0.4];
    let p = polyline_on_mesh(&v, &t, a, b, 1e-6).unwrap();
    assert_eq!(p.len(), 3, "{p:?}");
    let near = |x: P3, y: P3| (0..3).all(|i| (x[i] - y[i]).abs() < 1e-12);
    assert!(near(p[0], a) && near(p[2], b), "{p:?}");
    // The bend is on the edge x = 2, z = 1.
    assert!(
        (p[1][0] - 2.0).abs() < 1e-12 && (p[1][2] - 1.0).abs() < 1e-12,
        "{p:?}"
    );
    for q in &p {
        assert!(closest_point(&v, &t, *q).unwrap().distance <= 1e-9);
    }
    // Every segment lies on the mesh (its middle too).
    for w in p.windows(2) {
        let m = [0, 1, 2].map(|i| (w[0][i] + w[1][i]) / 2.0);
        assert!(closest_point(&v, &t, m).unwrap().distance <= 1e-9);
    }
}

#[test]
fn polyline_off_mesh_is_refused() {
    let (v, t) = mesh_box();
    let r = polyline_on_mesh(&v, &t, [0.5, 1.0, 1.5], [2.0, 2.0, 0.4], 1e-6);
    assert_eq!(r, Err(PathRefused::OffMesh));
}

#[test]
fn split_sheet_by_crossing_sheet_keeps_area() {
    let (v, t) = sheet(3, [0.0, 0.0], [3.0, 3.0], 0.0, [0, 1, 2]);
    // The plane x = 1.3 (spanning y in [-1, 4], z in [-1, 1]).
    let cutter = sheet(1, [-1.0, -1.0], [4.0, 1.0], 1.3, [1, 2, 0]);
    let pieces = split(&v, &t, &[cutter]).expect("split");
    assert_eq!(pieces.len(), 2);
    let areas: Vec<f64> = pieces
        .iter()
        .map(|p| area(&p.vertices, &p.triangles))
        .collect();
    assert!((areas.iter().sum::<f64>() - 9.0).abs() < 1e-9, "{areas:?}");
    let mut sorted = areas.clone();
    sorted.sort_by(f64::total_cmp);
    assert!(
        (sorted[0] - 3.9).abs() < 1e-9 && (sorted[1] - 5.1).abs() < 1e-9,
        "{areas:?}"
    );
    for p in &pieces {
        let left = p.vertices.iter().all(|q| q[0] <= 1.3 + 1e-12);
        let right = p.vertices.iter().all(|q| q[0] >= 1.3 - 1e-12);
        assert!(left || right, "a piece crosses the cut");
    }
}

#[test]
fn split_cutter_that_misses_is_none() {
    let (v, t) = sheet(3, [0.0, 0.0], [3.0, 3.0], 0.0, [0, 1, 2]);
    let away = sheet(1, [-1.0, -1.0], [4.0, 1.0], 7.0, [1, 2, 0]);
    assert!(split(&v, &t, &[away]).is_none());
    // A cutter that only reaches halfway across does not separate it either.
    let nick = sheet(1, [-1.0, -1.0], [1.5, 1.0], 1.3, [1, 2, 0]);
    assert!(split(&v, &t, &[nick]).is_none());
}

#[test]
fn split_box_by_plane_is_two_closed_halves() {
    let (v, t) = mesh_box();
    let cutter = sheet(2, [-1.0, -1.0], [4.0, 2.0], 1.0, [1, 2, 0]);
    let pieces = split(&v, &t, &[cutter]).expect("split");
    assert_eq!(pieces.len(), 2);
    let total: f64 = pieces.iter().map(|p| area(&p.vertices, &p.triangles)).sum();
    assert!((total - 22.0).abs() < 1e-9);
}

/// A polyline's wall along Z cuts a sheet exactly along the polyline's projection; a
/// segment along the direction has no wall and is refused.
#[test]
fn a_polyline_curtain_cuts_exactly_along_its_projection() {
    let (v, t) = sheet(4, [0.0, 0.0], [4.0, 4.0], 0.0, [0, 1, 2]);
    let wall = curtain(
        &[[-1.0, 1.3, 9.0], [2.7, 1.3, 9.0], [2.7, -1.0, 9.0]],
        [0.0, 0.0, 1.0],
        20.0,
    )
    .expect("a wall");
    let pieces = split(&v, &t, &[wall]).expect("split");
    assert_eq!(pieces.len(), 2);
    let mut a: Vec<f64> = pieces
        .iter()
        .map(|p| area(&p.vertices, &p.triangles))
        .collect();
    a.sort_by(f64::total_cmp);
    assert!((a[0] - 2.7 * 1.3).abs() < 1e-12, "{a:?}");
    assert!((a[0] + a[1] - 16.0).abs() < 1e-12, "{a:?}");
    assert!(curtain(&[[0.0; 3], [0.0, 0.0, 1.0]], [0.0, 0.0, 1.0], 5.0).is_none());
    assert!(curtain(&[[0.0; 3], [1.0, 0.0, 0.0]], [0.0; 3], 5.0).is_none());
}

/// A curve through straight pieces is a wall without deviation, right through the mesh
/// along the view, wherever along it the curve lies.
#[test]
fn split_box_by_the_wall_of_a_bent_line() {
    let (v, t) = mesh_box();
    let cvs = [
        [0.5, -1.0, 40.0, 1.0],
        [0.5, 1.5, 7.0, 1.0],
        [3.0, 1.5, -9.0, 1.0],
    ]
    .concat();
    let line = Nurbs::new(2, &[0.0, 1.0, 2.0], &cvs, false).unwrap();
    let w = wall(&line, [0.0, 0.0, -1.0], &v, 1e-3).unwrap();
    assert_eq!((w.vertices.len(), w.deviation), (6, 0.0));
    let s = split_and_cuts(&v, &t, &[(w.vertices, w.triangles)]).expect("split");
    let mut areas: Vec<f64> = s
        .pieces
        .iter()
        .map(|p| area(&p.vertices, &p.triangles))
        .collect();
    areas.sort_by(f64::total_cmp);
    // The corner 1.5 x 1.5 x 1: top, bottom and two of its sides.
    assert_eq!(areas.len(), 2);
    assert!((areas[0] - 7.5).abs() < 1e-9, "{areas:?}");
    assert!((areas[1] - 14.5).abs() < 1e-9, "{areas:?}");
    // The cut: 1.5 + 1.5 on top and bottom and 1 down each of the two sides.
    let long: f64 = s
        .cuts
        .iter()
        .map(|c| {
            let [a, b] = c.ends;
            (0..3).map(|k| (a[k] - b[k]).dpowi(2)).sum::<f64>().sqrt()
        })
        .sum();
    assert!((long - 8.0).abs() < 1e-9, "{long}");
    assert!(s.cuts.iter().all(|c| c.by == 0));
    // Nothing else is open: the pieces are closed but for their cut.
    for p in &s.pieces {
        assert!((open_length(p) - 8.0).abs() < 1e-9, "{}", open_length(p));
    }
}

/// The length of the edges of a piece that only one triangle has.
fn open_length(p: &Piece) -> f64 {
    let sides = |t: &Tri| [0, 1, 2].map(|e| [t[e], t[(e + 1) % 3]]);
    let mut count = std::collections::HashMap::new();
    for [a, b] in p.triangles.iter().flat_map(sides) {
        *count.entry([a.min(b), a.max(b)]).or_insert(0) += 1;
    }
    let at = |i: u32| p.vertices[i as usize];
    count
        .iter()
        .filter(|(_, n)| **n == 1)
        .map(|([a, b], _)| {
            (0..3)
                .map(|k| (at(*a)[k] - at(*b)[k]).dpowi(2))
                .sum::<f64>()
                .sqrt()
        })
        .sum()
}

/// The knots and control points of an exact circle about `c` at height `z`.
fn circle(c: [f64; 2], r: f64, z: f64) -> ([f64; 10], Vec<f64>) {
    let h = std::f64::consts::FRAC_1_SQRT_2;
    let cvs = [
        [1., 0., 1.],
        [1., 1., h],
        [0., 1., 1.],
        [-1., 1., h],
        [-1., 0., 1.],
        [-1., -1., h],
        [0., -1., 1.],
        [1., -1., h],
        [1., 0., 1.],
    ]
    .iter()
    .flat_map(|[x, y, w]| [(c[0] + r * x) * w, (c[1] + r * y) * w, z * w, *w])
    .collect();
    ([0., 0., 1., 1., 2., 2., 3., 3., 4., 4.], cvs)
}

/// Circles of 512 and 992 chords, so that neighbours meet at less than a degree: one of
/// 3,000 random cuts left a speck of no width as a piece, another a gap that joined the
/// disc to the rest.
#[test]
fn split_by_very_fine_circles_is_always_two_pieces() {
    let slanted: Vec<P3> = [0.0, 10.0]
        .iter()
        .flat_map(|y| [[0.0, *y, 0.0], [10.0, *y, 7.88687498778374]])
        .collect();
    let bumps = [
        0.2659687541543511,
        0.8460303263803762,
        1.5312940521297909,
        0.12548110374183497,
        0.9349151038187871,
        1.5739828976618757,
        0.1921523251330376,
        1.0857899659703156,
        1.6669648432278759,
    ];
    let bumpy: Vec<P3> = (0..9)
        .map(|k| [5.0 * (k % 3) as f64, 5.0 * (k / 3) as f64, bumps[k]])
        .collect();
    let cases = [
        (
            slanted,
            1,
            [2.416790596606932, 6.2811975951466845],
            0.5932530202615887,
            2.9953290785309754e-5,
            512,
        ),
        (
            bumpy,
            2,
            [3.7999025754576152, 2.697449271716551],
            1.238417195335283,
            3.900837650148976e-5,
            992,
        ),
    ];
    for (v, n, c, r, tol, chords) in cases {
        let t = sheet(n, [0.0; 2], [1.0; 2], 0.0, [0, 1, 2]).1;
        let (knots, cvs) = circle(c, r, 3.0);
        let line = Nurbs::new(3, &knots, &cvs, true).unwrap();
        let w = wall(&line, [0.0, 0.0, -1.0], &v, tol).unwrap();
        assert_eq!(w.triangles.len(), 2 * chords);
        let pieces = split(&v, &t, &[(w.vertices, w.triangles)]).expect("split");
        assert_eq!(pieces.len(), 2);
        let total: f64 = pieces.iter().map(|p| area(&p.vertices, &p.triangles)).sum();
        assert!((total - area(&v, &t)).abs() < 1e-9, "{total}");
    }
}

/// A round hole through a box: the chords cross the diagonals of its sides everywhere, and
/// still each piece is open along the two circles only. The top is 0.9 round, off centre.
#[test]
fn split_box_by_a_round_wall_leaves_no_slits() {
    let (v, t) = mesh_box();
    let (c, r) = ([0.95, 1.3], 0.9);
    let (knots, cvs) = circle(c, r, 9.0);
    let circle = Nurbs::new(3, &knots, &cvs, true).unwrap();
    let w = wall(&circle, [0.0, 0.0, -1.0], &v, 1e-4).unwrap();
    assert!(w.deviation > 1e-6 && w.deviation <= 1e-4);
    let off = w.deviation;
    let s = split_and_cuts(&v, &t, &[(w.vertices, w.triangles)]).expect("split");
    // Two discs and the rest.
    assert_eq!(s.pieces.len(), 3);
    let round = 2.0 * std::f64::consts::PI * r;
    let mut total = 0.0;
    for p in &s.pieces {
        let a = area(&p.vertices, &p.triangles);
        total += a;
        let rims = if a > 10.0 { 2.0 } else { 1.0 };
        let open = open_length(p);
        assert!(
            open <= rims * round && open > rims * (round - 20.0 * off),
            "{open} of {}",
            rims * round
        );
        if rims == 1.0 {
            let disc = std::f64::consts::PI * r * r;
            assert!(a < disc && a > disc - round * off, "{a} {disc}");
        }
    }
    assert!((total - 22.0).abs() < 1e-9, "{total}");
}

/// An S-shaped cubic, straight at its middle, and a tilted view: the chords' distance is
/// within the tolerance and is the one measured against the curve's own formula.
#[test]
fn wall_of_an_s_curve_reports_its_deviation() {
    // x = 3 t, y = 3 t (1-t)^2 - 3 t^2 (1-t) = 3 t (1-t) (1-2t), z = 0.
    let cvs = [
        [0.0, 0.0, 0.0, 1.0],
        [1.0, 1.0, 0.0, 1.0],
        [2.0, -1.0, 0.0, 1.0],
        [3.0, 0.0, 0.0, 1.0],
    ]
    .concat();
    let s = Nurbs::new(4, &[0.0, 0.0, 0.0, 1.0, 1.0, 1.0], &cvs, false).unwrap();
    let (v, _) = mesh_box();
    let w = wall(&s, [0.0, 0.0, -1.0], &v, 1e-3).unwrap();
    assert!(w.deviation > 1e-5 && w.deviation <= 1e-3, "{}", w.deviation);
    let line: Vec<P3> = w.vertices.iter().step_by(2).copied().collect();
    let mut worst = 0.0f64;
    for k in 0..=3000 {
        let t = k as f64 / 3000.0;
        let (x, y) = (3.0 * t, 3.0 * t * (1.0 - t) * (1.0 - 2.0 * t));
        let near = line
            .windows(2)
            .map(|w| {
                let (a, b) = (w[0], w[1]);
                let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
                let u = ((x - a[0]) * dx + (y - a[1]) * dy) / (dx * dx + dy * dy);
                let u = u.clamp(0.0, 1.0);
                (x - a[0] - u * dx).dhypot(y - a[1] - u * dy)
            })
            .fold(f64::INFINITY, f64::min);
        worst = worst.max(near);
    }
    assert!(
        (worst - w.deviation).abs() < 0.05 * worst,
        "{worst} {}",
        w.deviation
    );
    // Seen from the side it lies on a line: one flat wall of the height of the mesh.
    let flat = wall(&s, [0.0, 1.0, 0.0], &v, 1e-3).unwrap();
    assert!(flat.deviation < 1e-12, "{}", flat.deviation);
    // A line along the view is a point in it.
    let up = [[1.0, 1.0, 0.0, 1.0], [1.0, 1.0, 5.0, 1.0]].concat();
    let up = Nurbs::new(2, &[0.0, 1.0], &up, false).unwrap();
    assert!(wall(&up, [0.0, 0.0, -1.0], &v, 1e-3).is_none());
}

/// Many cutter triangles: only those near a triangle of the mesh are tried, and the cut
/// goes the whole way through (40,000 of them on a mesh of 20,000).
#[test]
fn split_by_many_triangles_misses_none() {
    let (v, t) = sheet(100, [0.0, 0.0], [3.0, 3.0], 0.0, [0, 1, 2]);
    let cutter = sheet(142, [-1.0, -1.0], [4.0, 1.0], 1.3, [1, 2, 0]);
    let s = split_and_cuts(&v, &t, &[cutter]).expect("split");
    assert_eq!(s.pieces.len(), 2);
    let areas: Vec<f64> = s
        .pieces
        .iter()
        .map(|p| area(&p.vertices, &p.triangles))
        .collect();
    assert!((areas.iter().sum::<f64>() - 9.0).abs() < 1e-9, "{areas:?}");
    assert!(areas.iter().any(|a| (a - 3.9).abs() < 1e-9), "{areas:?}");
}

/// A long chord after a short one: an edge that lies on the cutters at its start and over
/// most of its length, but not between, does not part the pieces there.
#[test]
fn split_by_chords_of_very_different_length_leaves_no_crumbs() {
    let (v, t) = sheet(1, [0.0, 0.0], [4.0, 4.0], 0.0, [0, 1, 2]);
    // A slice of a sphere: three short chords between long ones.
    let line = [
        [3.6056, 0.0],
        [3.6056, 1.3394],
        [3.6297, 1.4229],
        [3.6300, 1.4243],
        [3.6306, 1.4298],
        [3.6465, 1.5429],
        [3.6465, 4.0],
    ];
    let mut wall = (Vec::new(), Vec::new());
    for [x, y] in line {
        wall.0.extend([[x, y, -1.0], [x, y, 1.0]]);
    }
    // The long ones first: they leave edges that go on past their ends.
    for k in [10, 2, 0, 8, 6, 4] {
        wall.1.extend([[k, k + 2, k + 3], [k, k + 3, k + 1]]);
    }
    let pieces = split(&v, &t, &[wall]).expect("split");
    assert_eq!(pieces.len(), 2);
    let twice: f64 = line
        .windows(2)
        .map(|w| (w[0][0] + w[1][0]) * (w[1][1] - w[0][1]))
        .sum();
    let left = pieces
        .iter()
        .map(|p| area(&p.vertices, &p.triangles))
        .fold(0.0, f64::max);
    assert!((left - twice / 2.0).abs() < 1e-9, "{left} {twice}");
}

/// A 4 x 3 sheet of unit squares in z = 0, four corners a face: vertex x + 5 y.
fn squares() -> (Vec<P3>, Vec<[u32; 4]>) {
    let v = (0..20)
        .map(|k| [(k % 5) as f64, (k / 5) as f64, 0.0])
        .collect();
    let f = (0..12)
        .map(|k| {
            let a = k % 4 + 5 * (k / 4);
            [a, a + 1, a + 6, a + 5]
        })
        .collect();
    (v, f)
}

/// The triangles of `f`, a quad from its first corner.
fn halves(f: &[[u32; 4]]) -> Vec<Tri> {
    f.iter()
        .flat_map(|f| [[f[0], f[1], f[2]], [f[0], f[2], f[3]]])
        .filter(|t| t[1] != t[2])
        .collect()
}

/// An upright square cutter through x = `at` (axis 0) or y = `at` (axis 1).
fn upright(axis: usize, at: f64) -> (Vec<P3>, Vec<Tri>) {
    let v = [[-9., -9.], [9., -9.], [9., 9.], [-9., 9.]].map(|[u, z]| {
        if axis == 0 {
            [at, u, z]
        } else {
            [u, at, z]
        }
    });
    (v.to_vec(), vec![[0, 1, 2], [0, 2, 3]])
}

/// The piece that has the place `q`.
fn piece_at(s: &Split, q: P3) -> usize {
    let far = |p: &Piece| {
        closest_point(&p.vertices, &p.triangles, q)
            .unwrap()
            .distance
    };
    (0..s.pieces.len())
        .find(|k| far(&s.pieces[*k]) < 1e-9)
        .expect("a piece")
}

/// A trimmed mesh as one piece, its new vertices after the mesh's own.
fn whole(v: &[P3], t: &Trimmed) -> Piece {
    let mut vertices = v.to_vec();
    vertices.extend(t.added.iter().map(|a| a.point));
    let triangles = halves(&t.faces);
    Piece {
        vertices,
        sources: vec![0; triangles.len()],
        triangles,
    }
}

/// #1744: the faces the cut does not take a part of keep their four corners; the others are
/// cut along the line, each new vertex once and nowhere a slit.
#[test]
fn trim_keeps_the_faces_beside_the_cut() {
    let (v, f) = squares();
    let s = split_and_cuts(&v, &halves(&f), &[upright(0, 1.5)]).unwrap();
    let t = trim(&v, &f, &s, piece_at(&s, [0.5, 0.5, 0.0])).unwrap();
    // The third and the fourth column.
    let stay: Vec<[u32; 4]> = f.iter().copied().filter(|q| q[0] % 5 >= 2).collect();
    let quads: Vec<[u32; 4]> = t.faces.iter().copied().filter(|q| q[2] != q[3]).collect();
    assert_eq!(quads, stay);
    // On x = 1.5: the four rows of corners, and the diagonal of each of the three squares.
    assert_eq!(t.added.len(), 7);
    assert!(t.added.iter().all(|a| (a.point[0] - 1.5).abs() < 1e-12));
    let left = whole(&v, &t);
    assert!((area(&left.vertices, &left.triangles) - 7.5).abs() < 1e-9);
    assert!((open_length(&left) - 11.0).abs() < 1e-9);
    // The other side is the rest.
    let t = trim(&v, &f, &s, piece_at(&s, [3.5, 0.5, 0.0])).unwrap();
    let left = whole(&v, &t);
    assert!((area(&left.vertices, &left.triangles) - 4.5).abs() < 1e-9);
}

/// Two cutters and one corner deleted: what they draw on the rest leaves no mark on it but
/// where a new vertex lies on the side of a face.
#[test]
fn trim_cuts_no_face_the_part_does_not_touch() {
    let (v, f) = squares();
    let cutters = [upright(0, 1.5), upright(1, 1.5)];
    let s = split_and_cuts(&v, &halves(&f), &cutters).unwrap();
    assert_eq!(s.pieces.len(), 4);
    let t = trim(&v, &f, &s, piece_at(&s, [0.5, 0.5, 0.0])).unwrap();
    let left = whole(&v, &t);
    assert!((area(&left.vertices, &left.triangles) - 9.75).abs() < 1e-9);
    // One mesh around the missing corner: its outline and no slit.
    assert!((open_length(&left) - 14.0).abs() < 1e-9);
    // Four squares lose a part or all, two more have a new vertex on a side.
    let quads = t.faces.iter().filter(|q| q[2] != q[3]).count();
    assert_eq!(quads, 6);
}

/// A new vertex says where it lies in the face it came from.
#[test]
fn trim_places_new_vertices_in_their_faces() {
    let (v, f) = squares();
    let s = split_and_cuts(&v, &halves(&f), &[upright(0, 1.25)]).unwrap();
    let t = trim(&v, &f, &s, piece_at(&s, [0.5, 0.5, 0.0])).unwrap();
    assert!(!t.added.is_empty());
    for a in &t.added {
        assert!((a.shares.iter().sum::<f64>() - 1.0).abs() < 1e-12);
        for (k, at) in a.point.iter().enumerate() {
            let mixed: f64 = (0..3)
                .map(|c| a.shares[c] * v[a.corners[c] as usize][k])
                .sum();
            assert!((mixed - at).abs() < 1e-12, "{a:?}");
        }
    }
}

/// The sides of a box that share no vertices share no new ones: 2 on the edges and 1 on the
/// diagonal of each of the four sides the plane cuts.
#[test]
fn trim_keeps_unwelded_sides_apart() {
    let (v, t) = mesh_box();
    let f: Vec<[u32; 4]> = t.iter().map(|t| [t[0], t[1], t[2], t[2]]).collect();
    let s = split_and_cuts(&v, &t, &[upright(0, 0.5)]).unwrap();
    let t = trim(&v, &f, &s, piece_at(&s, [0.0, 1.0, 0.5])).unwrap();
    assert_eq!(t.added.len(), 12);
    let left = whole(&v, &t);
    // 1.5 of the 2 along x: two sides 1.5 x 3, two 1.5 x 1 and the end 3 x 1.
    assert!((area(&left.vertices, &left.triangles) - 15.0).abs() < 1e-9);
}
