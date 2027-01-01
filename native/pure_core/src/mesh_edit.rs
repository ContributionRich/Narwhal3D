// SPDX-License-Identifier: GPL-3.0-or-later
//! Face and edge edits of a polygon mesh for the native host's mesh commands:
//! AlignVertices, CullDegenerateMeshFaces, DupMeshEdge, ExtractMeshEdges, ExtractMeshFaces and
//! SwapMeshEdge.
//!
//! Faces are four vertex indices, a triangle repeating its last (`[a, b, c, c]`), as
//! openNURBS stores them. Edges are read by vertex index: an unwelded seam (two vertices at
//! one place) is two edges, each used by one face, as openNURBS reads it.
use narwhal_detmath::DetMath;
use std::collections::BTreeMap;

pub type P3 = [f64; 3];
pub type Face = [u32; 4];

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

/// The corners of a face: three for a triangle, else four.
pub fn corners(f: &Face) -> &[u32] {
    if f[2] == f[3] {
        &f[..3]
    } else {
        &f[..]
    }
}

/// The face's vector area (Newell): its length is the face's area.
fn vector_area(v: &[P3], c: &[u32]) -> P3 {
    let mut s = [0.0; 3];
    for i in 1..c.len() - 1 {
        let n = cross(
            sub(v[c[i] as usize], v[c[0] as usize]),
            sub(v[c[i + 1] as usize], v[c[0] as usize]),
        );
        s = [s[0] + n[0] / 2.0, s[1] + n[1] / 2.0, s[2] + n[2] / 2.0];
    }
    s
}

/// OURS: an area is zero at or below this fraction of the face's longest edge squared, so
/// that a sliver of three collinear corners counts as degenerate whatever the model's scale.
pub const ZERO_AREA: f64 = 1e-12;

/// AlignVertices (#1518): `v` with the vertices closer together than `distance` brought to one
/// place. In vertex order, each vertex not taken yet starts a cluster and takes every later
/// one closer to it than `distance`; so no chain of neighbours forms and nothing moves
/// `distance` or more. A cluster goes to its first vertex, or with `average` to its mean.
pub fn align_vertices(v: &[P3], distance: f64, average: bool) -> Vec<P3> {
    align_vertices_among(v, distance, average, &vec![true; v.len()])
}

/// [`align_vertices`] among the vertices `only` marks (AlignMeshVertices NakedEdgesOnly,
/// #1847): the others neither move nor draw any vertex to them.
pub fn align_vertices_among(v: &[P3], distance: f64, average: bool, only: &[bool]) -> Vec<P3> {
    let cell = |p: P3| p.map(|c| (c / distance).floor() as i64);
    let mut grid: BTreeMap<[i64; 3], Vec<usize>> = BTreeMap::new();
    for (i, p) in v.iter().enumerate() {
        if only.get(i) == Some(&true) {
            grid.entry(cell(*p)).or_default().push(i);
        }
    }
    let mut out = v.to_vec();
    let mut taken: Vec<bool> = (0..v.len()).map(|i| only.get(i) != Some(&true)).collect();
    for i in 0..v.len() {
        if taken[i] {
            continue;
        }
        let c = cell(v[i]);
        let mut members = Vec::new();
        for k in 0..27 {
            let at = [k % 3, k / 3 % 3, k / 9].map(|d| d - 1);
            let near = [0, 1, 2].map(|a| c[a].saturating_add(at[a]));
            for &j in grid.get(&near).into_iter().flatten() {
                let d = sub(v[j], v[i]);
                if !taken[j] && dot(d, d) < distance * distance {
                    taken[j] = true;
                    members.push(j);
                }
            }
        }
        if members.len() < 2 {
            continue;
        }
        let mut to = v[i];
        if average {
            // About the first vertex, so that far from the origin no digits are lost.
            members.sort_unstable();
            let n = members.len() as f64;
            for a in 0..3 {
                to[a] += members.iter().map(|&j| v[j][a] - v[i][a]).sum::<f64>() / n;
            }
        }
        for j in members {
            out[j] = to;
        }
    }
    out
}

/// What [`cull_degenerate`] did.
#[derive(Clone, Debug, PartialEq)]
pub struct Culled {
    pub faces: Vec<Face>,
    /// Faces removed: no area once their zero-length edges collapse.
    pub removed: usize,
    /// Quads with one zero-length edge, kept as the triangle that is left.
    pub reshaped: usize,
}

/// The faces with zero-length edges collapsed (a corner at the same place as the next goes)
/// and the faces left with no area removed. A quad with one zero-length edge becomes the
/// triangle it is. Vertices are never merged or moved.
pub fn cull_degenerate(v: &[P3], faces: &[Face]) -> Culled {
    let mut out = Culled {
        faces: Vec::with_capacity(faces.len()),
        removed: 0,
        reshaped: 0,
    };
    for f in faces {
        let c = corners(f);
        let mut kept: Vec<u32> = Vec::with_capacity(4);
        for (i, &k) in c.iter().enumerate() {
            let next = c[(i + 1) % c.len()];
            if v[k as usize] != v[next as usize] {
                kept.push(k);
            }
        }
        let longest = (0..c.len())
            .map(|i| len(sub(v[c[(i + 1) % c.len()] as usize], v[c[i] as usize])))
            .fold(0.0, f64::max);
        if kept.len() < 3 || len(vector_area(v, &kept)) <= ZERO_AREA * longest * longest {
            out.removed += 1;
            continue;
        }
        if kept.len() < c.len() {
            out.reshaped += 1;
            out.faces.push([kept[0], kept[1], kept[2], kept[2]]);
        } else {
            out.faces.push(*f);
        }
    }
    out
}

