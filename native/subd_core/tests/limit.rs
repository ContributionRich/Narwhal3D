//! Limit evaluation: parity with openNURBS `ON_SubD` (G-SD2) and exactness of
//! regular bicubic patches (G-SD1).
//!
//! Each `tests/fixtures/limit/*.txt` holds a cage (`v`, `f`, `c` crease edge,
//! `p` pinned vertex) and the openNURBS limit dump `lv level id tag c3 l3 face
//! n3`: at subdivision level `level`, the vertex with control point `c3` has
//! limit point `l3` and, in the sector of its first face `face`, limit normal
//! `n3` (written by the S3 shim, `host_document::subd::limit`). Fixtures carry
//! valence-3 and valence-5 extraordinary vertices, darts, crease chains, cube
//! and pinned boundary corners and a concave corner: a regular-only cage
//! cannot expose a wrong extraordinary-vertex rule.

mod common;

use std::fs;
use std::path::Path;

use narwhal_detmath::DetMath;
use narwhal_subd_core::{
    eval_bicubic, limit_points, regular_patch, subdivide, subdivide_levels, Cage, FaceId, VertexTag,
};

struct Expected {
    level: u32,
    tag: char,
    control: [f64; 3],
    limit: [f64; 3],
    face: usize,
    normal: [f64; 3],
}

fn nums(it: &mut std::str::SplitWhitespace<'_>) -> [f64; 3] {
    [0, 1, 2].map(|_| it.next().unwrap().parse().unwrap())
}

fn load(name: &str) -> (Cage, Vec<Expected>) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/limit")
        .join(name);
    let text = fs::read_to_string(&path).expect("fixture");
    let (mut points, mut faces, mut creases, mut pins, mut expected) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for line in text.lines() {
        let mut it = line.split_whitespace();
        match it.next() {
            Some("v") => points.push(nums(&mut it)),
            Some("f") => {
                let n: usize = it.next().unwrap().parse().unwrap();
                let f: Vec<usize> = it.map(|x| x.parse().unwrap()).collect();
                assert_eq!(f.len(), n);
                faces.push(f);
            }
            Some("c") => {
                let a: usize = it.next().unwrap().parse().unwrap();
                creases.push((a, it.next().unwrap().parse::<usize>().unwrap()));
            }
            Some("p") => pins.push(it.next().unwrap().parse::<usize>().unwrap()),
            Some("lv") => {
                let level = it.next().unwrap().parse().unwrap();
                let _id: u32 = it.next().unwrap().parse().unwrap();
                let tag = it.next().unwrap().chars().next().unwrap();
                let control = nums(&mut it);
                let limit = nums(&mut it);
                let face = it.next().unwrap().parse().unwrap();
                let normal = nums(&mut it);
                expected.push(Expected {
                    level,
                    tag,
                    control,
                    limit,
                    face,
                    normal,
                });
            }
            _ => {}
        }
    }
    let mut cage = Cage::from_faces(&points, &faces).expect("fixture cage");
    for (a, b) in creases {
        let e = common::edge(&cage, a, b);
        cage.set_edge_crease(e, true).expect("crease");
    }
    for p in pins {
        let v = common::vertex(&cage, p);
        cage.set_corner(v, true).expect("pin");
    }
    (cage, expected)
}

fn tag_char(t: VertexTag) -> char {
    match t {
        VertexTag::Smooth => 'S',
        VertexTag::Crease => 'C',
        VertexTag::Corner => 'K',
        VertexTag::Dart => 'D',
    }
}

fn close(a: [f64; 3], b: [f64; 3], tol: f64) -> bool {
    (0..3).all(|k| (a[k] - b[k]).abs() <= tol)
}

