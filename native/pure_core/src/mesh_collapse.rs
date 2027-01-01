// SPDX-License-Identifier: GPL-3.0-or-later
//! Face collapse and vertex unwelding of a polygon mesh: CollapseMeshFace and
//! CollapseMeshFacesByArea / EdgeLength / AspectRatio (#1673-#1676), Unweld and UnweldEdge
//! (#1681, #1682), WeldEdge (#1683). Faces are those of
//! [`mesh_edit`](crate::mesh_edit): four vertex indices, a triangle repeating its last.
use crate::mesh_edit::{corners, edges, Face, P3};
use narwhal_detmath::DetMath;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// OURS: the slack, in degrees, on the unweld angle, for rounding in the normals.
const ANGLE_SLACK: f64 = 1e-9;

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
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

fn points(v: &[P3], f: &Face) -> Vec<P3> {
    corners(f).iter().map(|&k| v[k as usize]).collect()
}

/// The vector areas of the face's triangles (cut from its first corner, as drawn).
fn triangle_areas(p: &[P3]) -> impl Iterator<Item = P3> + '_ {
    (1..p.len() - 1).map(|i| {
        let n = cross(sub(p[i], p[0]), sub(p[i + 1], p[0]));
        [n[0] / 2.0, n[1] / 2.0, n[2] / 2.0]
    })
}

/// The area of a face: a quad is its two triangles.
pub fn face_area(v: &[P3], f: &Face) -> f64 {
    triangle_areas(&points(v, f)).map(len).sum()
}

/// Whether an edge of the face is shorter (or, `longer`, longer) than `length`.
pub fn has_edge(v: &[P3], f: &Face, length: f64, longer: bool) -> bool {
    let p = points(v, f);
    (0..p.len()).any(|i| {
        let l = len(sub(p[(i + 1) % p.len()], p[i]));
        if longer {
            l > length
        } else {
            l < length
        }
    })
}

/// Aspect ratio = longest edge / shortest altitude. The shortest altitude is the least,
/// over the face's edges, of the farthest corner's distance from that edge's line: a
/// triangle's shortest altitude, a rectangle's short side. An equilateral triangle has
/// 2/sqrt(3), a square 1. A face with no altitude has an infinite ratio.
pub fn aspect_ratio(v: &[P3], f: &Face) -> f64 {
    let p = points(v, f);
    let n = p.len();
    let mut longest: f64 = 0.0;
    let mut altitude = f64::INFINITY;
    for i in 0..n {
        let edge = sub(p[(i + 1) % n], p[i]);
        let l = len(edge);
        if l == 0.0 {
            continue;
        }
        longest = longest.max(l);
        let far = p
            .iter()
            .map(|&q| len(cross(edge, sub(q, p[i]))) / l)
            .fold(0.0, f64::max);
        altitude = altitude.min(far);
    }
    if longest > 0.0 && altitude > 0.0 {
        longest / altitude
    } else {
        f64::INFINITY
    }
}

/// Vertices merged: `points` has one place per input vertex (the merged ones moved), and
/// `faces` names one vertex of each merged set; the others are left unused.
#[derive(Clone, Debug, PartialEq)]
pub struct Merged {
    pub points: Vec<P3>,
    pub faces: Vec<Face>,
    /// Faces that were collapsed (collapse) or vertices that went (weld).
    pub count: usize,
    /// Faces removed because fewer than three corners were left.
    pub removed: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// The result would have three or more faces on an edge.
    NonManifold,
    /// Every face would go.
    NoFaceLeft,
}

/// The face with `to` for each corner: a corner repeating its neighbour goes, a quad left
/// with three corners becomes that triangle, a face left with fewer (or folded onto
/// itself) is `None`.
fn remapped(f: &Face, to: impl Fn(u32) -> u32) -> Option<Face> {
    let c: Vec<u32> = corners(f).iter().map(|&k| to(k)).collect();
    let kept: Vec<u32> = (0..c.len())
        .filter(|&i| c[i] != c[(i + 1) % c.len()])
        .map(|i| c[i])
        .collect();
    let distinct: BTreeSet<u32> = kept.iter().copied().collect();
    if distinct.len() < 3 || distinct.len() < kept.len() {
        return None;
    }
    Some(match kept.len() {
        3 => [kept[0], kept[1], kept[2], kept[2]],
        _ => [kept[0], kept[1], kept[2], kept[3]],
    })
}