/// The vertices some face uses, in their order, and the faces renumbered onto them (what
/// openNURBS `ON_Mesh::CullUnusedVertices` keeps).
pub fn compact(v: &[P3], faces: &[Face]) -> (Vec<P3>, Vec<Face>) {
    let mut new = vec![u32::MAX; v.len()];
    for f in faces {
        for &k in f {
            new[k as usize] = 0;
        }
    }
    let mut kept = Vec::new();
    for (k, n) in new.iter_mut().enumerate() {
        if *n == 0 {
            *n = kept.len() as u32;
            kept.push(v[k]);
        }
    }
    let faces = faces.iter().map(|f| f.map(|k| new[k as usize])).collect();
    (kept, faces)
}

/// Each edge `[low, high]` with the faces that use it, in edge order.
pub fn edges(faces: &[Face]) -> BTreeMap<[u32; 2], Vec<usize>> {
    let mut out: BTreeMap<[u32; 2], Vec<usize>> = BTreeMap::new();
    for (k, f) in faces.iter().enumerate() {
        let c = corners(f);
        for i in 0..c.len() {
            let (a, b) = (c[i], c[(i + 1) % c.len()]);
            out.entry([a.min(b), a.max(b)]).or_default().push(k);
        }
    }
    out
}

/// The edges three or more faces share (ExtractNonManifoldMeshEdges, #1672), one
/// `[low, high]` per place, in edge order. Edges compare by their end positions exactly,
/// so an unwelded mesh's coincident edges count as one; with no face used twice.
pub fn non_manifold_edges(v: &[P3], faces: &[Face]) -> Vec<[u32; 2]> {
    let key = |e: &[u32; 2]| {
        let (a, b) = (
            v[e[0] as usize].map(f64::to_bits),
            v[e[1] as usize].map(f64::to_bits),
        );
        if a <= b {
            (a, b)
        } else {
            (b, a)
        }
    };
    let all = edges(faces);
    let mut at: BTreeMap<_, Vec<usize>> = BTreeMap::new();
    for (e, f) in &all {
        at.entry(key(e)).or_default().extend(f.iter().copied());
    }
    let mut seen = std::collections::BTreeSet::new();
    all.keys()
        .filter(|e| {
            let k = key(e);
            let mut f = at[&k].clone();
            f.sort_unstable();
            f.dedup();
            f.len() >= 3 && seen.insert(k)
        })
        .copied()
        .collect()
}

/// The faces of the disjoint piece holding face `start` (ExtractMeshPart, #1671), sorted:
/// faces join when they share a vertex, compared by index or by exact position.
pub fn connected_piece(v: &[P3], faces: &[Face], start: usize) -> Vec<usize> {
    if start >= faces.len() {
        return Vec::new();
    }
    let place = |k: u32| v[k as usize].map(f64::to_bits);
    let mut by_place: BTreeMap<[u64; 3], Vec<usize>> = BTreeMap::new();
    for (i, f) in faces.iter().enumerate() {
        for &k in corners(f) {
            by_place.entry(place(k)).or_default().push(i);
        }
    }
    let mut done = vec![false; faces.len()];
    let mut todo = vec![start];
    done[start] = true;
    while let Some(i) = todo.pop() {
        for &k in corners(&faces[i]) {
            for &j in &by_place[&place(k)] {
                if !done[j] {
                    done[j] = true;
                    todo.push(j);
                }
            }
        }
    }
    (0..faces.len()).filter(|&i| done[i]).collect()
}

/// ExtractMeshPart with `ExtractWholeDisjointParts=No` (MEASURED help: "extracts all mesh faces
/// radiating out from the selected face to unwelded, non-manifold, or naked edges"): the faces
/// reached from `start` across WELDED edges (both faces use the same two vertex indices).
/// With `stop_non_manifold` (`ExtractToNonManifoldEdges=Yes`) an edge three or more faces
/// share is not crossed either. Ascending face indices.
pub fn welded_part(faces: &[Face], start: usize, stop_non_manifold: bool) -> Vec<usize> {
    if start >= faces.len() {
        return Vec::new();
    }
    let by_edge = edges(faces);
    let mut done = vec![false; faces.len()];
    let mut todo = vec![start];
    done[start] = true;
    while let Some(i) = todo.pop() {
        let c = corners(&faces[i]);
        for j in 0..c.len() {
            let (a, b) = (c[j], c[(j + 1) % c.len()]);
            let users = &by_edge[&[a.min(b), a.max(b)]];
            if stop_non_manifold && users.len() > 2 {
                continue;
            }
            for &k in users {
                if !done[k] {
                    done[k] = true;
                    todo.push(k);
                }
            }
        }
    }
    (0..faces.len()).filter(|&i| done[i]).collect()
}

/// The edges one face uses: the naked edges and the unwelded ones (DupMeshEdge `All`).
pub fn naked_edges(faces: &[Face]) -> Vec<[u32; 2]> {
    edges(faces)
        .into_iter()
        .filter(|(_, f)| f.len() == 1)
        .map(|(e, _)| e)
        .collect()
}

