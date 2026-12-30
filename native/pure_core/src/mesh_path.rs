// SPDX-License-Identifier: GPL-3.0-or-later
//! PolylineOnMesh (#1648): the polyline between two points of a triangle mesh that follows
//! the mesh. The segment between consecutive picks is the intersection of the mesh with the
//! plane through both points that holds their averaged face normal, so every vertex of the
//! result lies on a mesh triangle (on an edge, or at a pick). Of the ways round a closed
//! slice the shorter is taken (OURS).
//!
//! Vertices at one place (an unwelded seam, as openNURBS stores a box) count as one, so a
//! slice crosses seams. Points that lie on one straight run are dropped, so a slice across a
//! flat region is one segment.
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};

pub type P3 = [f64; 3];
pub type Tri = [u32; 3];

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: P3, b: P3) -> P3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn scale(a: P3, s: f64) -> P3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
pub(crate) fn cross(a: P3, b: P3) -> P3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
pub(crate) fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub(crate) fn dist(a: P3, b: P3) -> f64 {
    let d = sub(a, b);
    dot(d, d).sqrt()
}

/// The point of triangle `abc` nearest `p` (Ericson, Real-Time Collision Detection 5.1.5).
pub fn closest_on_triangle(p: P3, a: P3, b: P3, c: P3) -> P3 {
    let (ab, ac, ap) = (sub(b, a), sub(c, a), sub(p, a));
    let (d1, d2) = (dot(ab, ap), dot(ac, ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }
    let bp = sub(p, b);
    let (d3, d4) = (dot(ab, bp), dot(ac, bp));
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        return add(a, scale(ab, d1 / (d1 - d3)));
    }
    let cp = sub(p, c);
    let (d5, d6) = (dot(ab, cp), dot(ac, cp));
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        return add(a, scale(ac, d2 / (d2 - d6)));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        return add(b, scale(sub(c, b), (d4 - d3) / ((d4 - d3) + (d5 - d6))));
    }
    let den = 1.0 / (va + vb + vc);
    add(a, add(scale(ab, vb * den), scale(ac, vc * den)))
}

/// The mesh point nearest a point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    pub point: P3,
    pub tri: usize,
    pub distance: f64,
}

fn corners(v: &[P3], t: &Tri) -> Option<[P3; 3]> {
    Some([
        *v.get(t[0] as usize)?,
        *v.get(t[1] as usize)?,
        *v.get(t[2] as usize)?,
    ])
}

/// The point of the mesh nearest `q` (the first triangle on a tie).
pub fn closest_point(v: &[P3], tris: &[Tri], q: P3) -> Option<Hit> {
    let mut best: Option<Hit> = None;
    for (k, t) in tris.iter().enumerate() {
        let Some([a, b, c]) = corners(v, t) else {
            continue;
        };
        let p = closest_on_triangle(q, a, b, c);
        let d = dist(p, q);
        if best.is_none_or(|h| d < h.distance) {
            best = Some(Hit {
                point: p,
                tri: k,
                distance: d,
            });
        }
    }
    best
}

fn unit_normal(t: [P3; 3]) -> Option<P3> {
    let n = cross(sub(t[1], t[0]), sub(t[2], t[0]));
    let l = dot(n, n).sqrt();
    (l > 0.0).then(|| scale(n, 1.0 / l))
}

/// Why no polyline was made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathRefused {
    /// A point is farther from the mesh than the tolerance.
    OffMesh,
    /// The step from one point to the next runs along the surface normal.
    AlongNormal,
    /// The slice of the mesh does not join the two points (they are on separate parts).
    NoPath,
}

