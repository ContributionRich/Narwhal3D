// SPDX-License-Identifier: GPL-3.0-or-later
//! RepairMesh (#1792): what is wrong with a polygon mesh, one kind of problem at a time, and
//! the face list that repairs it.
//!
//! Only the face list changes: a repair removes faces, gives a corner another vertex at the
//! very same place, or adds faces on the vertices there are. No vertex is moved or made.
//! Faces are those of [`mesh_edit`](crate::mesh_edit): four vertex indices, a triangle
//! repeating its last. Vertices at equal coordinates are one place, without a tolerance; an
//! edge is counted per place, as `ShowEdges` counts it.
use crate::mesh_edit::{corners, cull_degenerate, Face, P3};
use crate::mesh_extract::duplicates;
use crate::mesh_holes::fill_holes;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// The kinds of problem, in the order they are worth repairing: a hanging face has naked
/// edges of its own, so non-manifold edges come before the naked ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Faces with no area or with an edge of no length.
    DegenerateFaces,
    /// Faces on the same corners as an earlier face, either way round.
    DuplicateFaces,
    /// Edges two faces share on vertices of their own.
    UnweldedEdges,
    /// Edges of three or more faces.
    NonManifoldEdges,
    /// Edges of one face.
    NakedEdges,
}

pub const STEPS: [Step; 5] = [
    Step::DegenerateFaces,
    Step::DuplicateFaces,
    Step::UnweldedEdges,
    Step::NonManifoldEdges,
    Step::NakedEdges,
];

/// How a step's problems are repaired.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    /// `removed` faces go; `reshaped` quads with one edge of no length become triangles.
    Degenerate { removed: usize, reshaped: usize },
    /// The repeated faces go, the first of each set stays.
    Duplicate { removed: usize },
    /// The two sides of every unwelded edge use the same vertices.
    Weld,
    /// The faces that hang from the edges go; `left` edges stay non-manifold.
    Hanging { removed: usize, left: usize },
    /// `added` triangles fill `holes` holes; `open` borders stay open.
    Fill {
        holes: usize,
        added: usize,
        open: usize,
    },
}

/// Why a step's problems stay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cannot {
    /// No face would be left.
    NoFaceLeft,
    /// A face would use a vertex twice (it has an edge of no length).
    Collapses,
    /// No faces hang from a sheet that goes on without them.
    NothingHangs,
    /// No border is a hole that new faces can close.
    NoHole,
    /// The borders enclose no area: cracks, which only faces without area would close.
    Crack,
    /// Faces beside a border disagree or share an edge with two others.
    Unclear,
}

/// The faces of the repaired mesh, on the same vertices.
#[derive(Clone, Debug, PartialEq)]
pub struct Repair {
    pub faces: Vec<Face>,
    pub how: How,
}

/// The problems of one kind: how many, and their repair.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub count: usize,
    pub repair: Result<Repair, Cannot>,
}

/// One face on an edge: the face and the vertices it uses there.
type Side = (usize, [u32; 2]);
/// Every side of each edge; an edge is its two places, the lower first, and its sides'
/// vertices are in the same order.
type Sides = BTreeMap<[u32; 2], Vec<Side>>;

fn sides(v: &[P3], faces: &[Face]) -> Sides {
    let mut first: HashMap<[u64; 3], u32> = HashMap::new();
    // `+ 0.0`: minus zero is the same place as zero.
    let place: Vec<u32> = (0u32..)
        .zip(v)
        .map(|(i, p)| *first.entry(p.map(|x| (x + 0.0).to_bits())).or_insert(i))
        .collect();
    let mut out = Sides::new();
    for (i, f) in faces.iter().enumerate() {
        let c = corners(f);
        for k in 0..c.len() {
            let (a, b) = (c[k], c[(k + 1) % c.len()]);
            let (p, q) = (place[a as usize], place[b as usize]);
            match p.cmp(&q) {
                std::cmp::Ordering::Less => out.entry([p, q]).or_default().push((i, [a, b])),
                std::cmp::Ordering::Greater => out.entry([q, p]).or_default().push((i, [b, a])),
                std::cmp::Ordering::Equal => {}
            }
        }
    }
    out
}

/// The number `i` stands for in `up`: the lowest one joined to it.
fn root(up: &mut [u32], mut i: u32) -> u32 {
    while up[i as usize] != i {
        up[i as usize] = up[up[i as usize] as usize];
        i = up[i as usize];
    }
    i
}