/// SelEdgeLoop (#1911): the loop of edges through `start` (`[low, high]`), in edge order.
/// MEASURED (help): "selects a loop of mesh/SubD edges by picking an edge in the loop";
/// the loop continues straight through a vertex with four edges -- to the edge there that
/// shares no face with the one it came along -- and stops at a vertex with another number
/// of edges, at a vertex on a naked or non-manifold edge, or where it closes. Edges are by
/// vertex index (an unwelded seam stops it too). An edge the faces do not have gives none.
pub fn edge_loop(faces: &[Face], start: [u32; 2]) -> Vec<[u32; 2]> {
    let all = edges(faces);
    let start = [start[0].min(start[1]), start[0].max(start[1])];
    if !all.contains_key(&start) {
        return Vec::new();
    }
    let mut at: BTreeMap<u32, Vec<[u32; 2]>> = BTreeMap::new();
    for e in all.keys() {
        at.entry(e[0]).or_default().push(*e);
        at.entry(e[1]).or_default().push(*e);
    }
    let mut out = std::collections::BTreeSet::from([start]);
    for first in [start[1], start[0]] {
        let (mut e, mut p) = (start, first);
        loop {
            let round = &at[&p];
            // A naked or non-manifold edge at the vertex stops the loop. The other
            // valences need no test of their own: only at four edges is exactly one edge
            // free of the faces `e` has.
            if round.iter().any(|r| all[r].len() != 2) {
                break;
            }
            let came = &all[&e];
            let ahead: Vec<_> = round
                .iter()
                .filter(|r| **r != e && !all[*r].iter().any(|f| came.contains(f)))
                .collect();
            let [next] = ahead[..] else {
                break;
            };
            if !out.insert(*next) {
                break;
            }
            p = if next[0] == p { next[1] } else { next[0] };
            e = *next;
        }
    }
    out.into_iter().collect()
}

/// Which edges [`extract_edges`] copies out (ExtractMeshEdges, #1517).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ExtractBy {
    /// Edges two faces share whose normals differ by more than the first angle and at
    /// most the second, in degrees.
    Angle(f64, f64),
    /// Edges used by one face whose ends sit at the same places as another face's edge
    /// with other vertex indices: the two sides of an unwelded seam (each side is listed).
    Unwelded,
}

/// The edges `[low, high]` of the mesh chosen by `by`, plus (with `naked`) the edges one
/// face uses that have no coincident twin, in edge order. Positions compare exactly (an
/// unwelded seam repeats the same coordinates). A face with no area has no normal and
/// gives no angle.
pub fn extract_edges(v: &[P3], faces: &[Face], by: ExtractBy, naked: bool) -> Vec<[u32; 2]> {
    let all = edges(faces);
    let key = |e: &[u32; 2]| {
        let (a, b) = (
            v[e[0] as usize].map(f64::to_bits),
            v[e[1] as usize].map(f64::to_bits),
        );
        if a <= b {
            (a, b)
        } else {
            (b, a)
        }
    };
    let mut at_place: BTreeMap<_, usize> = BTreeMap::new();
    for (e, f) in &all {
        if f.len() == 1 {
            *at_place.entry(key(e)).or_default() += 1;
        }
    }
    let normal = |k: usize| {
        let n = vector_area(v, corners(&faces[k]));
        let l = len(n);
        (l > 0.0).then(|| [n[0] / l, n[1] / l, n[2] / l])
    };
    all.iter()
        .filter(|(e, f)| {
            let twin = f.len() == 1 && at_place.get(&key(e)).copied().unwrap_or(0) > 1;
            let chosen = match by {
                ExtractBy::Unwelded => twin,
                ExtractBy::Angle(lo, hi) => {
                    match (f.len(), normal(f[0]), f.get(1).and_then(|&k| normal(k))) {
                        (2, Some(a), Some(b)) => {
                            let deg = dot(a, b).clamp(-1.0, 1.0).dacos().to_degrees();
                            deg > lo && deg <= hi
                        }
                        _ => false,
                    }
                }
            };
            chosen || (naked && f.len() == 1 && !twin)
        })
        .map(|(e, _)| *e)
        .collect()
}

/// `edges` joined into polylines of vertex indices (a closed one repeats its first). A
/// polyline breaks where a vertex has other than two of the edges (MEASURED: polylines work
/// best without 3+ candidates at a vertex) and where it turns by more than `break_angle`
/// degrees.
pub fn chain(v: &[P3], edges: &[[u32; 2]], break_angle: f64) -> Vec<Vec<u32>> {
    let mut at: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for (k, e) in edges.iter().enumerate() {
        at.entry(e[0]).or_default().push(k);
        at.entry(e[1]).or_default().push(k);
    }
    let other = |k: usize, p: u32| {
        if edges[k][0] == p {
            edges[k][1]
        } else {
            edges[k][0]
        }
    };
    let limit = break_angle.to_radians().dcos();
    let breaks = |p: u32| -> bool {
        let e = &at[&p];
        if e.len() != 2 {
            return true;
        }
        let (a, b) = (other(e[0], p), other(e[1], p));
        let (d1, d2) = (
            sub(v[p as usize], v[a as usize]),
            sub(v[b as usize], v[p as usize]),
        );
        let l = len(d1) * len(d2);
        l > 0.0 && dot(d1, d2) / l < limit - 1e-12
    };
    let mut used = vec![false; edges.len()];
    let mut out = Vec::new();
    let walk = |start: u32, first: usize, used: &mut Vec<bool>| {
        let mut line = vec![start];
        let (mut p, mut k) = (start, first);
        loop {
            used[k] = true;
            p = other(k, p);
            line.push(p);
            if p == start || breaks(p) {
                break;
            }
            match at[&p].iter().find(|&&n| !used[n]) {
                Some(&n) => k = n,
                None => break,
            }
        }
        line
    };
    let starts: Vec<u32> = at.keys().copied().filter(|&p| breaks(p)).collect();
    for p in starts {
        for k in at[&p].clone() {
            if !used[k] {
                out.push(walk(p, k, &mut used));
            }
        }
    }
    // Loops with no break: from their lowest vertex.
    for k in 0..edges.len() {
        if !used[k] {
            out.push(walk(edges[k][0], k, &mut used));
        }
    }
    out
}

/// Why [`swap_edge`] refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwapRefused {
    /// The edge is not on exactly two faces.
    NotShared,
    /// One of the two faces is a quad.
    Quad,
    /// The other diagonal is an edge already.
    Duplicate,
    /// The two triangles do not form a convex quad: the swap would fold them.
    Folds,
}

