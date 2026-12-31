// SPDX-License-Identifier: GPL-3.0-or-later
//! OffsetMesh (#1742): a polygon mesh with every vertex moved a distance along its vertex
//! normal, and the closed mesh between two such copies.
//!
//! Faces are four vertex indices, a triangle repeating its last, as in [`crate::mesh_edit`].
//! Vertices at equal coordinates are one place (as `show_edges::classify_mesh_edges` reads
//! them): they share one normal, so an unwelded mesh does not tear open.
//!
//! OURS: the normal of a place is the mean of the unit normals of the faces there, each
//! weighted by the face's angle at the place. So a flat face cut into triangles counts as
//! the one face it is, whichever way it is cut. A face with no area has no say.
use crate::mesh_edit::{corners, Face, P3, ZERO_AREA};
use crate::mesh_orient::{faces_to_turn, turned};
use narwhal_detmath::DetMath;
use std::collections::{BTreeMap, HashMap};

/// Why a mesh is not offset.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Refused {
    /// A face names a vertex that is not there, or there is no face.
    NoFaces,
    /// Its faces run in different directions, so their normals point to different sides.
    Disagree,
    /// It has only one side.
    OneSided,
    /// The faces at this place have no area or cancel out, so it has no normal.
    NoNormal(P3),
    /// The distance is lost in the size of this place's coordinates, or leaves the numbers.
    Distance(P3),
    /// More than two faces meet at an edge, so a solid has no single side wall there.
    NonManifold,
    /// Its boundary passes this place twice, so two side walls would share an edge.
    Pinched(P3),
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: P3, b: P3, k: f64) -> P3 {
    [a[0] + b[0] * k, a[1] + b[1] * k, a[2] + b[2] * k]
}
fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn len(a: P3) -> f64 {
    dot(a, a).sqrt()
}

/// A sum of weighted unit normals at or below this fraction of its weights has cancelled.
const CANCELLED: f64 = 1e-9;

/// Per vertex, the first vertex at its place.
fn places(v: &[P3]) -> Vec<u32> {
    let mut first: HashMap<[u64; 3], u32> = HashMap::new();
    (0u32..)
        .zip(v)
        // `+ 0.0`: minus zero is the same place as zero.
        .map(|(i, p)| *first.entry(p.map(|x| (x + 0.0).to_bits())).or_insert(i))
        .collect()
}

/// The unit normal of a face (`None`: it has no area).
fn face_normal(p: &[P3]) -> Option<P3> {
    let mut s = [0.0; 3];
    for i in 1..p.len() - 1 {
        s = add(s, cross(sub(p[i], p[0]), sub(p[i + 1], p[0])), 0.5);
    }
    let longest = (0..p.len())
        .map(|i| len(sub(p[(i + 1) % p.len()], p[i])))
        .fold(0.0, f64::max);
    let area = len(s);
    (area > ZERO_AREA * longest * longest).then(|| s.map(|x| x / area))
}

/// The unit normal of every vertex; zero for a vertex no face uses.
pub fn vertex_normals(v: &[P3], faces: &[Face]) -> Result<Vec<P3>, Refused> {
    let missing = |&k: &u32| k as usize >= v.len();
    if faces.is_empty() || faces.iter().flatten().any(missing) {
        return Err(Refused::NoFaces);
    }
    match faces_to_turn(v, faces) {
        Err(_) => return Err(Refused::OneSided),
        Ok(turn) if turn.contains(&true) => return Err(Refused::Disagree),
        Ok(_) => {}
    }
    let place = places(v);
    let mut sum = vec![([0.0; 3], 0.0); v.len()];
    let mut used = vec![false; v.len()];
    for f in faces {
        let c = corners(f);
        let p: Vec<P3> = c.iter().map(|&k| v[k as usize]).collect();
        let normal = face_normal(&p);
        for (i, &k) in c.iter().enumerate() {
            let at = place[k as usize] as usize;
            used[at] = true;
            let Some(n) = normal else { continue };
            let next = sub(p[(i + 1) % p.len()], p[i]);
            let last = sub(p[(i + p.len() - 1) % p.len()], p[i]);
            let angle = len(cross(next, last)).datan2(dot(next, last));
            sum[at].0 = add(sum[at].0, n, angle);
            sum[at].1 += angle;
        }
    }
    (0..v.len())
        .map(|k| {
            let at = place[k] as usize;
            let (s, weight) = sum[at];
            let l = len(s);
            if !used[at] {
                Ok([0.0; 3])
            } else if l > CANCELLED * weight {
                Ok(s.map(|x| x / l))
            } else {
                Err(Refused::NoNormal(v[k]))
            }
        })
        .collect()
}

