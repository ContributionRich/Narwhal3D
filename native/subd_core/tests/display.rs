//! The display mesh: every vertex is on the limit surface (openNURBS oracle and
//! exact bicubic patches), normals are the limit normals, and edge polylines run
//! along the limit curves of the cage edges.

mod common;

use std::fs;
use std::path::Path;

use narwhal_subd_core::{
    display_mesh, display_mesh_at, eval_bicubic, limit_points, regular_patch, Cage, DisplayMesh,
    EdgeTag, MAX_LEVEL, MAX_QUADS,
};

type P3 = [f64; 3];

fn close(a: P3, b: P3, tol: f64) -> bool {
    (0..3).all(|k| (a[k] - b[k]).abs() <= tol)
}

struct Expected {
    level: u32,
    limit: P3,
    face: usize,
    normal: P3,
}

/// Same fixture format as `tests/limit.rs`.
fn load(name: &str) -> (Cage, Vec<Expected>) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/limit")
        .join(name);
    let (mut points, mut faces, mut creases, mut pins, mut expected) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for line in fs::read_to_string(path).expect("fixture").lines() {
        let mut it = line.split_whitespace();
        let kind = it.next();
        let f: Vec<&str> = it.collect();
        let num = |k: usize| f[k].parse::<f64>().unwrap();
        let int = |k: usize| f[k].parse::<usize>().unwrap();
        match kind {
            Some("v") => points.push([num(0), num(1), num(2)]),
            Some("f") => faces.push((1..f.len()).map(int).collect::<Vec<_>>()),
            Some("c") => creases.push((int(0), int(1))),
            Some("p") => pins.push(int(0)),
            // lv level id tag c3 l3 face n3
            Some("lv") => expected.push(Expected {
                level: int(0) as u32,
                limit: [num(6), num(7), num(8)],
                face: int(9),
                normal: [num(10), num(11), num(12)],
            }),
            _ => {}
        }
    }
    let mut cage = Cage::from_faces(&points, &faces).expect("cage");
    for (a, b) in creases {
        let e = common::edge(&cage, a, b);
        cage.set_edge_crease(e, true).unwrap();
    }
    for p in pins {
        let v = common::vertex(&cage, p);
        cage.set_corner(v, true).unwrap();
    }
    (cage, expected)
}

const FIXTURES: [&str; 8] = [
    "box_1x1x1.txt",
    "box_3x2x4.txt",
    "box_crease_2x2x2.txt",
    "box_darts_smoothx.txt",
    "grid_pinned.txt",
    "l_sheet_concave_corner.txt",
    "pentagon_prism.txt",
    "pyramid.txt",
];

/// Number of level-`l` quads under each level-0 face, as ranges in level-`to`
/// quads: ancestors[g] = level-`to` quad range of openNURBS face rank `g` of
/// level `l` (the face maps of `tests/limit.rs`).
fn on_face_quads(cage: &Cage, l: u32, to: u32) -> Vec<(usize, usize)> {
    let sizes: Vec<usize> = cage
        .face_ids()
        .map(|f| cage.face_vertices(f).unwrap().len())
        .collect();
    let per_corner = 4usize.pow(to - 1);
    let mut out = Vec::new();
    let mut at = 0;
    for &n in &sizes {
        if l == 0 {
            out.push((at, at + n * per_corner));
        } else {
            let per = per_corner / 4usize.pow(l - 1);
            let quads = n * 4usize.pow(l - 1);
            for g in 0..quads {
                // openNURBS child k of a quad is the Rust child (k + 3) % 4.
                let mut rank = 0;
                let mut rest = g;
                let mut weight = 4usize.pow(l - 1);
                let corner = rest / weight;
                rank += corner * weight;
                rest %= weight;
                weight /= 4;
                while weight > 0 {
                    let k = rest / weight;
                    rank += (k + 3) % 4 * weight;
                    rest %= weight;
                    weight /= 4;
                }
                out.push((at + rank * per, at + (rank + 1) * per));
            }
        }
        at += n * per_corner;
    }
    out
}

fn mesh_vertices_of(
    mesh: &DisplayMesh,
    (a, b): (usize, usize),
) -> impl Iterator<Item = usize> + '_ {
    mesh.triangles[2 * a..2 * b]
        .iter()
        .flatten()
        .map(|&i| i as usize)
}