/// The vertex is a corner whose sector holding `face` turns through more than pi.
fn concave(cage: &Cage, got: &narwhal_subd_core::VertexLimit, face: FaceId) -> bool {
    let v = got.vertex;
    if cage.vertex_tag(v).unwrap() != VertexTag::Corner {
        return false;
    }
    let sector = got
        .sectors
        .iter()
        .find(|s| s.faces.contains(&face))
        .unwrap();
    let p = cage.point(v).unwrap();
    let angle: f64 = sector
        .faces
        .iter()
        .map(|&f| {
            let vs = cage.face_vertices(f).unwrap();
            let k = vs.iter().position(|&x| x == v).unwrap();
            let n = vs.len();
            let a = cage.point(vs[(k + 1) % n]).unwrap();
            let b = cage.point(vs[(k + n - 1) % n]).unwrap();
            let d = |x: [f64; 3]| [x[0] - p[0], x[1] - p[1], x[2] - p[2]];
            let (a, b) = (d(a), d(b));
            let dot = a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
            let na = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
            let nb = (b[0] * b[0] + b[1] * b[1] + b[2] * b[2]).sqrt();
            (dot / (na * nb)).clamp(-1.0, 1.0).dacos()
        })
        .sum();
    angle > std::f64::consts::PI + 1e-9
}

/// openNURBS face rank -> Rust face index, level by level. Both build child
/// `k` of a face at its corner `k`, parents in order; a level-0 face keeps the
/// fixture's corner order in both, but an openNURBS child quad starts at the
/// edge point before its corner (`Internal_GlobalQuadSubdivideFace`) while a
/// Rust child starts at the corner, so deeper corners shift by one.
fn face_maps(levels: &[Cage]) -> Vec<Vec<usize>> {
    let mut maps = vec![(0..levels[0].face_count()).collect::<Vec<_>>()];
    for l in 1..levels.len() {
        let parent = &levels[l - 1];
        let sizes: Vec<usize> = parent
            .face_ids()
            .map(|f| parent.face_vertices(f).unwrap().len())
            .collect();
        let mut offset = vec![0; sizes.len()];
        for i in 1..sizes.len() {
            offset[i] = offset[i - 1] + sizes[i - 1];
        }
        let mut map = Vec::new();
        for &mp in &maps[l - 1] {
            for k in 0..sizes[mp] {
                let c = if l == 1 { k } else { (k + 3) % 4 };
                map.push(offset[mp] + c);
            }
        }
        maps.push(map);
    }
    maps
}

/// Every openNURBS limit point and sector normal is matched to 1e-9, in the
/// sector of the openNURBS face (mapped by `face_maps`, and it must hold the
/// vertex).
fn assert_matches_opennurbs(name: &str) {
    let (cage0, expected) = load(name);
    let top = expected.iter().map(|e| e.level).max().unwrap();
    let mut levels = vec![cage0];
    for _ in 0..top {
        let next = subdivide(levels.last().unwrap()).expect("subdivide");
        levels.push(next);
    }
    let maps = face_maps(&levels);
    let mut base = 1;
    let mut checked = 0;
    for (level, cage) in levels.iter().enumerate() {
        let limits = limit_points(cage).expect("limit");
        let faces: Vec<FaceId> = cage.face_ids().collect();
        let vertices: Vec<_> = cage.vertex_ids().collect();
        for e in expected.iter().filter(|e| e.level as usize == level) {
            let i = vertices
                .iter()
                .position(|&v| close(cage.point(v).unwrap(), e.control, 1e-12))
                .unwrap_or_else(|| panic!("{name}: no level-{level} vertex at {:?}", e.control));
            let got = &limits[i];
            assert_eq!(
                tag_char(cage.vertex_tag(vertices[i]).unwrap()),
                e.tag,
                "{name}: tag at {:?}",
                e.control
            );
            assert!(
                close(got.point, e.limit, 1e-9),
                "{name} L{level}: limit point at {:?}: {:?} != openNURBS {:?}",
                e.control,
                got.point,
                e.limit
            );
            let face = faces[maps[level][e.face - base]];
            assert!(
                cage.face_vertices(face).unwrap().contains(&vertices[i]),
                "{name} L{level}: openNURBS face {} is not at the vertex",
                e.face
            );
            let n = got.normal_at(face).expect("sector");
            // MEASURED: at a concave corner openNURBS points the normal
            // against the faces' winding (it measures the corner as its convex
            // complement); ours follows the winding like every other vertex.
            let want = if concave(cage, got, face) {
                e.normal.map(|c| -c)
            } else {
                e.normal
            };
            assert!(
                close(n, want, 1e-9),
                "{name} L{level}: normal at {:?} ({}): {:?} != openNURBS {:?}",
                e.control,
                e.tag,
                n,
                e.normal
            );
            checked += 1;
        }
        base += faces.len();
    }
    assert_eq!(checked, expected.len());
}

