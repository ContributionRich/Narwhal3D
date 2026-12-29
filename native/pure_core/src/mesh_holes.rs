// SPDX-License-Identifier: GPL-3.0-or-later
//! The holes of a triangle mesh and triangles that fill them (FillMeshHoles, #1225).
//!
//! A naked edge belongs to one face. Corners at equal coordinates are one corner, so split
//! vertices leave no hole. The naked edges are walked from face to face around each corner,
//! and a border that comes back to a corner is cut there, so holes that only touch at a
//! corner stay apart. A hole of `n` edges gets `n - 2`
//! triangles on its own corners: those of least total area, which in a flat hole are the
//! ones that stay inside it. A border whose triangles would lie on or pass through other
//! faces (the outline of a flat sheet) is left open.
use std::collections::{HashMap, HashSet};

type V3 = [f64; 3];

/// The longest border that is filled: the work grows with its third power.
pub const MAX_EDGES: usize = 1000;

/// A flat triangle or a blocked one, in the cost of a filling.
const FLAT: u64 = 1;
const BLOCKED: u64 = 1 << 32;

/// Why a border stays open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Open {
    /// Its triangles would overlap or cross faces of the mesh.
    Overlap,
    /// More than [`MAX_EDGES`] edges.
    TooLong,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filling {
    /// The new triangles, as indices of the given vertices, facing as their neighbours do.
    pub faces: Vec<[u32; 3]>,
    /// How many holes they fill.
    pub filled: usize,
    /// The borders left open.
    pub open: Vec<Open>,
}

/// Faces beside a border disagree about which side is out, or more than two share an edge
/// there, so the border cannot be followed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unclear;

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn length(a: V3) -> f64 {
    dot(a, a).sqrt()
}

/// Twice the area, and whether the triangle is flat: its height is lost in the rounding of
/// single precision vertices.
fn double_area(t: [V3; 3]) -> (f64, bool) {
    let longest = (0..3)
        .map(|k| length(sub(t[(k + 1) % 3], t[k])))
        .fold(0.0, f64::max);
    let twice = length(cross(sub(t[1], t[0]), sub(t[2], t[0])));
    (twice, twice <= 1e-6 * longest * longest)
}

/// How far one triangle must move along `axis` to leave the other; not positive when apart.
fn reach(a: &[V3; 3], b: &[V3; 3], axis: V3) -> f64 {
    let span = |t: &[V3; 3]| {
        let d = t.map(|p| dot(sub(p, a[0]), axis));
        (d[0].min(d[1]).min(d[2]), d[0].max(d[1]).max(d[2]))
    };
    let ((a0, a1), (b0, b1)) = (span(a), span(b));
    (a1 - b0).min(b1 - a0)
}

/// Whether two triangles that are not flat share more than corners and edges: they cross,
/// or lie on each other in one plane. By separating axes, with `eps` as the least depth.
fn overlap(a: &[V3; 3], b: &[V3; 3], eps: f64) -> bool {
    if (0..3).any(|k| {
        let mut axis = [0.0; 3];
        axis[k] = 1.0;
        reach(a, b, axis) < -eps
    }) {
        return false;
    }
    let edges = |t: &[V3; 3]| [sub(t[1], t[0]), sub(t[2], t[1]), sub(t[0], t[2])];
    let unit = |v: V3| {
        let l = length(v);
        v.map(|x| x / l)
    };
    let (ea, eb) = (edges(a), edges(b));
    let (na, nb) = (unit(cross(ea[0], ea[1])), unit(cross(eb[0], eb[1])));
    // The heights of `t` over the plane through `p`: (none above, none below).
    let sides = |t: &[V3; 3], p: V3, n: V3| {
        let h = t.map(|q| dot(sub(q, p), n));
        (h.iter().all(|h| *h <= eps), h.iter().all(|h| *h >= -eps))
    };
    let (over, under) = (sides(b, a[0], na), sides(a, b[0], nb));
    if over == (true, true) {
        return ea
            .iter()
            .chain(&eb)
            .all(|e| reach(a, b, unit(cross(na, *e))) > eps);
    }
    if over.0 || over.1 || under.0 || under.1 {
        return false;
    }
    ea.iter().all(|x| {
        eb.iter().all(|y| {
            let axis = cross(*x, *y);
            length(axis) <= 1e-9 * length(*x) * length(*y) || reach(a, b, unit(axis)) > eps
        })
    })
}