/// The faces with the edge `a`-`b` shared by two triangles replaced by the other diagonal
/// of their quad; both new triangles keep the winding of the old ones.
pub fn swap_edge(v: &[P3], faces: &[Face], a: u32, b: u32) -> Result<Vec<Face>, SwapRefused> {
    let all = edges(faces);
    let on = all
        .get(&[a.min(b), a.max(b)])
        .ok_or(SwapRefused::NotShared)?;
    if on.len() != 2 || on[0] == on[1] {
        return Err(SwapRefused::NotShared);
    }
    let (f1, f2) = (faces[on[0]], faces[on[1]]);
    if corners(&f1).len() != 3 || corners(&f2).len() != 3 {
        return Err(SwapRefused::Quad);
    }
    // Rotate a triangle to (x, y, apex) running x -> y.
    let rot = |f: Face, x: u32, y: u32| -> Option<u32> {
        (0..3).find_map(|i| (f[i] == x && f[(i + 1) % 3] == y).then_some(f[(i + 2) % 3]))
    };
    let (p, q) = if rot(f1, a, b).is_some() {
        (a, b)
    } else {
        (b, a)
    };
    let c = rot(f1, p, q).ok_or(SwapRefused::NotShared)?;
    // The neighbour must run the other way round (q -> p); else the pair disagrees.
    let d = rot(f2, q, p).ok_or(SwapRefused::Folds)?;
    if c == d {
        return Err(SwapRefused::Folds);
    }
    if all.contains_key(&[c.min(d), c.max(d)]) {
        return Err(SwapRefused::Duplicate);
    }
    let pt = |k: u32| v[k as usize];
    let old = {
        let n1 = cross(sub(pt(q), pt(p)), sub(pt(c), pt(p)));
        let n2 = cross(sub(pt(p), pt(q)), sub(pt(d), pt(q)));
        [n1[0] + n2[0], n1[1] + n2[1], n1[2] + n2[2]]
    };
    // New triangles (p, d, c) and (d, q, c): both must face the old pair's side.
    let t1 = cross(sub(pt(d), pt(p)), sub(pt(c), pt(p)));
    let t2 = cross(sub(pt(q), pt(d)), sub(pt(c), pt(d)));
    let scale = dot(old, old);
    if dot(t1, old) <= ZERO_AREA * scale || dot(t2, old) <= ZERO_AREA * scale {
        return Err(SwapRefused::Folds);
    }
    let mut out = faces.to_vec();
    out[on[0]] = [p, d, c, c];
    out[on[1]] = [d, q, c, c];
    Ok(out)
}

/// Why [`collapse`] refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollapseRefused {
    /// The two vertices share no edge.
    NotAnEdge,
    /// The collapse would leave three or more faces on one edge.
    NonManifold,
    /// Every face would go.
    NoFaceLeft,
}

/// The faces with vertex `from` merged into vertex `to` (CollapseMeshVertex,
/// CollapseMeshEdge): `from` is renumbered `to`, a corner repeating its neighbour goes, a
/// quad left with three corners becomes that triangle and a face left with fewer goes. No
/// vertex moves. OURS: refused when an edge would end up with more faces than any edge had
/// before (a collapse that makes a non-manifold edge), or when no face is left.
pub fn collapse(faces: &[Face], from: u32, to: u32) -> Result<Vec<Face>, CollapseRefused> {
    let before = edges(faces);
    if from == to || !before.contains_key(&[from.min(to), from.max(to)]) {
        return Err(CollapseRefused::NotAnEdge);
    }
    let mut out = Vec::with_capacity(faces.len());
    for f in faces {
        let c: Vec<u32> = corners(f)
            .iter()
            .map(|&k| if k == from { to } else { k })
            .collect();
        let mut kept: Vec<u32> = Vec::with_capacity(4);
        for (i, &k) in c.iter().enumerate() {
            if k != c[(i + 1) % c.len()] {
                kept.push(k);
            }
        }
        // A quad whose diagonal collapsed folds onto itself (a, b, a, d): it goes.
        let mut distinct = kept.clone();
        distinct.sort_unstable();
        distinct.dedup();
        if distinct.len() < 3 || distinct.len() < kept.len() {
            continue;
        }
        out.push(match kept.len() {
            3 => [kept[0], kept[1], kept[2], kept[2]],
            _ => [kept[0], kept[1], kept[2], kept[3]],
        });
    }
    if out.is_empty() {
        return Err(CollapseRefused::NoFaceLeft);
    }
    let most = |m: &BTreeMap<[u32; 2], Vec<usize>>| m.values().map(Vec::len).max().unwrap_or(0);
    if most(&edges(&out)) > most(&before).max(2) {
        return Err(CollapseRefused::NonManifold);
    }
    Ok(out)
}

/// The vertex at the other end of vertex `k`'s shortest edge (CollapseMeshVertex), the
/// lowest index on a tie.
pub fn nearest_neighbour(v: &[P3], faces: &[Face], k: u32) -> Option<u32> {
    edges(faces)
        .keys()
        .filter_map(|e| match *e {
            [a, b] if a == k => Some(b),
            [a, b] if b == k => Some(a),
            _ => None,
        })
        .map(|o| (len(sub(v[o as usize], v[k as usize])), o))
        .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
        .map(|(_, o)| o)
}

