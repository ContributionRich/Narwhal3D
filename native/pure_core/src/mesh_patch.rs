// SPDX-License-Identifier: GPL-3.0-or-later
//! `MeshPatch` (#1903): a triangle mesh from curves and points, with closed inner curves as
//! holes. MEASURED (reference help): "creates a polygon mesh from curves and points"; "Closed
//! curves used as the inner boundary are treated as holes"; AngleTolerance makes "polyline
//! approximations of curves".
//!
//! The curves arrive here already as polylines (the host samples them). Every input vertex
//! becomes a mesh vertex, unmoved; the connectivity is a conforming Delaunay triangulation
//! in the best-fit plane of all the input: the Delaunay triangulation of the vertices, then
//! each polyline segment that is not an edge split at a vertex lying on it, or at its
//! midpoint, until every segment is made of mesh edges. Triangles outside the outer
//! boundary or inside a hole are dropped.
//!
//! OURS (flagged): without a closed outer curve the convex hull of the input bounds the
//! mesh; the largest closed curve is the outer boundary and other closed curves of the
//! first selection are kept as edges, not holes; curves that cross each other are refused
//! by name rather than intersected; points outside the boundary are dropped and counted;
//! split points on a segment are placed on the straight segment (between two samples of
//! the curve's polyline approximation).
use crate::mesh_from_points::delaunay;
use narwhal_detmath::DetMath;
use std::collections::HashSet;

pub type P3 = [f64; 3];
type P2 = [f64; 2];

/// More vertices than this (input plus splits) are refused by name.
pub const MAX_VERTICES: usize = 20_000;

/// Why the input makes no mesh.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// Fewer than three distinct points in all.
    TooFew,
    /// Everything lies on one line.
    Collinear,
    /// A coordinate is not finite.
    NotFinite,
    /// More than [`MAX_VERTICES`] (input or after splitting segments).
    TooMany,
    /// Two curves (or one curve with itself) cross.
    Crossing,
    /// A hole is not inside the outer boundary.
    HoleOutside,
    /// Nothing is left inside the boundary (it has no area).
    Empty,
}

impl Refused {
    pub fn reason(self) -> &'static str {
        match self {
            Refused::TooFew => "needs at least 3 distinct points",
            Refused::Collinear => "the curves and points lie on one line",
            Refused::NotFinite => "a point is not finite",
            Refused::TooMany => "more than 20000 vertices is not implemented yet",
            Refused::Crossing => {
                "the curves cross each other; meshing crossing curves is not implemented yet"
            }
            Refused::HoleOutside => "a hole curve is not inside the outer boundary",
            Refused::Empty => "the boundary encloses no area",
        }
    }
}