/// The mesh by its places: equal coordinates have one number.
struct Mesh {
    /// The triangles with three different places.
    faces: Vec<[u32; 3]>,
    /// The face with this edge in this direction, and the corner after it.
    after: HashMap<(u32, u32), u32>,
    /// Faces per edge, the lower place first.
    count: HashMap<(u32, u32), u32>,
}

fn key(a: u32, b: u32) -> (u32, u32) {
    (a.min(b), a.max(b))
}

impl Mesh {
    fn new(place: &[u32], triangles: &[[u32; 3]]) -> Self {
        let mut m = Mesh {
            faces: Vec::with_capacity(triangles.len()),
            after: HashMap::new(),
            count: HashMap::new(),
        };
        for t in triangles {
            let f = t.map(|v| place[v as usize]);
            if f[0] == f[1] || f[1] == f[2] || f[2] == f[0] {
                continue;
            }
            for k in 0..3 {
                let (a, b, c) = (f[k], f[(k + 1) % 3], f[(k + 2) % 3]);
                m.after.insert((a, b), c);
                *m.count.entry(key(a, b)).or_default() += 1;
            }
            m.faces.push(f);
        }
        m
    }

    fn naked(&self, a: u32, b: u32) -> bool {
        self.count.get(&key(a, b)) == Some(&1)
    }

    /// The naked edge that follows `a -> b`: around `b` from face to face.
    fn next(&self, a: u32, b: u32) -> Result<(u32, u32), Unclear> {
        let mut c = *self.after.get(&(a, b)).ok_or(Unclear)?;
        for _ in 0..=self.faces.len() {
            if self.naked(b, c) {
                return Ok((b, c));
            }
            if self.count.get(&key(b, c)) != Some(&2) {
                return Err(Unclear);
            }
            c = *self.after.get(&(c, b)).ok_or(Unclear)?;
        }
        Err(Unclear)
    }

    /// The borders as places, in the direction of the faces beside them, each passing a
    /// corner once.
    fn borders(&self) -> Result<Vec<Vec<u32>>, Unclear> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        // In face order, so the result does not depend on the hash order.
        for f in &self.faces {
            for k in 0..3 {
                let start = (f[k], f[(k + 1) % 3]);
                if !self.naked(start.0, start.1) || seen.contains(&start) {
                    continue;
                }
                let (mut path, mut at) = (vec![start.0], start);
                let mut step = HashMap::from([(start.0, 0)]);
                while seen.insert(at) {
                    // Back at a corner of the path: that much is a border of its own.
                    if let Some(&k) = step.get(&at.1) {
                        let border = path.split_off(k);
                        step.retain(|_, at| *at < k);
                        out.push(border);
                    }
                    step.insert(at.1, path.len());
                    path.push(at.1);
                    at = self.next(at.0, at.1)?;
                }
                if at != start || path != [start.0] {
                    return Err(Unclear);
                }
            }
        }
        Ok(out)
    }
}

/// The triangles of least area on the closed polygon `ring`, none with a new edge where the
/// mesh has one already. Flat triangles only where nothing else is possible. `None`: every
/// filling needs a blocked edge.
fn least_area(ring: &[u32], at: &[V3], mesh: &Mesh) -> Option<Vec<[u32; 3]>> {
    let n = ring.len();
    let inner = |i: usize, j: usize| j - i > 1 && !(i == 0 && j == n - 1);
    let blocked =
        |i: usize, j: usize| inner(i, j) && mesh.count.contains_key(&key(ring[i], ring[j]));
    let mut best = vec![(0u64, 0.0f64, 0usize); n * n];
    for gap in 2..n {
        for i in 0..n - gap {
            let j = i + gap;
            let stop = if blocked(i, j) { BLOCKED } else { 0 };
            let mut found = (u64::MAX, f64::INFINITY, 0);
            for k in i + 1..j {
                let (l, r) = (best[i * n + k], best[k * n + j]);
                let (area, flat) = double_area([i, k, j].map(|v| at[ring[v] as usize]));
                let bad = l.0 + r.0 + stop + if flat { FLAT } else { 0 };
                let area = l.1 + r.1 + area;
                if (bad, area) < (found.0, found.1) {
                    found = (bad, area, k);
                }
            }
            best[i * n + j] = found;
        }
    }
    if best[n - 1].0 >= BLOCKED {
        return None;
    }
    let (mut out, mut todo) = (Vec::with_capacity(n - 2), vec![(0, n - 1)]);
    while let Some((i, j)) = todo.pop() {
        if j - i > 1 {
            let k = best[i * n + j].2;
            out.push([ring[i], ring[k], ring[j]]);
            todo.extend([(k, j), (i, k)]);
        }
    }
    Some(out)
}