fn check(before: &[Face], after: &[Face]) -> Result<(), Refused> {
    if after.is_empty() {
        return Err(Refused::NoFaceLeft);
    }
    let most = |f: &[Face]| edges(f).values().map(Vec::len).max().unwrap_or(0);
    if most(after) > most(before).max(2) {
        return Err(Refused::NonManifold);
    }
    Ok(())
}

/// A place as a key; -0 is 0.
fn key(p: P3) -> [u64; 3] {
    p.map(|x| (x + 0.0).to_bits())
}

/// Each face `take` accepts collapses to one vertex at the mean of its corners. OURS: the
/// faces are tried once each in their order, on the mesh as the earlier collapses left it
/// (a face that became a triangle, or no longer qualifies, is judged as it is then), and
/// vertices at exactly a collapsed corner's place (an unwelded seam) go along, so no crack
/// opens. `None` when no face is taken.
pub fn collapse_faces(
    v: &[P3],
    faces: &[Face],
    take: impl Fn(usize, &[P3], &Face) -> bool,
) -> Result<Option<Merged>, Refused> {
    let mut points = v.to_vec();
    let mut live: Vec<Option<Face>> = faces.iter().copied().map(Some).collect();
    let mut uses: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); v.len()];
    for (i, f) in faces.iter().enumerate() {
        for &k in corners(f) {
            uses[k as usize].insert(i);
        }
    }
    let mut at: HashMap<[u64; 3], BTreeSet<u32>> = HashMap::new();
    for (k, p) in v.iter().enumerate() {
        if !uses[k].is_empty() {
            at.entry(key(*p)).or_default().insert(k as u32);
        }
    }
    let mut count = 0;
    for i in 0..faces.len() {
        let Some(f) = live[i] else { continue };
        if !take(i, &points, &f) {
            continue;
        }
        let places: BTreeSet<[u64; 3]> = corners(&f)
            .iter()
            .map(|&k| key(points[k as usize]))
            .collect();
        let mut sum = [0.0; 3];
        for p in &places {
            for a in 0..3 {
                sum[a] += f64::from_bits(p[a]) / places.len() as f64;
            }
        }
        let cluster: BTreeSet<u32> = places
            .iter()
            .flat_map(|p| at.remove(p).unwrap_or_default())
            .collect();
        let Some(&first) = cluster.first() else {
            continue;
        };
        let touched: BTreeSet<usize> = cluster
            .iter()
            .flat_map(|&k| std::mem::take(&mut uses[k as usize]))
            .collect();
        points[first as usize] = sum;
        at.entry(key(sum)).or_default().insert(first);
        for j in touched {
            let Some(g) = live[j] else { continue };
            live[j] = remapped(&g, |k| if cluster.contains(&k) { first } else { k });
            match live[j] {
                Some(h) => {
                    if corners(&h).contains(&first) {
                        uses[first as usize].insert(j);
                    }
                }
                None => {
                    for &k in corners(&g) {
                        uses[k as usize].remove(&j);
                    }
                }
            }
        }
        count += 1;
    }
    if count == 0 {
        return Ok(None);
    }
    let out: Vec<Face> = live.iter().flatten().copied().collect();
    check(faces, &out)?;
    Ok(Some(Merged {
        points,
        removed: faces.len() - out.len(),
        faces: out,
        count,
    }))
}