#[test]
fn unit_box_matches_opennurbs() {
    assert_matches_opennurbs("box_1x1x1.txt");
}

#[test]
fn box_3x2x4_matches_opennurbs() {
    assert_matches_opennurbs("box_3x2x4.txt");
}

#[test]
fn creased_box_matches_opennurbs() {
    assert_matches_opennurbs("box_crease_2x2x2.txt");
}

#[test]
fn darts_and_smooth_x_match_opennurbs() {
    assert_matches_opennurbs("box_darts_smoothx.txt");
}

#[test]
fn pinned_grid_matches_opennurbs() {
    assert_matches_opennurbs("grid_pinned.txt");
}

#[test]
fn concave_corner_matches_opennurbs() {
    assert_matches_opennurbs("l_sheet_concave_corner.txt");
}

#[test]
fn pentagon_prism_matches_opennurbs() {
    assert_matches_opennurbs("pentagon_prism.txt");
}

#[test]
fn pyramid_matches_opennurbs() {
    assert_matches_opennurbs("pyramid.txt");
}

/// A bumpy 6x5 sheet with pinned corners and one interior crease row: it has
/// interior regular faces, crease-side faces and corner faces.
fn bumpy_sheet() -> Cage {
    let mut cage = common::grid(6, 5);
    let ids: Vec<_> = cage.vertex_ids().collect();
    let mut seed = 12345u64;
    for (k, &v) in ids.iter().enumerate() {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let z = ((seed >> 33) as f64 / (1u64 << 31) as f64) - 0.5;
        let p = cage.point(v).unwrap();
        cage.set_point(v, [p[0] + 0.1 * z, p[1] - 0.07 * z, z + 0.01 * k as f64])
            .unwrap();
    }
    for i in [0, 6, 35, 41] {
        cage.set_corner(ids[i], true).unwrap();
    }
    // Interior crease along row j = 3 from i = 0 to 6.
    for i in 0..6 {
        let e = common::edge(&cage, 3 * 7 + i, 3 * 7 + i + 1);
        cage.set_edge_crease(e, true).unwrap();
    }
    cage
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// (child corner k, parent (u, v)) -> child (u, v), for the child built at
/// the face's corner `k` by `subdivide`.
fn child_uv(k: usize, u: f64, v: f64) -> (f64, f64) {
    match k {
        0 => (2.0 * u, 2.0 * v),
        1 => (2.0 * v, 2.0 * (1.0 - u)),
        2 => (2.0 * (1.0 - u), 2.0 * (1.0 - v)),
        _ => (2.0 * (1.0 - v), 2.0 * u),
    }
}

fn corner_of(u: f64, v: f64) -> usize {
    match (u >= 0.5, v >= 0.5) {
        (false, false) => 0,
        (true, false) => 1,
        (true, true) => 2,
        (false, true) => 3,
    }
}

/// G-SD1: each regular patch equals its four children's patches (extracted
/// independently from the subdivided cage) at 100 random (u, v), to 1e-12,
/// and its corners equal the eigen-evaluated limit points.
#[test]
fn regular_patches_are_the_exact_limit() {
    let cage = bumpy_sheet();
    let fine = subdivide(&cage).unwrap();
    let fine_faces: Vec<FaceId> = fine.face_ids().collect();
    let limits = limit_points(&cage).unwrap();
    let vertices: Vec<_> = cage.vertex_ids().collect();
    let mut rng = Rng(7);
    let (mut regular, mut with_crease, mut with_corner) = (0, 0, 0);
    for (fi, f) in cage.face_ids().enumerate() {
        let Some(cp) = regular_patch(&cage, f).unwrap() else {
            continue;
        };
        regular += 1;
        let vs = cage.face_vertices(f).unwrap();
        let tags: Vec<_> = vs.iter().map(|&v| cage.vertex_tag(v).unwrap()).collect();
        with_crease += usize::from(tags.contains(&VertexTag::Crease));
        with_corner += usize::from(tags.contains(&VertexTag::Corner));
        for (k, (u, v)) in [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)]
            .into_iter()
            .enumerate()
        {
            let i = vertices.iter().position(|&x| x == vs[k]).unwrap();
            assert!(
                close(eval_bicubic(&cp, u, v), limits[i].point, 1e-12),
                "face {fi} corner {k}"
            );
        }
        let children: Vec<_> = (0..4)
            .map(|k| {
                regular_patch(&fine, fine_faces[4 * fi + k])
                    .unwrap()
                    .expect("child of a regular face is regular")
            })
            .collect();
        for _ in 0..100 {
            let (u, v) = (rng.next(), rng.next());
            let k = corner_of(u, v);
            let (cu, cv) = child_uv(k, u, v);
            let p = eval_bicubic(&cp, u, v);
            let c = eval_bicubic(&children[k], cu, cv);
            assert!(
                close(p, c, 1e-12),
                "face {fi} at ({u}, {v}): {p:?} != {c:?}"
            );
        }
    }
    assert!(
        regular >= 10 && with_crease >= 4 && with_corner >= 1,
        "{regular} {with_crease} {with_corner}"
    );
}