/// Fills every hole of the mesh. The given faces stay as they are; an index outside
/// `vertices` is [`Unclear`].
pub fn fill_holes(vertices: &[V3], triangles: &[[u32; 3]]) -> Result<Filling, Unclear> {
    let (_, mesh) = prepared(vertices, triangles)?;
    let mut out = Filling::default();
    for border in mesh.borders()? {
        match fill_border(border, vertices, &mesh, &out.faces) {
            Ok(new) => {
                out.faces.extend(new);
                out.filled += 1;
            }
            Err(why) => out.open.push(why),
        }
    }
    Ok(out)
}

/// The triangles that fill one hole, or why the hole stays open.
pub type Filled = Result<Vec<[u32; 3]>, Open>;

/// FillMeshHole: fills only the hole whose border has the edge from vertex `edge[0]` to
/// `edge[1]` (either way round; vertices at equal coordinates are one corner). `Ok(None)`:
/// that edge is not on a hole's border.
pub fn fill_hole(
    vertices: &[V3],
    triangles: &[[u32; 3]],
    edge: [u32; 2],
) -> Result<Option<Filled>, Unclear> {
    let (place, mesh) = prepared(vertices, triangles)?;
    let Some(e) = edge
        .iter()
        .map(|&v| place.get(v as usize).copied())
        .collect::<Option<Vec<u32>>>()
    else {
        return Err(Unclear);
    };
    let on = |b: &[u32]| {
        (0..b.len()).any(|k| {
            let (p, q) = (b[k], b[(k + 1) % b.len()]);
            (p, q) == (e[0], e[1]) || (p, q) == (e[1], e[0])
        })
    };
    let Some(border) = mesh.borders()?.into_iter().find(|b| on(b)) else {
        return Ok(None);
    };
    Ok(Some(fill_border(border, vertices, &mesh, &[])))
}

/// Each vertex as the first vertex at its place, and the mesh on those places.
fn prepared(vertices: &[V3], triangles: &[[u32; 3]]) -> Result<(Vec<u32>, Mesh), Unclear> {
    if triangles
        .iter()
        .flatten()
        .any(|&v| v as usize >= vertices.len())
    {
        return Err(Unclear);
    }
    let mut first: HashMap<[u64; 3], u32> = HashMap::new();
    // `+ 0.0`: minus zero is the same place as zero.
    let place: Vec<u32> = (0u32..)
        .zip(vertices)
        .map(|(i, p)| *first.entry(p.map(|x| (x + 0.0).to_bits())).or_insert(i))
        .collect();
    let mesh = Mesh::new(&place, triangles);
    Ok((place, mesh))
}