/// Every openNURBS limit point of levels 0..=2 is a vertex of the drawn mesh,
/// in a triangle under that openNURBS face, with its limit normal.
#[test]
fn mesh_vertices_are_opennurbs_limit_points_with_their_normals() {
    for name in FIXTURES {
        let (cage, expected) = load(name);
        let to = 3;
        let mesh = display_mesh_at(&cage, to).unwrap();
        assert_eq!(mesh.level, to);
        let mut base = 1;
        for l in 0..=2u32 {
            let quads = on_face_quads(&cage, l, to);
            for e in expected.iter().filter(|e| e.level == l) {
                let face = quads[e.face - base];
                let found = mesh_vertices_of(&mesh, face)
                    .find(|&i| close(mesh.positions[i], e.limit, 1e-9));
                let i = found.unwrap_or_else(|| panic!("{name} L{l}: {:?} not drawn", e.limit));
                // openNURBS flips the concave corner normal (see tests/limit.rs).
                let n = mesh.normals[i];
                let flipped = n.map(|c| -c);
                assert!(
                    close(n, e.normal, 1e-9)
                        || (name.starts_with("l_sheet") && close(flipped, e.normal, 1e-9)),
                    "{name} L{l}: normal {n:?} != {:?}",
                    e.normal
                );
            }
            base += quads.len();
        }
        for t in &mesh.triangles {
            let [a, b, c] = t.map(|i| mesh.positions[i as usize]);
            let (u, v) = (
                [b[0] - a[0], b[1] - a[1], b[2] - a[2]],
                [c[0] - a[0], c[1] - a[1], c[2] - a[2]],
            );
            let face = [
                u[1] * v[2] - u[2] * v[1],
                u[2] * v[0] - u[0] * v[2],
                u[0] * v[1] - u[1] * v[0],
            ];
            let n = mesh.normals[t[0] as usize];
            assert!(
                face[0] * n[0] + face[1] * n[1] + face[2] * n[2] > 0.0,
                "{name}: winding"
            );
        }
    }
}

/// On regular faces the drawn vertices are the bicubic patch at the dyadic
/// parameters, and together they cover every one of them.
#[test]
fn regular_faces_are_sampled_on_their_exact_patch() {
    let mut cage = common::grid(6, 5);
    let ids: Vec<_> = cage.vertex_ids().collect();
    for (k, &v) in ids.iter().enumerate() {
        let p = cage.point(v).unwrap();
        cage.set_point(v, [p[0], p[1], ((k * 37 % 11) as f64) * 0.13])
            .unwrap();
    }
    let level = 3;
    let mesh = display_mesh_at(&cage, level).unwrap();
    let n = 1 << level;
    let per = 4usize.pow(level);
    let mut patches = 0;
    for (fi, f) in cage.face_ids().enumerate() {
        let Some(cp) = regular_patch(&cage, f).unwrap() else {
            continue;
        };
        patches += 1;
        let drawn: Vec<P3> = mesh_vertices_of(&mesh, (per * fi, per * (fi + 1)))
            .map(|i| mesh.positions[i])
            .collect();
        let grid: Vec<P3> = (0..=n)
            .flat_map(|j| (0..=n).map(move |i| (i, j)))
            .map(|(i, j)| eval_bicubic(&cp, i as f64 / n as f64, j as f64 / n as f64))
            .collect();
        for p in &drawn {
            assert!(grid.iter().any(|g| close(*g, *p, 1e-9)), "face {fi}: {p:?}");
        }
        for g in &grid {
            assert!(
                drawn.iter().any(|p| close(*g, *p, 1e-9)),
                "face {fi}: {g:?}"
            );
        }
    }
    assert!(patches >= 12, "{patches}");
}