/// WeldEdge: at each end of the `picked` edges, the vertices within `tol` of it become
/// one, at their mean when their places differ. `None` when no end has another vertex
/// that near.
pub fn weld_edges(
    v: &[P3],
    faces: &[Face],
    picked: &[[u32; 2]],
    tol: f64,
) -> Result<Option<Merged>, Refused> {
    let used: BTreeSet<u32> = faces.iter().flat_map(corners).copied().collect();
    fn root(up: &mut BTreeMap<u32, u32>, mut k: u32) -> u32 {
        while let Some(&p) = up.get(&k) {
            k = p;
        }
        k
    }
    let mut up: BTreeMap<u32, u32> = BTreeMap::new();
    for &end in picked.iter().flatten() {
        let Some(&p) = v.get(end as usize) else {
            continue;
        };
        for &k in &used {
            if len(sub(v[k as usize], p)) <= tol {
                let (a, b) = (root(&mut up, end), root(&mut up, k));
                if a != b {
                    up.insert(a.max(b), a.min(b));
                }
            }
        }
    }
    if up.is_empty() {
        return Ok(None);
    }
    let gone: Vec<u32> = up.keys().copied().collect();
    let to: BTreeMap<u32, u32> = gone.iter().map(|&k| (k, root(&mut up, k))).collect();
    let mut sets: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for (&k, &r) in &to {
        sets.entry(r).or_insert_with(|| vec![r]).push(k);
    }
    let mut points = v.to_vec();
    for (&r, set) in &sets {
        let first = v[r as usize];
        if set.iter().any(|&k| v[k as usize] != first) {
            points[r as usize] = [0, 1, 2]
                .map(|a| set.iter().map(|&k| v[k as usize][a]).sum::<f64>() / set.len() as f64);
        }
    }
    let out: Vec<Face> = faces
        .iter()
        .filter_map(|f| remapped(f, |k| to.get(&k).copied().unwrap_or(k)))
        .collect();
    check(faces, &out)?;
    Ok(Some(Merged {
        points,
        removed: faces.len() - out.len(),
        faces: out,
        count: gone.len(),
    }))
}

/// The edges shared by two faces whose normals are `degrees` or more apart.
pub fn sharp_edges(v: &[P3], faces: &[Face], degrees: f64) -> BTreeSet<[u32; 2]> {
    let normals: Vec<P3> = faces
        .iter()
        .map(|f| {
            triangle_areas(&points(v, f))
                .fold([0.0; 3], |a, b| [a[0] + b[0], a[1] + b[1], a[2] + b[2]])
        })
        .collect();
    let apart = |a: P3, b: P3| {
        len(a) > 0.0
            && len(b) > 0.0
            && len(cross(a, b)).datan2(dot(a, b)).to_degrees() >= degrees - ANGLE_SLACK
    };
    edges(faces)
        .into_iter()
        .filter(|(_, on)| {
            on.iter()
                .enumerate()
                .any(|(i, &a)| on[i + 1..].iter().any(|&b| apart(normals[a], normals[b])))
        })
        .map(|(e, _)| e)
        .collect()
}

/// Vertex copies that separate the faces across the `cut` edges.
#[derive(Clone, Debug, PartialEq)]
pub struct Unwelded {
    /// The vertex each new one copies; new vertex `k` has index `vertices + k`.
    pub copies: Vec<u32>,
    pub faces: Vec<Face>,
}

/// At each end of a `cut` edge, the faces round the vertex that are still joined through
/// an uncut edge keep one vertex together; every other such fan gets a copy of it. So a
/// single cut edge inside a mesh, whose ends the faces go round, splits nothing. `None`
/// when no vertex is split.
pub fn unweld(vertices: usize, faces: &[Face], cut: &BTreeSet<[u32; 2]>) -> Option<Unwelded> {
    let all = edges(faces);
    let mut around: BTreeMap<u32, BTreeSet<usize>> = BTreeMap::new();
    for (i, f) in faces.iter().enumerate() {
        for &k in corners(f) {
            around.entry(k).or_default().insert(i);
        }
    }
    let ends: BTreeSet<u32> = cut
        .iter()
        .filter(|e| all.contains_key(*e))
        .flatten()
        .copied()
        .collect();
    let mut joined: BTreeMap<u32, Vec<[usize; 2]>> = BTreeMap::new();
    for (e, on) in &all {
        if cut.contains(e) {
            continue;
        }
        for &k in e {
            if ends.contains(&k) {
                joined
                    .entry(k)
                    .or_default()
                    .extend(on.windows(2).map(|w| [w[0], w[1]]));
            }
        }
    }
    let mut out = faces.to_vec();
    let mut copies = Vec::new();
    for &k in &ends {
        let mine: Vec<usize> = around.get(&k).into_iter().flatten().copied().collect();
        let mut group: BTreeMap<usize, usize> = mine.iter().map(|&i| (i, i)).collect();
        for &[a, b] in joined.get(&k).into_iter().flatten() {
            let (ga, gb) = (group[&a], group[&b]);
            if ga != gb {
                for g in group.values_mut() {
                    if *g == ga.max(gb) {
                        *g = ga.min(gb);
                    }
                }
            }
        }
        let mut number: BTreeMap<usize, u32> = BTreeMap::new();
        for &i in &mine {
            let g = group[&i];
            let kept = number.is_empty();
            let n = *number.entry(g).or_insert_with(|| {
                if kept {
                    k
                } else {
                    copies.push(k);
                    (vertices + copies.len() - 1) as u32
                }
            });
            // Read the corners of the input face: earlier vertices are rewritten already.
            for (at, &old) in faces[i].iter().enumerate() {
                if old == k {
                    out[i][at] = n;
                }
            }
        }
    }
    (!copies.is_empty()).then_some(Unwelded { copies, faces: out })
}