fn join(up: &mut [u32], a: u32, b: u32) {
    let (a, b) = (root(up, a), root(up, b));
    up[a.max(b) as usize] = a.min(b);
}

/// Whether the two sides of an edge use other vertices.
fn unwelded(s: &[Side]) -> bool {
    s.len() == 2 && s[0].1 != s[1].1
}

fn weld(v: &[P3], faces: &[Face], at: &Sides) -> Result<Repair, Cannot> {
    let mut up: Vec<u32> = (0..v.len() as u32).collect();
    for s in at.values().filter(|s| unwelded(s)) {
        for end in 0..2 {
            join(&mut up, s[0].1[end], s[1].1[end]);
        }
    }
    let distinct = |f: &Face| {
        let c = corners(f);
        (0..c.len()).all(|i| !c[..i].contains(&c[i]))
    };
    let new: Vec<Face> = faces.iter().map(|f| f.map(|k| root(&mut up, k))).collect();
    if new.iter().any(|f| !distinct(f)) {
        return Err(Cannot::Collapses);
    }
    Ok(Repair {
        faces: new,
        how: How::Weld,
    })
}

/// The faces fall into sheets that go on across edges of two faces. At a non-manifold edge a
/// sheet stays when it has no naked edge or meets the edge twice (it goes on across it). When
/// two such sides are there, the other sheets hang from them.
fn cut_hanging(faces: &[Face], v: &[P3], at: &Sides) -> Result<Repair, Cannot> {
    let mut up: Vec<u32> = (0..faces.len() as u32).collect();
    for s in at.values().filter(|s| s.len() == 2) {
        join(&mut up, s[0].0 as u32, s[1].0 as u32);
    }
    let sheet: Vec<u32> = (0..faces.len() as u32).map(|i| root(&mut up, i)).collect();
    let open: BTreeSet<u32> = at
        .values()
        .filter(|s| s.len() == 1)
        .map(|s| sheet[s[0].0])
        .collect();
    let mut hangs = BTreeSet::new();
    for s in at.values().filter(|s| s.len() > 2) {
        let here: Vec<u32> = s.iter().map(|k| sheet[k.0]).collect();
        let twice = |k: &u32| here.iter().filter(|h| *h == k).count() >= 2;
        let (loose, fixed): (Vec<u32>, Vec<u32>) =
            here.iter().partition(|k| open.contains(k) && !twice(k));
        if fixed.len() >= 2 {
            hangs.extend(loose);
        }
    }
    let kept: Vec<Face> = (0..faces.len())
        .filter(|&i| !hangs.contains(&sheet[i]))
        .map(|i| faces[i])
        .collect();
    if hangs.is_empty() {
        return Err(Cannot::NothingHangs);
    }
    let left = sides(v, &kept).values().filter(|s| s.len() > 2).count();
    Ok(Repair {
        how: How::Hanging {
            removed: faces.len() - kept.len(),
            left,
        },
        faces: kept,
    })
}

fn fill(v: &[P3], faces: &[Face]) -> Result<Repair, Cannot> {
    let triangles: Vec<[u32; 3]> = faces
        .iter()
        .flat_map(|f| {
            let second = (f[2] != f[3]).then_some([f[0], f[2], f[3]]);
            std::iter::once([f[0], f[1], f[2]]).chain(second)
        })
        .collect();
    let new = fill_holes(v, &triangles).map_err(|_| Cannot::Unclear)?;
    if new.filled == 0 {
        return Err(Cannot::NoHole);
    }
    // The new faces of one hole hang together. A hole that needs a face without area is a
    // crack: filled, it would be a degenerate face again.
    let added: Vec<Face> = new.faces.iter().map(|t| [t[0], t[1], t[2], t[2]]).collect();
    let mut up: Vec<u32> = (0..added.len() as u32).collect();
    for s in sides(v, &added).values().filter(|s| s.len() == 2) {
        join(&mut up, s[0].0 as u32, s[1].0 as u32);
    }
    let hole: Vec<u32> = (0..added.len() as u32).map(|i| root(&mut up, i)).collect();
    let flat = |i: &usize| cull_degenerate(v, &added[*i..=*i]).removed > 0;
    let cracks: BTreeSet<u32> = (0..added.len()).filter(flat).map(|i| hole[i]).collect();
    if cracks.len() == new.filled {
        return Err(Cannot::Crack);
    }
    let mut all = faces.to_vec();
    all.extend(
        (0..added.len())
            .filter(|&i| !cracks.contains(&hole[i]))
            .map(|i| added[i]),
    );
    Ok(Repair {
        how: How::Fill {
            holes: new.filled - cracks.len(),
            added: all.len() - faces.len(),
            open: new.open.len() + cracks.len(),
        },
        faces: all,
    })
}