/// The face a ray from `origin` along `dir` meets first, and the distance along it
/// (Moller-Trumbore on the face's triangles; either side counts).
pub fn ray_face(v: &[P3], faces: &[Face], origin: P3, dir: P3) -> Option<(usize, f64)> {
    let mut best: Option<(usize, f64)> = None;
    for (k, f) in faces.iter().enumerate() {
        let c = corners(f);
        for i in 1..c.len() - 1 {
            let (p0, p1, p2) = (v[c[0] as usize], v[c[i] as usize], v[c[i + 1] as usize]);
            let (e1, e2) = (sub(p1, p0), sub(p2, p0));
            let h = cross(dir, e2);
            let det = dot(e1, h);
            if det.abs() < 1e-300 {
                continue;
            }
            let s = sub(origin, p0);
            let u = dot(s, h) / det;
            let qv = cross(s, e1);
            let w = dot(dir, qv) / det;
            if !(0.0..=1.0).contains(&u) || w < 0.0 || u + w > 1.0 {
                continue;
            }
            let t = dot(e2, qv) / det;
            if t > 0.0 && best.is_none_or(|(_, b)| t < b) {
                best = Some((k, t));
            }
        }
    }
    best
}

/// The edge among `edges` nearest to the screen point `at` and its distance, of those
/// whose two ends project (`screen[i]` is vertex `i` on screen, `None` behind the eye).
pub fn nearest_edge(
    screen: &[Option<[f64; 2]>],
    edges: &[[u32; 2]],
    at: [f64; 2],
) -> Option<(usize, f64)> {
    let mut best: Option<(usize, f64)> = None;
    for (k, e) in edges.iter().enumerate() {
        let (Some(a), Some(b)) = (screen[e[0] as usize], screen[e[1] as usize]) else {
            continue;
        };
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let l2 = dx * dx + dy * dy;
        let t = if l2 > 0.0 {
            (((at[0] - a[0]) * dx + (at[1] - a[1]) * dy) / l2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let d = (at[0] - a[0] - t * dx).dhypot(at[1] - a[1] - t * dy);
        if best.is_none_or(|(_, b)| d < b) {
            best = Some((k, d));
        }
    }
    best
}

/// The faces of a mesh with edge `a`-`b` split at the new vertex `m` (SplitMeshEdge,
/// #1592): each face using the edge is cut through `m`, keeping its winding. A triangle
/// `(a, b, c)` becomes `(a, m, c)` and `(m, b, c)`; a quad `(a, b, c, d)` becomes the
/// triangles `(a, m, d)`, `(m, b, c)` and `(m, c, d)` (OURS: a fan from `m`). The other
/// faces stay in place; the new ones take the cut face's place. `None` when no face uses
/// the edge.
pub fn split_edge(faces: &[Face], a: u32, b: u32, m: u32) -> Option<Vec<Face>> {
    let mut out = Vec::with_capacity(faces.len() + 4);
    let mut cut = false;
    for f in faces {
        let c = corners(f);
        let n = c.len();
        // The corner `i` where the edge runs c[i] -> c[i + 1], either way round.
        let at = (0..n).find(|&i| {
            let (p, q) = (c[i], c[(i + 1) % n]);
            (p == a && q == b) || (p == b && q == a)
        });
        let Some(i) = at else {
            out.push(*f);
            continue;
        };
        cut = true;
        let r: Vec<u32> = (0..n).map(|k| c[(i + k) % n]).collect();
        let tri = |x: u32, y: u32, z: u32| [x, y, z, z];
        if n == 3 {
            out.push(tri(r[0], m, r[2]));
            out.push(tri(m, r[1], r[2]));
        } else {
            out.push(tri(r[0], m, r[3]));
            out.push(tri(m, r[1], r[2]));
            out.push(tri(m, r[2], r[3]));
        }
    }
    cut.then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An `n` x `n` grid of quads on (n+1)^2 vertices numbered row by row.
    fn grid(n: u32) -> Vec<Face> {
        (0..n * n)
            .map(|k| {
                let at = k / n * (n + 1) + k % n;
                [at, at + 1, at + n + 2, at + n + 1]
            })
            .collect()
    }

    #[test]
    fn edge_loop_runs_across_a_grid_and_stops_at_the_rim() {
        // 3 x 3: vertices 0..15, rows of 4. The edge 5-6 (row 1) runs through 4 and 7,
        // which are on the rim (3 edges), so the loop is the whole row 4-5-6-7.
        let f = grid(3);
        assert_eq!(edge_loop(&f, [6, 5]), [[4, 5], [5, 6], [6, 7]]);
        // A rim edge: its ends have 3 edges and a naked one, so it is alone.
        assert_eq!(edge_loop(&f, [0, 1]), [[0, 1]]);
        // A column edge 5-9 runs 1-5-9-13.
        assert_eq!(edge_loop(&f, [5, 9]), [[1, 5], [5, 9], [9, 13]]);
        assert!(edge_loop(&f, [0, 5]).is_empty(), "not an edge");
    }

    #[test]
    fn edge_loop_closes_around_a_tube_and_stops_at_other_valences() {
        // A tube of 4 quads around, 2 rings high: the middle ring 4..8 is all 4-valent.
        let ring = |r: u32, i: u32| r * 4 + i % 4;
        let f: Vec<Face> = (0..2)
            .flat_map(|r| {
                (0..4).map(move |i| {
                    [
                        ring(r, i),
                        ring(r, i + 1),
                        ring(r + 1, i + 1),
                        ring(r + 1, i),
                    ]
                })
            })
            .collect();
        assert_eq!(edge_loop(&f, [4, 5]), [[4, 5], [4, 7], [5, 6], [6, 7]]);
        // Six triangles around vertex 0: three edges there share no face with 0-1, so
        // the loop does not go on (nor at the rim end, 1).
        let fan: Vec<Face> = (1..=6).map(|i| [0, i, i % 6 + 1, i % 6 + 1]).collect();
        assert_eq!(edge_loop(&fan, [0, 1]), [[0, 1]]);
    }

    /// A 2 x 3 x 4 box with its normals outward: four quads and two sides of two triangles.
    const CORNERS: [P3; 8] = [
        [0., 0., 0.],
        [2., 0., 0.],
        [2., 3., 0.],
        [0., 3., 0.],
        [0., 0., 4.],
        [2., 0., 4.],
        [2., 3., 4.],
        [0., 3., 4.],
    ];
    const FACES: [Face; 8] = [
        [0, 3, 2, 1],
        [4, 5, 6, 7],
        [0, 1, 5, 4],
        [1, 2, 6, 5],
        [2, 3, 7, 7],
        [2, 7, 6, 6],
        [3, 0, 4, 4],
        [3, 4, 7, 7],
    ];

    fn area(v: &[P3], faces: &[Face]) -> f64 {
        faces.iter().map(|f| len(vector_area(v, corners(f)))).sum()
    }

    #[test]
    fn a_clean_box_loses_nothing() {
        let c = cull_degenerate(&CORNERS, &FACES);
        assert_eq!((c.faces, c.removed, c.reshaped), (FACES.to_vec(), 0, 0));
    }

    #[test]
    fn collapsed_and_flat_faces_go_and_the_area_stays() {
        let mut v = CORNERS.to_vec();
        v.push(v[1]); // 8: unwelded twin of 1
        v.push([1., 0., 0.]); // 9: on edge 0-1
        let mut f = FACES.to_vec();
        f.push([0, 1, 8, 8]); // two corners at one place: no area
        f.push([0, 9, 1, 1]); // three collinear corners: no area
        f[2] = [0, 8, 5, 4]; // still the -y side, on the twin
        f.push([1, 2, 6, 6]); // stays
        let c = cull_degenerate(&v, &f);
        assert_eq!(c.removed, 2);
        assert_eq!(c.faces.len(), f.len() - 2);
        assert!(!c.faces.contains(&[0, 1, 8, 8]) && !c.faces.contains(&[0, 9, 1, 1]));
        assert!((area(&v, &c.faces) - area(&v, &f)).abs() < 1e-12);
        // A quad with one zero-length edge is the triangle left.
        let q = cull_degenerate(&v, &[[0, 1, 8, 5]]);
        assert_eq!((q.faces, q.removed, q.reshaped), (vec![[0, 8, 5, 5]], 0, 1));
    }

    #[test]
    fn compacting_drops_the_unused_vertices_in_order() {
        let v = [[0., 0., 0.], [9., 9., 9.], [1., 0., 0.], [0., 1., 0.]];
        let (kept, f) = compact(&v, &[[0, 2, 3, 3]]);
        assert_eq!(kept, vec![v[0], v[2], v[3]]);
        assert_eq!(f, vec![[0, 1, 2, 2]]);
    }

    #[test]
    fn an_open_box_has_one_naked_loop_of_four() {
        let open: Vec<Face> = FACES[1..].to_vec(); // no bottom
        let naked = naked_edges(&open);
        assert_eq!(naked, vec![[0, 1], [0, 3], [1, 2], [2, 3]]);
        let lines = chain(&CORNERS, &naked, 20.0);
        // The corners turn 90 degrees: four lines at BreakAngle 20, one loop at 90.
        assert_eq!(lines.len(), 4, "{lines:?}");
        let loop_ = chain(&CORNERS, &naked, 90.0);
        assert_eq!(loop_.len(), 1, "{loop_:?}");
        assert_eq!(loop_[0].len(), 5);
        assert_eq!(loop_[0].first(), loop_[0].last());
        assert!(naked_edges(&FACES).is_empty());
    }

    #[test]
    fn a_vertex_with_three_edges_breaks_the_polyline() {
        let v = [[0., 0., 0.], [1., 0., 0.], [2., 0., 0.], [1., 1., 0.]];
        let lines = chain(&v, &[[0, 1], [1, 2], [1, 3]], 180.0);
        assert_eq!(lines.len(), 3, "{lines:?}");
        let straight = chain(&v, &[[0, 1], [1, 2]], 0.0);
        assert_eq!(straight, vec![vec![0, 1, 2]]);
    }

    #[test]
    fn swapping_the_diagonal_of_a_square_keeps_area_and_normals() {
        let v = [[0., 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]];
        let f = [[0, 1, 2, 2], [0, 2, 3, 3]];
        let s = swap_edge(&v, &f, 2, 0).unwrap();
        assert_eq!(s.len(), 2);
        let e = edges(&s);
        assert!(e.contains_key(&[1, 3]) && !e.contains_key(&[0, 2]), "{s:?}");
        assert!((area(&v, &s) - 1.0).abs() < 1e-12);
        for g in &s {
            assert!(vector_area(&v, corners(g))[2] > 0.0, "{g:?} turned");
        }
        // Swapped back, the old diagonal returns.
        assert!(edges(&swap_edge(&v, &s, 1, 3).unwrap()).contains_key(&[0, 2]));
        assert_eq!(swap_edge(&v, &f, 0, 1), Err(SwapRefused::NotShared));
    }

    #[test]
    fn a_swap_that_would_fold_or_meet_a_quad_is_refused() {
        // A dart: the other diagonal runs outside the pair.
        let v = [[0., 0., 0.], [2., 0., 0.], [1., 0.2, 0.], [1., 2., 0.]];
        let f = [[0, 1, 2, 2], [0, 2, 3, 3]];
        assert_eq!(swap_edge(&v, &f, 0, 2), Err(SwapRefused::Folds));
        let quads = [[0, 3, 2, 1], [0, 1, 5, 4]];
        assert_eq!(swap_edge(&CORNERS, &quads, 0, 1), Err(SwapRefused::Quad));
        // A tetrahedron: the other diagonal of any pair is an edge already.
        let v = [[0., 0., 0.], [1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
        let f = [[0, 2, 1, 1], [0, 1, 3, 3], [1, 2, 3, 3], [0, 3, 2, 2]];
        assert_eq!(swap_edge(&v, &f, 0, 1), Err(SwapRefused::Duplicate));
    }

    #[test]
    fn a_ray_meets_the_nearest_face_and_an_edge_the_nearest_on_screen() {
        // Down the z axis through x=1, y=1.5: the top first, at distance 6.
        let hit = ray_face(&CORNERS, &FACES, [1., 1.5, 10.], [0., 0., -1.]);
        assert_eq!(hit, Some((1, 6.0)));
        assert_eq!(
            ray_face(&CORNERS, &FACES, [9., 9., 10.], [0., 0., -1.]),
            None
        );
        let screen = [Some([0., 0.]), Some([10., 0.]), None, Some([0., 10.])];
        let e = [[0, 1], [0, 3], [1, 2]];
        assert_eq!(nearest_edge(&screen, &e, [5., 1.]), Some((0, 1.0)));
        assert_eq!(nearest_edge(&screen, &e, [1., 7.]), Some((1, 1.0)));
    }

    /// A unit cube: 8 welded corners, 6 quads, outward.
    fn cube() -> (Vec<P3>, Vec<Face>) {
        let v = vec![
            [0., 0., 0.],
            [1., 0., 0.],
            [1., 1., 0.],
            [0., 1., 0.],
            [0., 0., 1.],
            [1., 0., 1.],
            [1., 1., 1.],
            [0., 1., 1.],
        ];
        let f = vec![
            [0, 3, 2, 1],
            [4, 5, 6, 7],
            [0, 1, 5, 4],
            [1, 2, 6, 5],
            [2, 3, 7, 6],
            [3, 0, 4, 7],
        ];
        (v, f)
    }

    #[test]
    fn align_vertices_takes_what_is_closer_than_the_distance() {
        let v = vec![[0., 0., 0.], [1., 0., 0.], [1.25, 0., 0.], [1., 5., 0.]];
        let first = align_vertices(&v, 0.5, false);
        assert_eq!(first, vec![v[0], v[1], v[1], v[3]]);
        let mean = align_vertices(&v, 0.5, true);
        assert_eq!(mean, vec![v[0], [1.125, 0., 0.], [1.125, 0., 0.], v[3]]);
        // Exactly the distance apart is not closer.
        assert_eq!(align_vertices(&v, 0.25, false), v);
        // Far from the origin and on either side of a cell border.
        let far = vec![[-1e6, 2e6, 3.0], [-1e6 - 0.25, 2e6 - 0.25, 3.25]];
        assert_eq!(align_vertices(&far, 0.5, false), vec![far[0]; 2]);
    }

    /// A row of vertices each closer than the distance to the next does not collapse: the
    /// cluster is what lies close to its first vertex.
    #[test]
    fn align_vertices_makes_no_chains() {
        let v: Vec<P3> = (0..5).map(|i| [0.75 * f64::from(i), 0., 0.]).collect();
        let to = align_vertices(&v, 1.0, false);
        assert_eq!(to, vec![v[0], v[0], v[2], v[2], v[4]]);
        let mean = align_vertices(&v, 1.0, true);
        assert_eq!(mean[..2], [[0.375, 0., 0.]; 2]);
        assert_eq!(mean[4], v[4]);
    }
    /// Only the marked vertices take part: an unmarked one neither moves nor is a target.
    #[test]
    fn align_vertices_among_skips_the_unmarked() {
        let v = [
            [0.0, 0.0, 0.0],
            [0.1, 0.0, 0.0],
            [5.0, 0.0, 0.0],
            [5.1, 0.0, 0.0],
        ];
        let to = align_vertices_among(&v, 0.5, false, &[false, true, true, true]);
        assert_eq!(to, vec![v[0], v[1], v[2], v[2]]);
        assert_eq!(
            align_vertices_among(&v, 0.5, false, &[true; 4]),
            align_vertices(&v, 0.5, false)
        );
    }

    #[test]
    fn extract_edges_by_angle_finds_the_creases_only() {
        let (v, mut f) = cube();
        let all = extract_edges(&v, &f, ExtractBy::Angle(45.0, 180.0), false);
        assert_eq!(all.len(), 12);
        // Above the 90-degree creases: none; a window that holds 90: all.
        assert!(extract_edges(&v, &f, ExtractBy::Angle(90.0, 180.0), false).is_empty());
        assert_eq!(
            extract_edges(&v, &f, ExtractBy::Angle(89.0, 90.0), false).len(),
            12
        );
        // Below the creases: none (MaxAngle bounds the window).
        assert!(extract_edges(&v, &f, ExtractBy::Angle(10.0, 45.0), false).is_empty());
        // The top split into two triangles: its diagonal is flat and not taken.
        f[1] = [4, 5, 6, 6];
        f.push([4, 6, 7, 7]);
        let split = extract_edges(&v, &f, ExtractBy::Angle(45.0, 180.0), false);
        assert_eq!(split.len(), 12);
        assert!(!split.contains(&[4, 6]));
        assert_eq!(
            extract_edges(&v, &f, ExtractBy::Angle(-1.0, 180.0), false).len(),
            13
        );
        assert!(extract_edges(&v, &f, ExtractBy::Unwelded, true).is_empty());
    }

    #[test]
    fn extract_edges_unwelded_and_naked() {
        // Two quads side by side, the middle side unwelded (vertices 1,2 and 4,5 coincide).
        let v = vec![
            [0., 0., 0.],
            [1., 0., 0.],
            [1., 1., 0.],
            [0., 1., 0.],
            [1., 0., 0.],
            [1., 1., 0.],
            [2., 0., 0.],
            [2., 1., 0.],
        ];
        let f = vec![[0, 1, 2, 3], [4, 6, 7, 5]];
        assert_eq!(
            extract_edges(&v, &f, ExtractBy::Unwelded, false),
            vec![[1, 2], [4, 5]]
        );
        // Flat: no angle crease anywhere.
        assert!(extract_edges(&v, &f, ExtractBy::Angle(1.0, 180.0), false).is_empty());
        // Naked: the outer rim (6 edges), the seam sides are not naked.
        let n = extract_edges(&v, &f, ExtractBy::Angle(1.0, 180.0), true);
        assert_eq!(n.len(), 6);
        assert!(!n.contains(&[1, 2]) && !n.contains(&[4, 5]));
        assert_eq!(extract_edges(&v, &f, ExtractBy::Unwelded, true).len(), 8);
    }

    /// Every directed edge of a closed, consistently wound mesh appears exactly once.
    fn wound_once(faces: &[Face]) -> bool {
        let mut seen = std::collections::BTreeSet::new();
        faces.iter().all(|f| {
            let c = corners(f);
            (0..c.len()).all(|i| seen.insert([c[i], c[(i + 1) % c.len()]]))
        })
    }

    #[test]
    fn split_edge_cuts_both_faces_and_keeps_the_box_closed_and_wound() {
        let mut v = CORNERS.to_vec();
        // Between two quads (0-1) and between two triangles (2-7).
        for (a, b) in [(0u32, 1u32), (7, 2)] {
            let (pa, pb) = (v[a as usize], v[b as usize]);
            v.push([0, 1, 2].map(|k| 0.25 * pa[k] + 0.75 * pb[k]));
            let m = (v.len() - 1) as u32;
            let before = if a == 0 {
                FACES.to_vec()
            } else {
                split_edge(&FACES, 0, 1, 8).unwrap()
            };
            let f = split_edge(&before, a, b, m).unwrap();
            // Two quads -> six triangles; two triangles -> four.
            let more = if a == 0 { 4 } else { 2 };
            assert_eq!(f.len(), before.len() + more);
            assert!(naked_edges(&f).is_empty(), "{f:?}");
            assert!(wound_once(&f), "{f:?}");
            assert!((area(&v, &f) - area(&CORNERS, &FACES)).abs() < 1e-12);
            assert!(!edges(&f).contains_key(&[a.min(b), a.max(b)]));
            assert_eq!(edges(&f)[&[a.min(m), a.max(m)]].len(), 2);
        }
        // An edge no face uses: nothing to split.
        assert_eq!(split_edge(&FACES, 0, 6, 8), None);
    }

    /// CollapseMeshVertex/Edge (#1594, #1595): the centre of a 2 x 2 quad grid merged
    /// into a side vertex leaves two triangles and two quads on the same vertices.
    #[test]
    fn collapse_merges_a_vertex_and_reshapes_its_faces() {
        let grid: Vec<Face> = vec![[0, 1, 4, 3], [1, 2, 5, 4], [3, 4, 7, 6], [4, 5, 8, 7]];
        let out = collapse(&grid, 4, 1).unwrap();
        assert_eq!(
            out,
            vec![[0, 1, 3, 3], [1, 2, 5, 5], [3, 1, 7, 6], [1, 5, 8, 7]]
        );
        assert!(out.iter().all(|f| !f.contains(&4)));
        // Not an edge (0 and 8 are opposite corners); a lone triangle would vanish.
        assert_eq!(collapse(&grid, 0, 8), Err(CollapseRefused::NotAnEdge));
        assert_eq!(
            collapse(&[[0, 1, 2, 2]], 0, 1),
            Err(CollapseRefused::NoFaceLeft)
        );
        // 0 and 1 both reach 4 by other faces: edge 1-4 would carry three faces.
        let fan: Vec<Face> = vec![[0, 1, 2, 2], [0, 3, 4, 4], [1, 4, 5, 5], [0, 4, 6, 6]];
        assert_eq!(collapse(&fan, 0, 1), Err(CollapseRefused::NonManifold));
    }

    #[test]
    fn nearest_neighbour_is_the_shortest_edge() {
        let v: Vec<P3> = vec![[0., 0., 0.], [3., 0., 0.], [0., 1., 0.], [2., 2., 0.]];
        let f: Vec<Face> = vec![[0, 1, 3, 2]];
        assert_eq!(nearest_neighbour(&v, &f, 0), Some(2));
        assert_eq!(nearest_neighbour(&v, &f, 1), Some(3));
        assert_eq!(nearest_neighbour(&v, &[], 1), None);
    }

    #[test]
    fn a_welded_part_stops_at_unwelded_and_optionally_non_manifold_edges() {
        // 0 and 1 welded on [1, 2]; 2 touches 1 along an unwelded copy of [2, 3].
        let v = vec![
            [0., 0., 0.],
            [1., 0., 0.],
            [1., 1., 0.],
            [2., 1., 0.],
            [1., 1., 0.],
            [2., 1., 0.],
            [2., 2., 0.],
        ];
        let f: Vec<Face> = vec![[0, 1, 2, 2], [1, 3, 2, 2], [4, 5, 6, 6]];
        assert_eq!(welded_part(&f, 0, false), [0, 1]);
        assert_eq!(connected_piece(&v, &f, 0), [0, 1, 2]);
        assert_eq!(welded_part(&f, 2, false), [2]);
        // Three faces on edge [0, 1].
        let f: Vec<Face> = vec![[0, 1, 2, 2], [1, 0, 3, 3], [0, 1, 4, 4]];
        assert_eq!(welded_part(&f, 0, false), [0, 1, 2]);
        assert_eq!(welded_part(&f, 0, true), [0]);
        assert!(welded_part(&f, 9, false).is_empty());
    }
}