/// UnweldVertex (#1914): each `picked` vertex gets one copy per face round it after the
/// first, so no two faces share it any more; the other vertices stay welded. `None` when
/// no picked vertex is shared by two faces.
pub fn unweld_vertices(
    vertices: usize,
    faces: &[Face],
    picked: &BTreeSet<u32>,
) -> Option<Unwelded> {
    let mut out = faces.to_vec();
    let mut copies = Vec::new();
    for &k in picked {
        let mut seen = false;
        for (i, f) in faces.iter().enumerate() {
            if !corners(f).contains(&k) {
                continue;
            }
            if !seen {
                seen = true;
                continue;
            }
            copies.push(k);
            let n = (vertices + copies.len() - 1) as u32;
            for at in 0..4 {
                if f[at] == k {
                    out[i][at] = n;
                }
            }
        }
    }
    (!copies.is_empty()).then_some(Unwelded { copies, faces: out })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The centre vertex 5 of the grid is shared by four quads: unwelded, it becomes four
    /// (three copies), each face its own, and its neighbours stay shared.
    #[test]
    fn unweld_vertices_gives_each_face_its_own() {
        let (_, f) = grid();
        let u = unweld_vertices(16, &f, &BTreeSet::from([5])).expect("split");
        assert_eq!(u.copies, vec![5, 5, 5]);
        let holders: Vec<u32> = u
            .faces
            .iter()
            .flat_map(|g| corners(g).iter().copied())
            .filter(|&k| k == 5 || k >= 16)
            .collect();
        assert_eq!(holders.len(), 4);
        let distinct: BTreeSet<u32> = holders.iter().copied().collect();
        assert_eq!(distinct.len(), 4, "{holders:?}");
        let uses = |k: u32| u.faces.iter().filter(|g| corners(g).contains(&k)).count();
        assert_eq!(
            [uses(1), uses(4), uses(6), uses(9)],
            [2, 2, 4, 4],
            "the neighbours stay shared"
        );
        // A corner vertex on one face splits nothing.
        assert_eq!(unweld_vertices(16, &f, &BTreeSet::from([0])), None);
    }

    /// A 3 by 3 grid of unit quads on 16 vertices.
    fn grid() -> (Vec<P3>, Vec<Face>) {
        let v = (0..16)
            .map(|i| [(i % 4) as f64, (i / 4) as f64, 0.0])
            .collect();
        let f = [0, 1, 2, 4, 5, 6, 8, 9, 10]
            .map(|i| [i, i + 1, i + 5, i + 4])
            .to_vec();
        (v, f)
    }

    fn cube() -> (Vec<P3>, Vec<Face>) {
        let v = (0..8)
            .map(|i| [(i & 1) as f64, ((i >> 1) & 1) as f64, ((i >> 2) & 1) as f64])
            .collect();
        let f = vec![
            [0, 2, 3, 1],
            [4, 5, 7, 6],
            [0, 1, 5, 4],
            [2, 6, 7, 3],
            [0, 4, 6, 2],
            [1, 3, 7, 5],
        ];
        (v, f)
    }

    #[test]
    fn collapsing_the_middle_quad_takes_its_neighbours_corners_only() {
        let (v, f) = grid();
        let m = collapse_faces(&v, &f, |i, _, _| i == 4).unwrap().unwrap();
        // The middle face goes; the four beside it become triangles; the diagonal ones stay.
        assert_eq!((m.count, m.removed, m.faces.len()), (1, 1, 8));
        assert_eq!(m.faces.iter().filter(|f| f[2] == f[3]).count(), 4);
        assert_eq!(m.points[5], [1.5, 1.5, 0.0]);
        for k in [0, 1, 2, 3, 4, 7, 8, 11, 12, 13, 14, 15] {
            assert_eq!(m.points[k], v[k]);
        }
        assert!(m.faces.iter().flatten().all(|&k| ![6, 9, 10].contains(&k)));
    }

    #[test]
    fn a_seam_at_a_collapsed_corner_stays_closed() {
        // Two triangles on their own vertices, sharing places 1 and 2, and a third.
        let v = vec![
            [0., 0., 0.],
            [2., 0., 0.],
            [0., 2., 0.],
            [2., 0., 0.],
            [2., 2., 0.],
            [0., 2., 0.],
            [3., 3., 0.],
        ];
        let f = vec![[0, 1, 2, 2], [3, 4, 5, 5], [3, 6, 4, 4]];
        let m = collapse_faces(&v, &f, |i, _, _| i == 0).unwrap().unwrap();
        assert_eq!(
            (m.count, m.removed),
            (1, 2),
            "the seam neighbour folds away"
        );
    }

    #[test]
    fn refusals_and_nothing() {
        let v = vec![[0.; 3], [1., 0., 0.], [0., 1., 0.]];
        let f = vec![[0, 1, 2, 2]];
        assert_eq!(
            collapse_faces(&v, &f, |_, _, _| true),
            Err(Refused::NoFaceLeft)
        );
        assert_eq!(collapse_faces(&v, &f, |_, _, _| false), Ok(None));
    }

    #[test]
    fn area_edge_length_and_aspect() {
        let v = vec![[0.; 3], [4., 0., 0.], [4., 1., 0.], [0., 1., 0.]];
        let q = [0, 1, 2, 3];
        assert_eq!(face_area(&v, &q), 4.0);
        assert_eq!(aspect_ratio(&v, &q), 4.0);
        assert!(has_edge(&v, &q, 2.0, false) && has_edge(&v, &q, 2.0, true));
        assert!(!has_edge(&v, &q, 1.0, false) && !has_edge(&v, &q, 4.0, true));
    }

    #[test]
    fn a_cube_unwelds_to_twenty_four_at_thirty_degrees_and_not_past_ninety() {
        let (v, f) = cube();
        let u = unweld(8, &f, &sharp_edges(&v, &f, 30.0)).unwrap();
        assert_eq!(u.copies.len(), 16);
        let used: BTreeSet<u32> = u.faces.iter().flatten().copied().collect();
        assert_eq!(used.len(), 24);
        // Places unchanged, face by face.
        let place = |k: u32| {
            if k < 8 {
                v[k as usize]
            } else {
                v[u.copies[k as usize - 8] as usize]
            }
        };
        for (a, b) in f.iter().zip(&u.faces) {
            assert_eq!(a.map(|k| v[k as usize]), b.map(place));
        }
        assert!(sharp_edges(&v, &f, 91.0).is_empty());
        assert_eq!(sharp_edges(&v, &f, 90.0).len(), 12);
    }

    #[test]
    fn one_edge_of_a_strip_splits_and_welds_back() {
        let v = vec![
            [0.; 3],
            [1., 0., 0.],
            [1., 1., 0.],
            [0., 1., 0.],
            [2., 0., 0.],
            [2., 1., 0.],
        ];
        let f = vec![[0, 1, 2, 3], [1, 4, 5, 2]];
        let u = unweld(6, &f, &BTreeSet::from([[1, 2]])).unwrap();
        assert_eq!(u.copies, vec![1, 2]);
        assert_eq!(u.faces, vec![[0, 1, 2, 3], [6, 4, 5, 7]]);
        let mut more = v.clone();
        more.extend([v[1], v[2]]);
        let w = weld_edges(&more, &u.faces, &[[6, 7]], 1e-6)
            .unwrap()
            .unwrap();
        assert_eq!((w.count, w.removed), (2, 0));
        assert_eq!(w.faces, f);
        assert_eq!(weld_edges(&v, &f, &[[1, 2]], 1e-6), Ok(None));
    }

    #[test]
    fn a_cut_edge_the_faces_go_round_splits_nothing() {
        let (_, f) = grid();
        assert_eq!(unweld(16, &f, &BTreeSet::from([[5, 6]])), None);
    }
}