/// The input: the outer boundary (closed, its first point not repeated; `None`: the convex
/// hull), the holes (closed, likewise), other polylines kept as edges (`closed` says whether
/// the last point joins the first) and loose points.
#[derive(Clone, Debug, Default)]
pub struct PatchInput {
    pub boundary: Option<Vec<P3>>,
    pub holes: Vec<Vec<P3>>,
    pub lines: Vec<(Vec<P3>, bool)>,
    pub points: Vec<P3>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Patch {
    pub vertices: Vec<P3>,
    /// Counter-clockwise seen from `normal`.
    pub triangles: Vec<[u32; 3]>,
    pub normal: P3,
    /// Vertices added on segments to make them mesh edges.
    pub splits: usize,
    /// Loose points outside the boundary or inside a hole, dropped.
    pub dropped: usize,
}

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn orient(a: P2, b: P2, c: P2) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

/// Even-odd: is `p` inside the closed polygon `q`?
fn inside(q: &[P2], p: P2) -> bool {
    let mut c = false;
    for k in 0..q.len() {
        let (a, b) = (q[k], q[(k + 1) % q.len()]);
        if (a[1] > p[1]) != (b[1] > p[1])
            && a[0] + (p[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0]) > p[0]
        {
            c = !c;
        }
    }
    c
}

/// Do segments `ab` and `cd` cross at a point inside both (not at a shared end)?
fn crosses(a: P2, b: P2, c: P2, d: P2, eps: f64) -> bool {
    let (d1, d2) = (orient(a, b, c), orient(a, b, d));
    let (d3, d4) = (orient(c, d, a), orient(c, d, b));
    (d1 > eps && d2 < -eps || d1 < -eps && d2 > eps)
        && (d3 > eps && d4 < -eps || d3 < -eps && d4 > eps)
}

/// Dense samples of a curve thinned to a polyline: a sample is kept where the dense
/// polyline has turned more than `angle` degrees in all since the last kept one (so two kept
/// segments of an arc turn by at most `angle` plus one dense step); the ends are kept.
pub fn thin_by_angle(dense: &[P3], angle: f64) -> Vec<P3> {
    let (Some(&first), Some(&end)) = (dense.first(), dense.last()) else {
        return Vec::new();
    };
    let limit = angle.to_radians();
    let dir = |a: P3, b: P3| {
        let d = sub(b, a);
        let l = dot(d, d).sqrt();
        (l > 0.0).then(|| d.map(|x| x / l))
    };
    let mut out = vec![first];
    let mut turned = 0.0;
    for k in 1..dense.len().saturating_sub(1) {
        let (Some(u), Some(v)) = (dir(dense[k - 1], dense[k]), dir(dense[k], dense[k + 1])) else {
            continue;
        };
        turned += dot(u, v).clamp(-1.0, 1.0).dacos();
        if turned > limit {
            out.push(dense[k]);
            turned = 0.0;
        }
    }
    if dense.len() > 1 {
        out.push(end);
    }
    out
}

struct Build {
    v3: Vec<P3>,
    v2: Vec<P2>,
    eps: f64,
}

impl Build {
    /// The vertex at `p` (an existing one within `eps`, else a new one).
    fn vertex(&mut self, p3: P3, p2: P2) -> usize {
        let near = |q: &P2| (q[0] - p2[0]).abs() <= self.eps && (q[1] - p2[1]).abs() <= self.eps;
        if let Some(k) = self.v2.iter().position(near) {
            return k;
        }
        self.v3.push(p3);
        self.v2.push(p2);
        self.v3.len() - 1
    }
}

/// The mesh, or why there is none. `up` turns the normal to face it (OURS).
pub fn mesh_patch(input: &PatchInput, up: P3) -> Result<Patch, Refused> {
    let mut all: Vec<P3> = input.points.clone();
    all.extend(input.boundary.iter().flatten());
    all.extend(input.holes.iter().flatten());
    all.extend(input.lines.iter().flat_map(|l| l.0.iter()));
    if all.iter().flatten().any(|v| !v.is_finite()) {
        return Err(Refused::NotFinite);
    }
    if all.len() > MAX_VERTICES {
        return Err(Refused::TooMany);
    }
    if all.len() < 3 {
        return Err(Refused::TooFew);
    }
    let (mut x, mut y) = match crate::plane_fit::fit_plane_through_points(&all) {
        Ok(f) => (f.xaxis, f.yaxis),
        Err(crate::plane_fit::ERR_COLLINEAR) => return Err(Refused::Collinear),
        Err(crate::plane_fit::ERR_TOO_FEW_POINTS) => return Err(Refused::TooFew),
        Err(_) => return Err(Refused::NotFinite),
    };
    let mut n = cross(x, y);
    let l = dot(n, n).sqrt();
    if l <= 0.0 {
        return Err(Refused::Collinear);
    }
    n = n.map(|v| v / l);
    if dot(n, up) < 0.0 {
        std::mem::swap(&mut x, &mut y);
        n = n.map(|v| -v);
    }
    let o = all[0];
    let flat = |p: P3| -> P2 {
        let d = sub(p, o);
        [dot(d, x), dot(d, y)]
    };
    let scale = all
        .iter()
        .map(|p| flat(*p))
        .fold(1.0f64, |m, q| m.max(q[0].abs()).max(q[1].abs()));
    let mut b = Build {
        v3: Vec::new(),
        v2: Vec::new(),
        eps: 1e-10 * scale,
    };
    // Loops and lines as vertex indices; segments as index pairs.
    let chain = |pts: &[P3], closed: bool, b: &mut Build| -> (Vec<usize>, Vec<[usize; 2]>) {
        let mut ids: Vec<usize> = Vec::new();
        for p in pts {
            let k = b.vertex(*p, flat(*p));
            if ids.last() != Some(&k) {
                ids.push(k);
            }
        }
        if closed && ids.len() > 1 && ids.first() == ids.last() {
            ids.pop();
        }
        let mut segs: Vec<[usize; 2]> = ids.windows(2).map(|w| [w[0], w[1]]).collect();
        if closed && ids.len() > 2 {
            segs.push([ids[ids.len() - 1], ids[0]]);
        }
        (ids, segs)
    };
    let mut segments: Vec<[usize; 2]> = Vec::new();
    let boundary = match &input.boundary {
        Some(p) => {
            let (ids, s) = chain(p, true, &mut b);
            segments.extend(s);
            Some(ids)
        }
        None => None,
    };
    let mut holes = Vec::new();
    for h in &input.holes {
        let (ids, s) = chain(h, true, &mut b);
        segments.extend(s);
        holes.push(ids);
    }
    for (l, closed) in &input.lines {
        segments.extend(chain(l, *closed, &mut b).1);
    }
    let loose: Vec<usize> = input
        .points
        .iter()
        .map(|p| b.vertex(*p, flat(*p)))
        .collect();
    if b.v2.len() < 3 {
        return Err(Refused::TooFew);
    }
    // Crossing segments never conform by splitting: refused by name.
    let eps2 = b.eps * scale;
    for i in 0..segments.len() {
        for j in i + 1..segments.len() {
            let [a, bb] = segments[i];
            let [c, d] = segments[j];
            if crosses(b.v2[a], b.v2[bb], b.v2[c], b.v2[d], eps2) {
                return Err(Refused::Crossing);
            }
        }
    }
    let polygon = |ids: &[usize], b: &Build| -> Vec<P2> { ids.iter().map(|&k| b.v2[k]).collect() };
    if let Some(outer) = &boundary {
        let q = polygon(outer, &b);
        for h in &holes {
            if !h.iter().all(|&k| inside(&q, b.v2[k]) || outer.contains(&k)) {
                return Err(Refused::HoleOutside);
            }
        }
    }
    let outer_poly = boundary.as_ref().map(|ids| polygon(ids, &b));
    let hole_polys: Vec<Vec<P2>> = holes.iter().map(|h| polygon(h, &b)).collect();
    let input_count = b.v2.len();
    // Conforming Delaunay: split missing segments until every one is a mesh edge.
    let triangles = loop {
        let tri = delaunay(&b.v2).map_err(|e| match e {
            crate::mesh_from_points::Refused::Collinear => Refused::Collinear,
            crate::mesh_from_points::Refused::TooMany => Refused::TooMany,
            crate::mesh_from_points::Refused::NotFinite => Refused::NotFinite,
            crate::mesh_from_points::Refused::TooFew => Refused::TooFew,
        })?;
        let edges: HashSet<[usize; 2]> = tri
            .iter()
            .flat_map(|t| {
                let t = t.map(|k| k as usize);
                [[t[0], t[1]], [t[1], t[2]], [t[2], t[0]]]
            })
            .map(|[a, c]| [a.min(c), a.max(c)])
            .collect();
        let mut next = Vec::with_capacity(segments.len());
        let mut missing = false;
        for &[a, c] in &segments {
            if edges.contains(&[a.min(c), a.max(c)]) {
                next.push([a, c]);
                continue;
            }
            missing = true;
            let (pa, pc) = (b.v2[a], b.v2[c]);
            let len2 = (pc[0] - pa[0]).dpowi(2) + (pc[1] - pa[1]).dpowi(2);
            // A vertex lying on the segment splits it there.
            let on = (0..b.v2.len()).find(|&k| {
                if k == a || k == c {
                    return false;
                }
                let q = b.v2[k];
                let t =
                    ((q[0] - pa[0]) * (pc[0] - pa[0]) + (q[1] - pa[1]) * (pc[1] - pa[1])) / len2;
                t > 0.0 && t < 1.0 && orient(pa, pc, q).abs() <= eps2
            });
            let m = match on {
                Some(k) => k,
                None => {
                    if b.v2.len() >= MAX_VERTICES {
                        return Err(Refused::TooMany);
                    }
                    let (qa, qc) = (b.v3[a], b.v3[c]);
                    b.v3.push(std::array::from_fn(|i| (qa[i] + qc[i]) / 2.0));
                    b.v2.push([(pa[0] + pc[0]) / 2.0, (pa[1] + pc[1]) / 2.0]);
                    b.v2.len() - 1
                }
            };
            next.push([a, m]);
            next.push([m, c]);
        }
        segments = next;
        if !missing {
            break tri;
        }
    };
    let keep = |c: P2| {
        outer_poly.as_ref().is_none_or(|q| inside(q, c)) && !hole_polys.iter().any(|h| inside(h, c))
    };
    let kept: Vec<[u32; 3]> = triangles
        .into_iter()
        .filter(|t| {
            let [p, q, r] = t.map(|k| b.v2[k as usize]);
            keep([(p[0] + q[0] + r[0]) / 3.0, (p[1] + q[1] + r[1]) / 3.0])
        })
        .collect();
    if kept.is_empty() {
        return Err(Refused::Empty);
    }
    // Only the vertices the kept triangles use, in first-use order of the input.
    let mut used = vec![false; b.v3.len()];
    for t in &kept {
        for &k in t {
            used[k as usize] = true;
        }
    }
    let dropped = loose.iter().filter(|&&k| !used[k]).count();
    let mut map = vec![u32::MAX; b.v3.len()];
    let mut vertices = Vec::new();
    for (k, &u) in used.iter().enumerate() {
        if u {
            map[k] = vertices.len() as u32;
            vertices.push(b.v3[k]);
        }
    }
    let triangles = kept.iter().map(|t| t.map(|k| map[k as usize])).collect();
    Ok(Patch {
        vertices,
        triangles,
        normal: n,
        splits: b.v3.len() - input_count,
        dropped,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(x0: f64, y0: f64, s: f64) -> Vec<P3> {
        vec![
            [x0, y0, 0.0],
            [x0 + s, y0, 0.0],
            [x0 + s, y0 + s, 0.0],
            [x0, y0 + s, 0.0],
        ]
    }

    fn area(p: &Patch) -> f64 {
        p.triangles
            .iter()
            .map(|t| {
                let [a, b, c] = t.map(|k| p.vertices[k as usize]);
                let a = [a[0], a[1]];
                orient(a, [b[0], b[1]], [c[0], c[1]]) / 2.0
            })
            .sum()
    }

    /// A square boundary with a square hole: the area is exactly the ring's, every
    /// triangle counter-clockwise from +Z, and every input vertex kept unmoved.
    #[test]
    fn a_square_with_a_hole_has_the_ring_area() {
        let input = PatchInput {
            boundary: Some(square(0.0, 0.0, 4.0)),
            holes: vec![square(1.0, 1.0, 2.0)],
            ..Default::default()
        };
        let p = mesh_patch(&input, [0.0, 0.0, 1.0]).unwrap();
        assert!((area(&p) - 12.0).abs() < 1e-12, "{}", area(&p));
        assert!(p.triangles.iter().all(|t| {
            let [a, b, c] = t.map(|k| p.vertices[k as usize]);
            orient([a[0], a[1]], [b[0], b[1]], [c[0], c[1]]) > 0.0
        }));
        assert_eq!(p.vertices.len(), 8 + p.splits);
        assert!(p.normal[2] > 0.999);
    }

    /// A long thin boundary whose edges are not Delaunay edges: they are split until they
    /// are, so the mesh has exactly the polygon's area (a plain Delaunay of the corners would
    /// cut across the concave notch).
    #[test]
    fn a_concave_boundary_conforms() {
        let l = vec![
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [10.0, 1.0, 0.0],
            [1.0, 1.0, 0.0],
            [1.0, 10.0, 0.0],
            [0.0, 10.0, 0.0],
        ];
        let input = PatchInput {
            boundary: Some(l),
            ..Default::default()
        };
        let p = mesh_patch(&input, [0.0, 0.0, 1.0]).unwrap();
        assert!((area(&p) - 19.0).abs() < 1e-9, "{}", area(&p));
    }

    /// Interior points are mesh vertices with their own height; an outside one is dropped.
    #[test]
    fn points_lift_the_mesh_and_outside_points_drop() {
        let input = PatchInput {
            boundary: Some(square(0.0, 0.0, 4.0)),
            points: vec![[2.0, 2.0, 1.0], [9.0, 9.0, 0.0]],
            ..Default::default()
        };
        let p = mesh_patch(&input, [0.0, 0.0, 1.0]).unwrap();
        assert!(p.vertices.contains(&[2.0, 2.0, 1.0]));
        assert!(!p.vertices.contains(&[9.0, 9.0, 0.0]));
        assert_eq!(p.dropped, 1);
        // The peak is used by every triangle around it: 4 of them.
        let peak = p
            .vertices
            .iter()
            .position(|v| *v == [2.0, 2.0, 1.0])
            .unwrap() as u32;
        assert_eq!(p.triangles.iter().filter(|t| t.contains(&peak)).count(), 4);
    }

    /// An open curve inside is kept as mesh edges, even where Delaunay would not put them
    /// (it is split where it must be).
    #[test]
    fn an_inner_line_becomes_edges() {
        let input = PatchInput {
            boundary: Some(square(0.0, 0.0, 4.0)),
            lines: vec![(vec![[0.5, 0.2, 0.0], [3.5, 3.8, 0.0]], false)],
            // Two points close on either side of the line: their Delaunay edge crosses it.
            points: vec![[2.077, 1.936, 0.0], [1.923, 2.064, 0.0]],
            ..Default::default()
        };
        let p = mesh_patch(&input, [0.0, 0.0, 1.0]).unwrap();
        let idx = |q: P3| p.vertices.iter().position(|v| *v == q).unwrap() as u32;
        let (a, c) = (idx([0.5, 0.2, 0.0]), idx([3.5, 3.8, 0.0]));
        // Walk the split pieces from a to c along mesh edges collinear with the line.
        let edges: HashSet<[u32; 2]> = p
            .triangles
            .iter()
            .flat_map(|t| [[t[0], t[1]], [t[1], t[2]], [t[2], t[0]]])
            .map(|[x, y]| [x.min(y), x.max(y)])
            .collect();
        let on = |k: u32| {
            let q = p.vertices[k as usize];
            orient([0.5, 0.2], [3.5, 3.8], [q[0], q[1]]).abs() < 1e-9
        };
        let mut at = a;
        let mut seen = HashSet::new();
        while at != c {
            seen.insert(at);
            let next = (0..p.vertices.len() as u32)
                .find(|&k| !seen.contains(&k) && on(k) && edges.contains(&[at.min(k), at.max(k)]));
            at = next.expect("the line is made of mesh edges");
        }
        assert!(p.splits > 0, "the line had to be split");
        assert!((area(&p) - 16.0).abs() < 1e-9);
    }

    /// A straight run keeps only its ends; a quarter circle keeps more samples the smaller
    /// the angle, each turn since the last kept within it.
    #[test]
    fn thinning_keeps_turns() {
        let line: Vec<P3> = (0..10).map(|k| [k as f64, 0.0, 0.0]).collect();
        assert_eq!(thin_by_angle(&line, 1.0), vec![[0.0; 3], [9.0, 0.0, 0.0]]);
        let arc: Vec<P3> = (0..=90)
            .map(|k| {
                let t = (k as f64).to_radians();
                [t.dcos(), t.dsin(), 0.0]
            })
            .collect();
        let (coarse, fine) = (thin_by_angle(&arc, 10.0), thin_by_angle(&arc, 3.0));
        assert!(fine.len() > coarse.len(), "{} {}", fine.len(), coarse.len());
        assert!(coarse.len() >= 90 / 10, "{}", coarse.len());
    }

    /// Crossing curves and a hole outside are refused by name; without a boundary the
    /// convex hull is meshed.
    #[test]
    fn refusals_and_the_hull() {
        let input = PatchInput {
            boundary: Some(square(0.0, 0.0, 4.0)),
            lines: vec![(vec![[-1.0, 2.0, 0.0], [5.0, 2.0, 0.0]], false)],
            ..Default::default()
        };
        assert_eq!(mesh_patch(&input, [0.0, 0.0, 1.0]), Err(Refused::Crossing));
        let input = PatchInput {
            boundary: Some(square(0.0, 0.0, 4.0)),
            holes: vec![square(10.0, 10.0, 1.0)],
            ..Default::default()
        };
        assert_eq!(
            mesh_patch(&input, [0.0, 0.0, 1.0]),
            Err(Refused::HoleOutside)
        );
        let input = PatchInput {
            points: vec![
                [0.0, 0.0, 0.0],
                [2.0, 0.0, 0.0],
                [0.0, 2.0, 0.0],
                [0.5, 0.5, 0.0],
            ],
            ..Default::default()
        };
        let p = mesh_patch(&input, [0.0, 0.0, 1.0]).unwrap();
        assert!((area(&p) - 2.0).abs() < 1e-12);
        assert_eq!(p.triangles.len(), 3);
    }
}