/// The new faces of one border, or why it stays open. `added`: faces already made for
/// other borders, which the new ones must not overlap either.
fn fill_border(
    mut border: Vec<u32>,
    vertices: &[V3],
    mesh: &Mesh,
    added: &[[u32; 3]],
) -> Result<Vec<[u32; 3]>, Open> {
    if border.len() > MAX_EDGES {
        return Err(Open::TooLong);
    }
    let corners = |f: &[u32; 3]| f.map(|v| vertices[v as usize]);
    // The new faces run along the border the other way.
    border.reverse();
    let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
    for p in border.iter().map(|&v| vertices[v as usize]) {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    let far = lo.iter().chain(&hi).fold(0.0f64, |m, x| m.max(x.abs()));
    // Single precision vertices are off by up to 6e-8 of their coordinates.
    let eps = (1e-6 * length(sub(hi, lo))).max(2.5e-7 * far);
    let near = |t: &[V3; 3]| {
        (0..3)
            .all(|k| t.iter().any(|p| p[k] >= lo[k] - eps) && t.iter().any(|p| p[k] <= hi[k] + eps))
    };
    least_area(&border, vertices, mesh)
        .filter(|new| {
            let solid = |t: &[V3; 3]| !double_area(*t).1;
            let fresh: Vec<_> = new.iter().map(corners).filter(solid).collect();
            let old = mesh.faces.iter().chain(added).map(corners);
            !old.filter(|t| near(t) && solid(t))
                .any(|t| fresh.iter().any(|f| overlap(f, &t, eps)))
                && !(1..fresh.len()).any(|i| {
                    fresh[..i]
                        .iter()
                        .any(|other| overlap(&fresh[i], other, eps))
                })
        })
        .ok_or(Open::Overlap)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CUBE: [V3; 8] = [
        [0., 0., 0.],
        [2., 0., 0.],
        [2., 2., 0.],
        [0., 2., 0.],
        [0., 0., 2.],
        [2., 0., 2.],
        [2., 2., 2.],
        [0., 2., 2.],
    ];
    /// The cube's sides, outward: bottom, top, front, right, back, left.
    const SIDES: [[u32; 4]; 6] = [
        [0, 3, 2, 1],
        [4, 5, 6, 7],
        [0, 1, 5, 4],
        [1, 2, 6, 5],
        [2, 3, 7, 6],
        [3, 0, 4, 7],
    ];

    fn cut(quads: &[[u32; 4]]) -> Vec<[u32; 3]> {
        quads
            .iter()
            .flat_map(|q| [[q[0], q[1], q[2]], [q[0], q[2], q[3]]])
            .collect()
    }

    /// Edges without a partner running the other way, by coordinates.
    fn loose(vertices: &[V3], faces: &[[u32; 3]]) -> usize {
        let at = |v: u32| vertices[v as usize].map(f64::to_bits);
        let mut open: HashMap<_, i32> = HashMap::new();
        for f in faces {
            for k in 0..3 {
                *open.entry((at(f[k]), at(f[(k + 1) % 3]))).or_default() += 1;
            }
        }
        open.iter()
            .filter(|((a, b), n)| **n != 1 || open.get(&(*b, *a)) != Some(&1))
            .count()
    }

    fn area(vertices: &[V3], faces: &[[u32; 3]]) -> f64 {
        faces
            .iter()
            .map(|f| double_area(f.map(|v| vertices[v as usize])).0 / 2.0)
            .sum()
    }

    /// A flat sheet of unit cells with those in `gone` left out.
    fn sheet(nx: u32, ny: u32, gone: &[(u32, u32)]) -> (Vec<V3>, Vec<[u32; 3]>) {
        let v = (0..=ny)
            .flat_map(|j| (0..=nx).map(move |i| [f64::from(i), f64::from(j), 0.0]))
            .collect();
        let at = |i, j| j * (nx + 1) + i;
        let cells = (0..ny).flat_map(|j| (0..nx).map(move |i| (i, j)));
        let quads: Vec<_> = cells
            .filter(|c| !gone.contains(c))
            .map(|(i, j)| [at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1)])
            .collect();
        (v, cut(&quads))
    }

    #[test]
    fn a_cube_missing_any_side_becomes_closed() {
        for gone in 0..6 {
            let mut sides = SIDES.to_vec();
            sides.remove(gone);
            let mut faces = cut(&sides);
            let f = fill_holes(&CUBE, &faces).unwrap();
            assert_eq!((f.faces.len(), f.filled), (2, 1), "side {gone}");
            assert!(f.open.is_empty());
            assert_eq!(area(&CUBE, &f.faces), 4.0);
            faces.extend(&f.faces);
            assert_eq!(loose(&CUBE, &faces), 0, "side {gone}");
        }
        let whole = fill_holes(&CUBE, &cut(&SIDES)).unwrap();
        assert_eq!(whole, Filling::default());
    }

    #[test]
    fn both_ends_of_a_tube_and_split_vertices() {
        // Every side with its own four vertices.
        let v: Vec<V3> = SIDES[2..]
            .iter()
            .flatten()
            .map(|&k| CUBE[k as usize])
            .collect();
        let quads: Vec<[u32; 4]> = (0..4).map(|q| [0, 1, 2, 3].map(|k| 4 * q + k)).collect();
        let mut faces = cut(&quads);
        let f = fill_holes(&v, &faces).unwrap();
        assert_eq!((f.faces.len(), f.filled, f.open.len()), (4, 2, 0));
        faces.extend(&f.faces);
        assert_eq!(loose(&v, &faces), 0);
        // Minus zero is zero.
        let v: Vec<V3> = v
            .iter()
            .enumerate()
            .map(|(k, p)| p.map(|x| if x == 0.0 && k % 2 == 0 { -0.0 } else { x }))
            .collect();
        assert_eq!(fill_holes(&v, &cut(&quads)).unwrap().filled, 2);
    }

    /// FillMeshHole fills the one hole the edge is on and no other; an inner edge is on no
    /// hole; split vertices are one corner.
    #[test]
    fn one_hole_of_a_tube_by_one_of_its_edges() {
        let faces = cut(&SIDES[2..]);
        for edge in [[0, 1], [1, 0]] {
            let new = fill_hole(&CUBE, &faces, edge).unwrap().unwrap().unwrap();
            assert_eq!(new.len(), 2);
            assert!(
                new.iter().flatten().all(|v| CUBE[*v as usize][2] == 0.0),
                "{new:?}"
            );
            let mut closed = faces.clone();
            closed.extend(&new);
            // The other end is still open: its four edges.
            assert_eq!(loose(&CUBE, &closed), 4);
        }
        let top = fill_hole(&CUBE, &faces, [5, 6]).unwrap().unwrap().unwrap();
        assert!(top.iter().flatten().all(|v| CUBE[*v as usize][2] == 2.0));
        assert_eq!(fill_hole(&CUBE, &faces, [1, 5]).unwrap(), None);
        assert_eq!(fill_hole(&CUBE, &faces, [0, 2]).unwrap(), None);
        assert_eq!(fill_hole(&CUBE, &faces, [0, 99]), Err(Unclear));
        // Every side with its own vertices: vertex 1 is the second corner of the front.
        let v: Vec<V3> = SIDES[2..]
            .iter()
            .flatten()
            .map(|&k| CUBE[k as usize])
            .collect();
        let quads: Vec<[u32; 4]> = (0..4).map(|q| [0, 1, 2, 3].map(|k| 4 * q + k)).collect();
        let new = fill_hole(&v, &cut(&quads), [0, 1])
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(new.len(), 2);
    }

    /// A concave hole in a flat sheet is filled inside its border only, without flat
    /// triangles although three of its corners are in a line. The outline stays open.
    #[test]
    fn a_concave_hole_in_a_sheet_is_filled_and_the_outline_is_not() {
        let gone = [(1, 1), (2, 1), (3, 1), (1, 2), (1, 3)];
        let (v, faces) = sheet(6, 5, &gone);
        let f = fill_holes(&v, &faces).unwrap();
        assert_eq!((f.filled, f.open), (1, vec![Open::Overlap]));
        assert_eq!(f.faces.len(), 12 - 2);
        assert_eq!(area(&v, &f.faces), gone.len() as f64);
        for t in &f.faces {
            let t = t.map(|k| v[k as usize]);
            assert!(!double_area(t).1, "flat: {t:?}");
            let c = [0, 1].map(|k| ((t[0][k] + t[1][k] + t[2][k]) / 3.0) as u32);
            assert!(gone.contains(&(c[0], c[1])), "outside: {t:?}");
            assert!(cross(sub(t[1], t[0]), sub(t[2], t[0]))[2] > 0.0);
        }
    }

    #[test]
    fn holes_that_touch_at_a_corner_stay_two() {
        let (v, faces) = sheet(4, 4, &[(1, 1), (2, 2)]);
        let f = fill_holes(&v, &faces).unwrap();
        assert_eq!((f.faces.len(), f.filled, f.open.len()), (4, 2, 1));
        assert_eq!(area(&v, &f.faces), 2.0);
    }

    #[test]
    fn a_hole_with_something_in_it_stays_open() {
        let (mut v, mut faces) = sheet(3, 3, &[(1, 1)]);
        v.extend([[1.4, 1.4, -1.0], [1.6, 1.4, -1.0], [1.5, 1.5, 1.0]]);
        faces.push([16, 17, 18]);
        let f = fill_holes(&v, &faces).unwrap();
        assert_eq!((f.filled, f.open.len()), (0, 3));
        // The same below the sheet is not in the way.
        v[18][2] = -0.5;
        assert_eq!(fill_holes(&v, &faces).unwrap().filled, 1);
    }

    /// Each cuts the plane of the other; only one of the two pairs meets.
    #[test]
    fn triangles_beside_each_other_do_not_overlap() {
        let a = [[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0]];
        let upright = |x: f64| [[x, x, -1.0], [x, x, 1.0], [x + 0.7, x + 0.7, 0.0]];
        for (x, hit) in [(1.1, false), (0.9, true)] {
            assert_eq!(overlap(&a, &upright(x), 1e-6), hit, "{x}");
            assert_eq!(overlap(&upright(x), &a, 1e-6), hit, "{x}");
        }
    }

    /// A flap on one diagonal of the hole: the new edge takes the other.
    #[test]
    fn a_new_edge_never_doubles_one_of_the_mesh() {
        for (a, b) in [(5, 10), (6, 9)] {
            let (mut v, mut faces) = sheet(3, 3, &[(1, 1)]);
            v.push([1.5, 1.5, 3.0]);
            faces.push([a, b, 16]);
            let f = fill_holes(&v, &faces).unwrap();
            assert_eq!(f.filled, 1);
            let has = |t: &[u32; 3], k: u32| t.contains(&k);
            assert!(!f.faces.iter().any(|t| has(t, a) && has(t, b)), "{f:?}");
        }
    }

    /// A bent border: the rim of a cube without two sides that meet.
    #[test]
    fn a_bent_hole_closes_too() {
        let mut faces = cut(&SIDES[..4]);
        let f = fill_holes(&CUBE, &faces).unwrap();
        assert_eq!((f.faces.len(), f.filled), (4, 1));
        faces.extend(&f.faces);
        assert_eq!(loose(&CUBE, &faces), 0);
    }

    #[test]
    fn faces_that_disagree_and_bad_indices_are_refused() {
        let mut sides = SIDES[1..].to_vec();
        sides[1].reverse();
        assert_eq!(fill_holes(&CUBE, &cut(&sides)), Err(Unclear));
        assert_eq!(fill_holes(&CUBE, &[[0, 1, 8]]), Err(Unclear));
        // Three faces on one edge that ends at the border.
        let mut faces = cut(&SIDES[1..]);
        faces.push([4, 0, 6]);
        assert_eq!(fill_holes(&CUBE, &faces), Err(Unclear));
    }

    /// A closed body on an edge that ends at the hole: four faces share it, and which of
    /// them comes first must not decide.
    #[test]
    fn an_edge_of_more_than_two_faces_is_refused_in_any_order() {
        let (mut v, faces) = sheet(3, 3, &[(1, 1)]);
        v.extend([[0.6, 0.5, -1.0], [1.4, 0.5, -1.0]]);
        let body = [[1, 5, 16], [5, 1, 17], [16, 5, 17], [1, 16, 17]];
        assert_eq!(loose(&v, &body), 0);
        for parts in [[&body[..], &faces[..]], [&faces[..], &body[..]]] {
            assert_eq!(fill_holes(&v, &parts.concat()), Err(Unclear));
        }
        assert_eq!(fill_holes(&v, &faces).unwrap().filled, 1);
    }

    #[test]
    fn a_border_over_the_limit_is_left_open() {
        for (n, filled) in [(40, 1), (MAX_EDGES as u32 + 1, 0)] {
            // A cone without its base, `n` sides.
            let mut v = vec![[0.0, 0.0, 5.0]];
            v.extend((0..n).map(|k| {
                let t = f64::from(k) / f64::from(n) * 4.0;
                let s = t.fract();
                [
                    [1.0 - s, s, 0.0],
                    [-s, 1.0 - s, 0.0],
                    [s - 1.0, -s, 0.0],
                    [s, s - 1.0, 0.0],
                ][t as usize]
            }));
            let faces: Vec<_> = (0..n).map(|k| [0, k + 1, (k + 1) % n + 1]).collect();
            let f = fill_holes(&v, &faces).unwrap();
            assert_eq!(f.filled, filled);
            assert_eq!(f.faces.len(), filled * (n as usize - 2));
            assert_eq!(f.open, vec![Open::TooLong; 1 - filled]);
        }
    }
}