/// Faces at extraordinary vertices, darts and tagged neighbours are refused.
#[test]
fn irregular_faces_have_no_bicubic_patch() {
    let cube = common::cube();
    for f in cube.face_ids() {
        assert_eq!(regular_patch(&cube, f).unwrap(), None);
    }
    let fine = subdivide_levels(&cube, 2).unwrap();
    let count = fine
        .face_ids()
        .filter(|&f| regular_patch(&fine, f).unwrap().is_some())
        .count();
    // 96 level-2 quads; the 24 at the eight valence-3 vertices are not regular.
    assert_eq!(count, 96 - 24);
    // An unpinned sheet corner is a crease vertex with a 1-face sector.
    let sheet = common::grid(3, 3);
    let first = sheet.face_ids().next().unwrap();
    assert_eq!(regular_patch(&sheet, first).unwrap(), None);
}

/// A crease vertex with a three-face sector (the unpinned concave corner of
/// an L sheet) has sector coefficient 1/2 + cos(pi/3)/3, not 1/2: no face at it
/// or next to it through a smooth edge is a bicubic patch; faces away from it
/// are.
#[test]
fn faces_at_an_irregular_crease_vertex_are_refused() {
    let (mut cage, _) = load("l_sheet_concave_corner.txt");
    let concave = common::vertex(&cage, 10);
    cage.set_corner(concave, false).unwrap();
    assert_eq!(cage.vertex_tag(concave).unwrap(), VertexTag::Crease);
    let fine = subdivide(&cage).unwrap();
    let v = common::vertex(&fine, 10);
    let near: Vec<_> = fine
        .vertex_edges(v)
        .unwrap()
        .into_iter()
        .map(|e| {
            let [a, b] = fine.edge_vertices(e).unwrap();
            if a == v {
                b
            } else {
                a
            }
        })
        .chain([v])
        .collect();
    let (mut refused, mut kept) = (0, 0);
    for f in fine.face_ids() {
        let vs = fine.face_vertices(f).unwrap();
        let touches = vs.iter().any(|x| near.contains(x));
        match regular_patch(&fine, f).unwrap() {
            Some(_) => {
                assert!(
                    !touches,
                    "face {vs:?} next to the concave vertex got a patch"
                );
                kept += 1;
            }
            None => refused += usize::from(touches),
        }
    }
    assert!(refused >= 6 && kept >= 4, "{refused} {kept}");
}

/// A pinned sheet corner is a bicubic corner patch only when its corner angle
/// gives sector coefficient 1/2 (a right angle); a 60-degree corner is not.
#[test]
fn corner_patch_needs_a_right_angle() {
    let mut sheet = common::grid(3, 3);
    let corner = common::vertex(&sheet, 0);
    sheet.set_corner(corner, true).unwrap();
    let first = sheet.face_ids().next().unwrap();
    assert!(regular_patch(&sheet, first).unwrap().is_some());
    let next = common::vertex(&sheet, 1);
    sheet
        .set_point(next, [0.5, 0.866_025_403_784_438_6, 0.0])
        .unwrap();
    assert_eq!(regular_patch(&sheet, first).unwrap(), None);
}