/// The problems of kind `step`, or `None` when there are none. A face index outside `v` is
/// no vertex's, so call this with a mesh whose indices are good.
pub fn find(step: Step, v: &[P3], faces: &[Face]) -> Option<Found> {
    let edges = |bad: fn(&[Side]) -> bool| {
        let at = sides(v, faces);
        let count = at.values().filter(|s| bad(s)).count();
        (at, count)
    };
    let (count, repair) = match step {
        Step::DegenerateFaces => {
            let c = cull_degenerate(v, faces);
            let count = c.removed + c.reshaped;
            if c.faces.is_empty() {
                (count, Err(Cannot::NoFaceLeft))
            } else {
                let (removed, reshaped) = (c.removed, c.reshaped);
                let how = How::Degenerate { removed, reshaped };
                (
                    count,
                    Ok(Repair {
                        faces: c.faces,
                        how,
                    }),
                )
            }
        }
        Step::DuplicateFaces => {
            let again: BTreeSet<usize> = duplicates(v, faces, 0.0).into_iter().collect();
            let kept = (0..faces.len()).filter(|i| !again.contains(i));
            let repair = Repair {
                faces: kept.map(|i| faces[i]).collect(),
                how: How::Duplicate {
                    removed: again.len(),
                },
            };
            (again.len(), Ok(repair))
        }
        Step::UnweldedEdges => {
            let (at, n) = edges(unwelded);
            (n, weld(v, faces, &at))
        }
        Step::NonManifoldEdges => {
            let (at, n) = edges(|s| s.len() > 2);
            (n, cut_hanging(faces, v, &at))
        }
        Step::NakedEdges => {
            let (_, n) = edges(|s| s.len() == 1);
            if n == 0 {
                return None;
            }
            (n, fill(v, faces))
        }
    };
    (count > 0).then_some(Found { count, repair })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::show_edges::{classify_mesh_edges, MeshEdgeClass};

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

    /// The cube with vertices of its own for each face.
    fn loose() -> (Vec<P3>, Vec<Face>) {
        let v = CUBE_FACES.iter().flatten().map(|&k| CUBE[k as usize]);
        (
            v.collect(),
            (0..6).map(|i| [0, 1, 2, 3].map(|k| 4 * i + k)).collect(),
        )
    }
    fn counts(v: &[P3], f: &[Face]) -> [usize; 5] {
        STEPS.map(|s| find(s, v, f).map_or(0, |x| x.count))
    }
    fn repaired(step: Step, v: &[P3], f: &[Face]) -> Repair {
        find(step, v, f).unwrap().repair.unwrap()
    }

    #[test]
    fn a_closed_welded_cube_has_no_problem() {
        for s in STEPS {
            assert_eq!(find(s, &CUBE, &CUBE_FACES), None, "{s:?}");
        }
    }

    /// A face on three corners in a row goes; a quad with one edge of no length becomes the
    /// triangle it is.
    #[test]
    fn degenerate_faces_go_and_a_quad_with_a_short_edge_becomes_a_triangle() {
        let mut v = CUBE.to_vec();
        v.push([0.5, 0., 0.]);
        v.push(CUBE[1]);
        let mut f = CUBE_FACES.to_vec();
        f.push([0, 8, 1, 1]);
        f[0] = [0, 3, 1, 9];
        f.push([1, 3, 2, 2]);
        let found = find(Step::DegenerateFaces, &v, &f).unwrap();
        assert_eq!(found.count, 2);
        let r = found.repair.unwrap();
        let (removed, reshaped) = (1, 1);
        assert_eq!(r.how, How::Degenerate { removed, reshaped });
        assert_eq!(r.faces.len(), 7);
        assert_eq!(r.faces[1..6], CUBE_FACES[1..]);
        assert_eq!(counts(&v, &r.faces)[0], 0);
        // Nothing but such a face: none would be left.
        let only = find(Step::DegenerateFaces, &v, &[[0, 8, 1, 1]]).unwrap();
        assert_eq!((only.count, only.repair), (1, Err(Cannot::NoFaceLeft)));
    }

    /// A face twice, once the other way round and from another corner: the first stays.
    #[test]
    fn duplicate_faces_go_and_the_first_stays() {
        let mut f = CUBE_FACES.to_vec();
        f.push([5, 4, 7, 6]);
        assert_eq!(counts(&CUBE, &f), [0, 1, 0, 4, 0]);
        let r = repaired(Step::DuplicateFaces, &CUBE, &f);
        assert_eq!(r.faces, CUBE_FACES);
        assert_eq!(r.how, How::Duplicate { removed: 1 });
    }

    /// Six faces with their own 24 vertices: 12 unwelded edges. Welded, every corner uses
    /// the first of the three vertices at its place.
    #[test]
    fn welding_gives_both_sides_the_first_vertex_at_the_place() {
        let (v, f) = loose();
        assert_eq!(counts(&v, &f), [0, 0, 12, 0, 0]);
        let r = repaired(Step::UnweldedEdges, &v, &f);
        for (old, new) in f.iter().flatten().zip(r.faces.iter().flatten()) {
            let p = v[*old as usize];
            assert_eq!(*new as usize, v.iter().position(|q| *q == p).unwrap());
        }
        assert_eq!(counts(&v, &r.faces), [0; 5]);
    }

    /// Faces that only meet at a corner, on vertices of their own, stay apart there.
    #[test]
    fn welding_leaves_a_corner_without_a_shared_edge_alone() {
        let mut v = CUBE.to_vec();
        let far = CUBE.map(|p| p.map(|x| x + 1.0));
        v.extend(far);
        let mut f = CUBE_FACES.to_vec();
        f.extend(CUBE_FACES.map(|q| q.map(|k| k + 8)));
        // One edge of the first cube with its own vertices on one side.
        v.extend([CUBE[0], CUBE[1]]);
        f[2] = [16, 17, 5, 4];
        let r = repaired(Step::UnweldedEdges, &v, &f);
        assert_eq!(r.faces[2], CUBE_FACES[2]);
        assert_eq!(r.faces[6..], f[6..], "the corner at 1,1,1");
    }

    /// A quad with an edge of no length would use one vertex twice once welded.
    #[test]
    fn welding_refuses_a_face_that_would_collapse() {
        let v = [
            [0., 0., 0.],
            [1., 0., 0.],
            [1., 0., 0.],
            [0., 1., 0.],
            [1., 0., 0.],
            [0., 1., 0.],
            [1., 1., 0.],
            [1., 0., 0.],
            [0., 0., 0.],
            [0., -1., 0.],
        ];
        // Vertices 1, 2, 4 and 7 are one place: the quad's corners 1 and 2 join through the
        // triangles on either side of it.
        let f = [[0, 1, 2, 3], [1, 6, 5, 5], [7, 8, 9, 9]];
        let found = find(Step::UnweldedEdges, &v, &f).unwrap();
        assert_eq!(found.repair, Err(Cannot::Collapses));
    }

    /// A cube with a fin of two faces on one edge: the fin goes, the cube stays.
    #[test]
    fn faces_that_hang_from_a_closed_part_go() {
        let mut v = CUBE.to_vec();
        v.extend([[0., -1., 0.], [1., -1., 0.], [0., -2., 0.], [1., -2., 0.]]);
        let mut f = CUBE_FACES.to_vec();
        f.insert(0, [8, 9, 1, 0]);
        f.push([10, 11, 9, 8]);
        // Naked: 3 edges of the outer face and 2 of the one between.
        assert_eq!(counts(&v, &f), [0, 0, 0, 1, 5]);
        let r = repaired(Step::NonManifoldEdges, &v, &f);
        assert_eq!(r.faces, CUBE_FACES);
        let (removed, left) = (2, 0);
        assert_eq!(r.how, How::Hanging { removed, left });
    }

    /// Three sheets on one edge: none goes on without another, so none is taken. With a
    /// second edge that has a fin, only that one is repaired and one edge is left.
    #[test]
    fn sheets_that_only_meet_each_other_stay() {
        let v = [
            [0., 0., 5.],
            [1., 0., 5.],
            [0., 1., 5.],
            [0., -1., 5.],
            [0., 0., 6.],
        ];
        let three = [[0, 1, 2, 2], [1, 0, 3, 3], [0, 1, 4, 4]];
        let found = find(Step::NonManifoldEdges, &v, &three).unwrap();
        assert_eq!((found.count, found.repair), (1, Err(Cannot::NothingHangs)));
        let mut all: Vec<P3> = CUBE.to_vec();
        all.push([0., -1., 0.]);
        all.extend(v);
        let mut f = CUBE_FACES.to_vec();
        f.push([0, 1, 8, 8]);
        f.extend(three.map(|t| t.map(|k| k + 9)));
        let r = repaired(Step::NonManifoldEdges, &all, &f);
        let (removed, left) = (1, 1);
        assert_eq!(r.how, How::Hanging { removed, left });
        assert_eq!((r.faces.len(), &r.faces[..6]), (9, &CUBE_FACES[..]));
    }

    /// The cube without its top: two triangles close it. A flat sheet has no hole.
    #[test]
    fn holes_are_filled_and_a_sheet_stays_open() {
        let mut f = CUBE_FACES.to_vec();
        f.remove(1);
        assert_eq!(counts(&CUBE, &f), [0, 0, 0, 0, 4]);
        let r = repaired(Step::NakedEdges, &CUBE, &f);
        let (holes, added, open) = (1, 2, 0);
        assert_eq!(r.how, How::Fill { holes, added, open });
        assert_eq!(r.faces[..5], f[..]);
        assert_eq!(counts(&CUBE, &r.faces), [0; 5]);
        let sheet = find(Step::NakedEdges, &CUBE, &CUBE_FACES[..1]).unwrap();
        assert_eq!((sheet.count, sheet.repair), (4, Err(Cannot::NoHole)));
        // A side turned the wrong way: no border can be followed.
        f[1].reverse();
        let odd = find(Step::NakedEdges, &CUBE, &f).unwrap();
        assert_eq!((odd.count, odd.repair), (4, Err(Cannot::Unclear)));
    }

    /// A sheet that meets the edge with two of its faces goes on without the fin, open or not.
    #[test]
    fn a_fin_goes_from_an_open_part_too() {
        let mut v = CUBE.to_vec();
        v.push([0., -1., 0.]);
        let mut f = CUBE_FACES.to_vec();
        f.remove(1);
        let open = f.clone();
        f.push([0, 1, 8, 8]);
        assert_eq!(repaired(Step::NonManifoldEdges, &v, &f).faces, open);
    }

    /// A face without area that closed a crack, once removed, is not put back as a filling;
    /// a hole beside the crack still is filled.
    #[test]
    fn a_crack_is_not_filled_with_a_face_without_area() {
        let mut v = CUBE.to_vec();
        v.push([0.5, 0., 0.]);
        let mut f = CUBE_FACES[1..].to_vec();
        f.extend([[0, 3, 2, 2], [0, 2, 8, 8], [8, 2, 1, 1]]);
        let whole = [&f[..], &[[0, 8, 1, 1]]].concat();
        assert_eq!(counts(&v, &whole), [1, 0, 0, 0, 0]);
        assert_eq!(repaired(Step::DegenerateFaces, &v, &whole).faces, f);
        let crack = find(Step::NakedEdges, &v, &f).unwrap();
        assert_eq!((crack.count, crack.repair), (3, Err(Cannot::Crack)));
        f.remove(0);
        let r = repaired(Step::NakedEdges, &v, &f);
        let (holes, added, open) = (1, 2, 1);
        assert_eq!(r.how, How::Fill { holes, added, open });
        assert_eq!(counts(&v, &r.faces), [0, 0, 0, 0, 3]);
    }

    /// The edge counts are those ShowEdges gives.
    #[test]
    fn edges_are_counted_as_show_edges_counts_them() {
        let (mut v, mut f) = loose();
        f.pop();
        v.extend([[0., -1., 0.], [1., -1., 0.]]);
        f.push([24, 25, 8, 9]);
        f.push([24, 25, 9, 8]);
        let shown = classify_mesh_edges(&v, &f).unwrap();
        let n = |c| shown.iter().filter(|e| e.1 == c).count();
        let c = counts(&v, &f);
        assert_eq!(
            c[2..],
            [
                n(MeshEdgeClass::Unwelded),
                n(MeshEdgeClass::NonManifold),
                n(MeshEdgeClass::Naked)
            ]
        );
        assert!(c[2..].iter().all(|&k| k > 0), "{c:?}");
    }
}