/// Every vertex moved `distance` along its normal (`normals` as [`vertex_normals`] gives).
pub fn moved(v: &[P3], normals: &[P3], distance: f64) -> Result<Vec<P3>, Refused> {
    v.iter()
        .zip(normals)
        .map(|(&p, &n)| {
            let q = add(p, n, distance);
            let lost = q == p && n != [0.0; 3] && distance != 0.0;
            if lost || q.iter().any(|x| !x.is_finite()) {
                return Err(Refused::Distance(p));
            }
            Ok(q)
        })
        .collect()
}

/// The faces of the closed mesh between two copies of a mesh of `v.len()` vertices: vertex
/// `k` of the copy on the side of the normals keeps the index `k`, and of the other copy it
/// gets `v.len() + k`. The first copy keeps its faces, the second has them turned, and each
/// naked edge gets a quad between the two. Without naked edges the two copies are the
/// outside and the inside of a hollow mesh.
pub fn shell(v: &[P3], faces: &[Face]) -> Result<Vec<Face>, Refused> {
    let place = places(v);
    let n = v.len() as u32;
    let mut at: BTreeMap<[u32; 2], Vec<[u32; 2]>> = BTreeMap::new();
    for f in faces {
        let c = corners(f);
        for (i, &a) in c.iter().enumerate() {
            let b = c[(i + 1) % c.len()];
            let (p, q) = (place[a as usize], place[b as usize]);
            if p != q {
                at.entry([p.min(q), p.max(q)]).or_default().push([a, b]);
            }
        }
    }
    if at.values().any(|on| on.len() > 2) {
        return Err(Refused::NonManifold);
    }
    let mut out = faces.to_vec();
    out.extend(faces.iter().map(|f| turned(*f).map(|k| k + n)));
    let mut starts: BTreeMap<u32, usize> = BTreeMap::new();
    for [a, b] in at.values().filter(|on| on.len() == 1).map(|on| on[0]) {
        let from = place[a as usize];
        let count = starts.entry(from).or_default();
        *count += 1;
        if *count > 1 {
            return Err(Refused::Pinched(v[from as usize]));
        }
        // The face runs from a to b along this edge, so its wall runs from b to a.
        out.push([b, a, a + n, b + n]);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CUBE: [P3; 8] = [
        [0., 0., 0.],
        [1., 0., 0.],
        [1., 1., 0.],
        [0., 1., 0.],
        [0., 0., 1.],
        [1., 0., 1.],
        [1., 1., 1.],
        [0., 1., 1.],
    ];
    const CUBE_FACES: [Face; 6] = [
        [0, 3, 2, 1],
        [4, 5, 6, 7],
        [0, 1, 5, 4],
        [1, 2, 6, 5],
        [2, 3, 7, 6],
        [3, 0, 4, 7],
    ];
    /// An L of three unit squares in the plane z = 0 (its corner at (1, 1) goes inward).
    const L: [P3; 8] = [
        [0., 0., 0.],
        [1., 0., 0.],
        [2., 0., 0.],
        [0., 1., 0.],
        [1., 1., 0.],
        [2., 1., 0.],
        [0., 2., 0.],
        [1., 2., 0.],
    ];
    const L_FACES: [Face; 3] = [[0, 1, 4, 3], [1, 2, 5, 4], [3, 4, 7, 6]];

    fn close(a: P3, b: P3) {
        for k in 0..3 {
            assert!((a[k] - b[k]).abs() < 1e-14, "{a:?} {b:?}");
        }
    }

    /// The volume the faces enclose (divergence theorem), positive with outward normals.
    fn volume(v: &[P3], faces: &[Face]) -> f64 {
        let p = |k: u32| v[k as usize];
        faces
            .iter()
            .flat_map(|f| [[f[0], f[1], f[2]], [f[0], f[2], f[3]]])
            .map(|t| dot(p(t[0]), cross(p(t[1]), p(t[2]))) / 6.0)
            .sum()
    }

    /// Each edge, read by place, has one face each way.
    fn closed(v: &[P3], faces: &[Face]) -> bool {
        let place = places(v);
        let mut run: BTreeMap<(u32, u32), i32> = BTreeMap::new();
        for f in faces {
            let c = corners(f);
            for i in 0..c.len() {
                let (a, b) = (place[c[i] as usize], place[c[(i + 1) % c.len()] as usize]);
                *run.entry((a, b)).or_default() += 1;
            }
        }
        run.iter()
            .all(|((a, b), n)| *n == 1 && run.get(&(*b, *a)) == Some(&1))
    }

    /// The two copies `distance` and 0 away, as one closed mesh.
    fn thick(v: &[P3], faces: &[Face], distance: f64) -> (Vec<P3>, Vec<Face>) {
        let n = vertex_normals(v, faces).unwrap();
        let mut p = moved(v, &n, distance).unwrap();
        p.extend_from_slice(v);
        (p, shell(v, faces).unwrap())
    }

    /// By hand: a cube corner's normal is the diagonal, so the offset 1 moves each
    /// coordinate 1 / sqrt(3) away from the middle, and the vertex 1 in all.
    #[test]
    fn a_unit_cube_moves_each_vertex_one_along_its_diagonal() {
        let n = vertex_normals(&CUBE, &CUBE_FACES).unwrap();
        let k = 1.0 / 3f64.sqrt();
        for d in [1.0, -0.25] {
            for (p, q) in CUBE.iter().zip(moved(&CUBE, &n, d).unwrap()) {
                close(q, p.map(|x| if x > 0.5 { x + d * k } else { x - d * k }));
                assert!((len(sub(q, *p)) - f64::abs(d)).abs() < 1e-15);
            }
        }
    }

    /// The same normals whichever way the squares are cut into triangles, and with
    /// vertices of its own for each face.
    #[test]
    fn cut_and_unwelded_cubes_have_the_same_normals() {
        let whole = vertex_normals(&CUBE, &CUBE_FACES).unwrap();
        let mut cut = Vec::new();
        for (i, f) in CUBE_FACES.iter().enumerate() {
            let [a, b, c, d] = *f;
            // Not every other face: that would cut every corner of the cube alike.
            cut.extend(if i % 3 == 0 {
                [[a, b, c, c], [a, c, d, d]]
            } else {
                [[a, b, d, d], [b, c, d, d]]
            });
        }
        for (a, b) in vertex_normals(&CUBE, &cut).unwrap().iter().zip(&whole) {
            close(*a, *b);
        }
        let v: Vec<P3> = CUBE_FACES
            .iter()
            .flatten()
            .map(|&k| CUBE[k as usize].map(|x| if x == 0.0 { -0.0 } else { x }))
            .collect();
        let f: Vec<Face> = (0..6).map(|i| [0, 1, 2, 3].map(|k| 4 * i + k)).collect();
        let n = vertex_normals(&v, &f).unwrap();
        for (a, &k) in n.iter().zip(CUBE_FACES.iter().flatten()) {
            close(*a, whole[k as usize]);
        }
        let shell = shell(&v, &f).unwrap();
        assert_eq!(shell.len(), 12, "an unwelded seam is no naked edge");
    }

    /// By hand: two walls of a roof, one square on the ground and one upright, meet at 90
    /// degrees: the ridge goes along the bisector, the free edges along their own face.
    #[test]
    fn a_folded_strip_uses_the_bisector_at_its_fold() {
        let v = [
            [0., 0., 0.],
            [1., 0., 0.],
            [1., 1., 0.],
            [0., 1., 0.],
            [1., 0., 1.],
            [1., 1., 1.],
        ];
        let n = vertex_normals(&v, &[[0, 1, 2, 3], [1, 4, 5, 2]]).unwrap();
        let h = 0.5f64.sqrt();
        close(n[0], [0., 0., 1.]);
        close(n[1], [-h, 0., h]);
        close(n[4], [-1., 0., 0.]);
    }

    #[test]
    fn a_thick_plate_is_closed_and_has_area_times_thickness() {
        for d in [0.5, 2.0] {
            let (v, f) = thick(&L, &L_FACES, d);
            assert_eq!(f.len(), 3 + 3 + 8);
            assert!(closed(&v, &f));
            assert!((volume(&v, &f) - 3.0 * d).abs() < 1e-14);
        }
    }

    /// The cube 1 / sqrt(3) larger on every side, less the cube.
    #[test]
    fn a_closed_mesh_becomes_a_hollow_one() {
        let (v, f) = thick(&CUBE, &CUBE_FACES, 1.0);
        assert_eq!(f.len(), 12);
        assert!(closed(&v, &f));
        let side = 1.0 + 2.0 / 3f64.sqrt();
        assert!((volume(&v, &f) - (side * side * side - 1.0)).abs() < 1e-13);
    }

    #[test]
    fn what_has_no_side_or_normal_is_refused() {
        let strip = [L_FACES[0], [4, 5, 2, 1]];
        assert_eq!(vertex_normals(&L, &strip), Err(Refused::Disagree));
        assert_eq!(vertex_normals(&L, &[]), Err(Refused::NoFaces));
        assert_eq!(vertex_normals(&L, &[[0, 1, 9, 9]]), Err(Refused::NoFaces));
        // A face and its back: the normals cancel.
        let both = [[0, 1, 4, 3], [0, 3, 4, 1]];
        assert_eq!(vertex_normals(&L, &both), Err(Refused::NoNormal(L[0])));
        // A sliver with no area alone at its far vertex.
        let sliver = [[0, 1, 4, 3], [0, 2, 1, 1]];
        assert_eq!(vertex_normals(&L, &sliver), Err(Refused::NoNormal(L[2])));
        // A band of three squares turned over once: its two ends meet the wrong way.
        let band = [[0, 1, 4, 3], [1, 2, 5, 4], [2, 3, 0, 5]];
        assert_eq!(vertex_normals(&L, &band), Err(Refused::OneSided));
        // A vertex no face uses stays.
        assert_eq!(vertex_normals(&L, &L_FACES[..1]).unwrap()[7], [0.0; 3]);
    }

    #[test]
    fn a_distance_the_numbers_cannot_hold_is_refused() {
        let far = L.map(|p| [p[0], p[1], 1e9]);
        let n = vertex_normals(&far, &L_FACES).unwrap();
        assert_eq!(moved(&far, &n, 1e-9), Err(Refused::Distance(far[0])));
        assert!(moved(&far, &n, 1e-3).is_ok());
        assert_eq!(moved(&L, &n, f64::INFINITY), Err(Refused::Distance(L[0])));
    }

    #[test]
    fn three_faces_on_an_edge_and_a_pinched_boundary_have_no_shell() {
        let mut v = L.to_vec();
        v.push([1., 0., 1.]);
        let fin = [L_FACES[0], L_FACES[1], [1, 4, 8, 8]];
        assert_eq!(shell(&v, &fin), Err(Refused::NonManifold));
        // Two squares that touch at one corner only.
        let touch = [L_FACES[1], L_FACES[2]];
        assert_eq!(shell(&L, &touch), Err(Refused::Pinched(L[4])));
    }
}