/// One polyline per cage edge, from the limit point of one end to the other,
/// through mesh vertices, consecutive points joined by a mesh edge.
#[test]
fn edge_curves_run_along_mesh_edges_between_the_limit_ends() {
    let (cage, _) = load("box_crease_2x2x2.txt");
    let mesh = display_mesh_at(&cage, 3).unwrap();
    assert_eq!(mesh.edges.len(), cage.edge_count());
    let limits = limit_points(&cage).unwrap();
    let vertices: Vec<_> = cage.vertex_ids().collect();
    let at = |p: P3| -> Vec<usize> {
        (0..mesh.positions.len())
            .filter(|&i| mesh.positions[i] == p)
            .collect()
    };
    let mut joined = std::collections::BTreeSet::new();
    for t in &mesh.triangles {
        for k in 0..3 {
            joined.insert((t[k] as usize, t[(k + 1) % 3] as usize));
        }
    }
    let mut creases = 0;
    for (e, drawn) in cage.edge_ids().zip(&mesh.edges) {
        assert_eq!(drawn.crease, cage.edge_tag(e).unwrap() == EdgeTag::Crease);
        creases += usize::from(drawn.crease);
        assert_eq!(drawn.points.len(), 9);
        let ends = cage.edge_vertices(e).unwrap();
        for (v, p) in ends.into_iter().zip([drawn.points[0], drawn.points[8]]) {
            let i = vertices.iter().position(|&x| x == v).unwrap();
            assert!(close(p, limits[i].point, 1e-9));
        }
        for w in drawn.points.windows(2) {
            assert!(at(w[0]).iter().any(|&a| at(w[1])
                .iter()
                .any(|&b| joined.contains(&(a, b)) || joined.contains(&(b, a)))));
        }
    }
    assert!(creases > 0 && creases < mesh.edges.len(), "{creases}");
}

/// A crease splits the vertex: one drawn vertex per sector normal.
#[test]
fn crease_vertices_are_split_by_normal() {
    let mut cube = common::cube();
    for e in cube.edge_ids().collect::<Vec<_>>() {
        cube.set_edge_crease(e, true).unwrap();
    }
    let mesh = display_mesh_at(&cube, 1).unwrap();
    // A fully creased cube is the cube: flat normals, sharp edges.
    for t in &mesh.triangles {
        let n = t.map(|i| mesh.normals[i as usize]);
        assert!(close(n[0], n[1], 1e-9) && close(n[0], n[2], 1e-9), "{n:?}");
    }
    // 6 face centres, 12 edge midpoints twice, 8 corners three times.
    assert_eq!(mesh.positions.len(), 6 + 24 + 24);
}

#[test]
fn level_adapts_to_curvature_and_size() {
    // A flat rectangle-bounded sheet with pinned corners needs one level.
    let mut sheet = common::grid(4, 3);
    for i in [0, 4, 15, 19] {
        let v = common::vertex(&sheet, i);
        sheet.set_corner(v, true).unwrap();
    }
    assert_eq!(display_mesh(&sheet).unwrap().level, 1);
    // Unpinned, its outline is round at the corners: the edges ask for more.
    assert!(display_mesh(&common::grid(4, 3)).unwrap().level > 1);
    let cube = display_mesh(&common::cube()).unwrap();
    assert_eq!(cube.level, MAX_LEVEL);
    assert_eq!(cube.triangles.len(), 2 * 6 * 4usize.pow(MAX_LEVEL));
    // A twisted quad with pinned corners has straight edges: only its normals
    // turn, and they ask for refinement.
    let points = [[0., 0., 0.], [1., 0., 0.], [1., 1., 1.], [0., 1., 0.]];
    let mut saddle = Cage::from_faces(&points, &[[0, 1, 2, 3]]).unwrap();
    for v in saddle.vertex_ids().collect::<Vec<_>>() {
        saddle.set_corner(v, true).unwrap();
    }
    assert!(display_mesh(&saddle).unwrap().level > 1);
    // A needle still turns sharply at the deepest level drawn, and stops there.
    let mut needle = common::cube();
    for v in needle.vertex_ids().collect::<Vec<_>>() {
        let p = needle.point(v).unwrap();
        needle.set_point(v, [p[0], p[1], 40.0 * p[2]]).unwrap();
    }
    assert_eq!(display_mesh(&needle).unwrap().level, MAX_LEVEL);
    // A large curved cage stops at the quad budget.
    let mut wavy = common::grid(30, 30);
    for (k, v) in wavy
        .vertex_ids()
        .collect::<Vec<_>>()
        .into_iter()
        .enumerate()
    {
        let p = wavy.point(v).unwrap();
        wavy.set_point(v, [p[0], p[1], (k % 3) as f64]).unwrap();
    }
    let big = display_mesh(&wavy).unwrap();
    assert_eq!(big.level, 1);
    assert!(big.triangles.len() / 2 <= MAX_QUADS);
    // Level 0 is drawn as level 1.
    assert_eq!(display_mesh_at(&common::cube(), 0).unwrap().level, 1);
}