/// Coordinates as a key: one place, one key (minus zero is zero).
pub(crate) fn key(p: P3) -> [u64; 3] {
    p.map(|x| if x == 0.0 { 0 } else { x.to_bits() })
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Node {
    Vertex(usize),
    Edge(usize, usize),
}

struct Item(f64, usize);
impl PartialEq for Item {
    fn eq(&self, o: &Self) -> bool {
        self.0.total_cmp(&o.0) == Ordering::Equal && self.1 == o.1
    }
}
impl Eq for Item {}
impl PartialOrd for Item {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Item {
    fn cmp(&self, o: &Self) -> Ordering {
        o.0.total_cmp(&self.0).then(o.1.cmp(&self.1))
    }
}

/// The polyline on the mesh from `a` to `b` (both within `tol` of it; each is moved onto
/// the mesh first). Its ends are the points on the mesh; its inner vertices are where the
/// slice crosses mesh edges, with straight runs merged.
pub fn polyline_on_mesh(
    v: &[P3],
    tris: &[Tri],
    a: P3,
    b: P3,
    tol: f64,
) -> Result<Vec<P3>, PathRefused> {
    let ha = closest_point(v, tris, a).ok_or(PathRefused::OffMesh)?;
    let hb = closest_point(v, tris, b).ok_or(PathRefused::OffMesh)?;
    if ha.distance > tol || hb.distance > tol {
        return Err(PathRefused::OffMesh);
    }
    let (a, b) = (ha.point, hb.point);
    if dist(a, b) <= tol {
        return Ok(vec![a]);
    }
    let normal = |h: Hit| corners(v, &tris[h.tri]).and_then(unit_normal);
    let (na, nb) = (
        normal(ha).ok_or(PathRefused::NoPath)?,
        normal(hb).ok_or(PathRefused::NoPath)?,
    );
    let mut n = add(na, nb);
    if dot(n, n).sqrt() < 1e-9 {
        n = na;
    }
    let ab = sub(b, a);
    let pn = cross(ab, n);
    let pl = dot(pn, pn).sqrt();
    if pl <= 1e-12 * dist(a, b) * dot(n, n).sqrt() {
        return Err(PathRefused::AlongNormal);
    }
    let pn = scale(pn, 1.0 / pl);
    // Welded vertex ids and signed distances to the plane.
    let mut welded: HashMap<[u64; 3], usize> = HashMap::new();
    let mut place: Vec<P3> = Vec::new();
    let wid: Vec<usize> = v
        .iter()
        .map(|p| {
            *welded.entry(key(*p)).or_insert_with(|| {
                place.push(*p);
                place.len() - 1
            })
        })
        .collect();
    let size = place
        .iter()
        .fold(0.0f64, |m, p| {
            m.max(p[0].abs()).max(p[1].abs()).max(p[2].abs())
        })
        .max(1.0);
    let eps = 1e-12 * size;
    let sd: Vec<f64> = place
        .iter()
        .map(|p| {
            let s = dot(pn, sub(*p, a));
            if s.abs() <= eps {
                0.0
            } else {
                s
            }
        })
        .collect();
    let mut nodes: Vec<(Node, P3)> = Vec::new();
    let mut index: HashMap<Node, usize> = HashMap::new();
    let mut node = |n: Node| -> usize {
        *index.entry(n).or_insert_with(|| {
            let p = match n {
                Node::Vertex(i) => place[i],
                Node::Edge(i, j) => {
                    let t = sd[i] / (sd[i] - sd[j]);
                    add(place[i], scale(sub(place[j], place[i]), t))
                }
            };
            nodes.push((n, p));
            nodes.len() - 1
        })
    };
    let mut links: Vec<[usize; 2]> = Vec::new();
    let mut tri_nodes: Vec<Vec<usize>> = vec![Vec::new(); tris.len()];
    for (k, t) in tris.iter().enumerate() {
        if t.iter().any(|&i| i as usize >= v.len()) {
            continue;
        }
        let w = t.map(|i| wid[i as usize]);
        if w[0] == w[1] || w[1] == w[2] || w[0] == w[2] {
            continue;
        }
        if w.iter().all(|&i| sd[i] == 0.0) {
            continue;
        }
        let mut here: Vec<usize> = Vec::new();
        for e in 0..3 {
            let (i, j) = (w[e], w[(e + 1) % 3]);
            if sd[i] == 0.0 {
                here.push(node(Node::Vertex(i)));
            } else if sd[j] != 0.0 && (sd[i] > 0.0) != (sd[j] > 0.0) {
                here.push(node(Node::Edge(i.min(j), i.max(j))));
            }
        }
        here.sort_unstable();
        here.dedup();
        if here.len() == 2 {
            links.push([here[0], here[1]]);
        }
        tri_nodes[k] = here;
    }
    // The picks join the slice in every triangle they lie in.
    let near = |p: P3| -> Vec<usize> {
        tris.iter()
            .enumerate()
            .filter(|(_, t)| {
                corners(v, t)
                    .is_some_and(|[x, y, z]| dist(closest_on_triangle(p, x, y, z), p) <= tol)
            })
            .map(|(k, _)| k)
            .collect()
    };
    let (ta, tb) = (near(a), near(b));
    if ta.iter().any(|k| tb.contains(k)) {
        return Ok(vec![a, b]);
    }
    let start = nodes.len();
    let end = start + 1;
    let mut adj: Vec<Vec<(usize, f64)>> = vec![Vec::new(); nodes.len() + 2];
    let pos = |i: usize| -> P3 {
        if i == start {
            a
        } else if i == end {
            b
        } else {
            nodes[i].1
        }
    };
    let link = |adj: &mut Vec<Vec<(usize, f64)>>, i: usize, j: usize| {
        let w = dist(pos(i), pos(j));
        adj[i].push((j, w));
        adj[j].push((i, w));
    };
    for [i, j] in &links {
        link(&mut adj, *i, *j);
    }
    for (pick, ts) in [(start, &ta), (end, &tb)] {
        for &k in ts {
            for &m in &tri_nodes[k] {
                link(&mut adj, pick, m);
            }
        }
    }
    let mut best = vec![f64::INFINITY; adj.len()];
    let mut from = vec![usize::MAX; adj.len()];
    let mut heap = BinaryHeap::new();
    best[start] = 0.0;
    heap.push(Item(0.0, start));
    while let Some(Item(d, i)) = heap.pop() {
        if d > best[i] {
            continue;
        }
        if i == end {
            break;
        }
        for &(j, w) in &adj[i] {
            if d + w < best[j] {
                best[j] = d + w;
                from[j] = i;
                heap.push(Item(d + w, j));
            }
        }
    }
    if !best[end].is_finite() {
        return Err(PathRefused::NoPath);
    }
    let mut path = vec![b];
    let mut i = end;
    while i != start {
        i = from[i];
        path.push(pos(i));
    }
    path.reverse();
    Ok(straighten(&path, eps))
}

/// Drops repeated points and points on the straight run between their neighbours.
fn straighten(path: &[P3], eps: f64) -> Vec<P3> {
    let mut out: Vec<P3> = Vec::new();
    for &p in path {
        if out.last().is_some_and(|q| dist(*q, p) <= eps) {
            continue;
        }
        if out.len() >= 2 {
            let (o, m) = (out[out.len() - 2], out[out.len() - 1]);
            let (d, e) = (sub(p, o), sub(m, o));
            let l = dot(d, d).sqrt();
            let off = dot(cross(d, e), cross(d, e)).sqrt() / l;
            let along = dot(d, e) / l;
            if off <= eps && along > 0.0 && along < l {
                out.pop();
            }
        }
        out.push(p);
    }
    out
}
