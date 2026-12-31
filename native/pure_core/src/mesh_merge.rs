// SPDX-License-Identifier: GPL-3.0-or-later
//! MergeFaces (#1790): each connected set of coplanar mesh faces becomes fewer faces that
//! cover the same region.
//!
//! Faces belong together when they share an edge that no third face uses, run the same way
//! round and lie in one plane to the rounding of the coordinates; a mesh that is only nearly
//! flat is left alone. Vertices are compared by position, so unwelded seams join too. A
//! vertex goes only when it lies inside a region, or on a straight side of every face around
//! it, so the mesh keeps its shape, its area and its outline and no slit opens. No vertex is
//! moved or added.
//!
//! A region is cut into triangles between its remaining corners, and pairs of them become
//! convex quads. Each result is CHECKED: the new faces must have the region's area and be
//! fewer than before, else the region stays as it was.
use crate::mesh_edit::{corners, Face, P3};
use std::collections::HashMap;

/// Rounding allowed per unit of coordinate size.
const ROUND: f64 = 16.0 * f64::EPSILON;

/// What [`merge`] did.
#[derive(Clone, Debug, PartialEq)]
pub struct Merged {
    pub faces: Vec<Face>,
    /// Faces that went into a region, and the faces those became.
    pub before: usize,
    pub after: usize,
    pub regions: usize,
}

type P2 = [f64; 2];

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
fn len(a: P3) -> f64 {
    dot(a, a).sqrt()
}
fn key(p: P3) -> [u64; 3] {
    p.map(|x| (x + 0.0).to_bits())
}
/// Twice the area of a b c, above 0 when it runs counter-clockwise.
fn turn(a: P2, b: P2, c: P2) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}
fn dist2(a: P2, b: P2) -> f64 {
    let (x, y) = (a[0] - b[0], a[1] - b[1]);
    x * x + y * y
}
/// The distance of `q` from the segment a b.
fn off(q: P2, a: P2, b: P2) -> f64 {
    let l = dist2(a, b);
    let t = if l > 0.0 {
        (((q[0] - a[0]) * (b[0] - a[0]) + (q[1] - a[1]) * (b[1] - a[1])) / l).clamp(0.0, 1.0)
    } else {
        0.0
    };
    dist2(q, [a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1])]).sqrt()
}

/// The vector of twice the area of a face or loop.
fn double_area(p: &[P3]) -> P3 {
    let mut n = [0.0; 3];
    for i in 1..p.len().saturating_sub(1) {
        let c = cross(sub(p[i], p[0]), sub(p[i + 1], p[0]));
        for k in 0..3 {
            n[k] += c[k];
        }
    }
    n
}

/// A plane through `o` with the unit normal `n`, known to `slack` per unit of distance.
struct Plane {
    o: P3,
    n: P3,
    slack: f64,
}

impl Plane {
    fn of(p: &[P3], round: f64) -> Option<Self> {
        let n = double_area(p);
        let size = len(n);
        let long = (0..p.len())
            .flat_map(|i| (0..i).map(move |j| (i, j)))
            .map(|(i, j)| len(sub(p[i], p[j])))
            .fold(0.0, f64::max);
        // The height over the longest side: how well the face fixes its plane.
        let height = size / long;
        (long > 0.0 && height > 4.0 * round).then(|| Self {
            o: p[0],
            n: n.map(|x| x / size),
            slack: round / height,
        })
    }
    fn has(&self, q: P3, round: f64) -> bool {
        let d = sub(q, self.o);
        dot(d, self.n).abs() <= round + self.slack * len(d)
    }
}

/// A region of coplanar faces: its loops of positions, the region on their left.
struct Region {
    faces: Vec<usize>,
    loops: Vec<Vec<usize>>,
    flat: Flat,
}

/// The plane's coordinates without the one it varies in least, counter-clockwise.
#[derive(Clone, Copy)]
struct Flat {
    u: usize,
    v: usize,
}

impl Flat {
    fn of(n: P3) -> Self {
        let k = (0..3)
            .max_by(|a, b| n[*a].abs().total_cmp(&n[*b].abs()))
            .unwrap_or(2);
        let (u, v) = ((k + 1) % 3, (k + 2) % 3);
        if n[k] < 0.0 {
            Self { u: v, v: u }
        } else {
            Self { u, v }
        }
    }
    fn at(self, p: P3) -> P2 {
        [p[self.u], p[self.v]]
    }
}

/// Merges the coplanar faces among `picked` (all of them when None). None when nothing
/// merges or the mesh is not valid.
pub fn merge(v: &[P3], faces: &[Face], picked: Option<&[usize]>) -> Option<Merged> {
    if v.iter().flatten().any(|x| !x.is_finite())
        || faces.iter().flatten().any(|i| *i as usize >= v.len())
    {
        return None;
    }
    let round = ROUND * v.iter().flatten().fold(0.0f64, |m, x| m.max(x.abs()));
    // Positions, each named by the first vertex there.
    let mut first: HashMap<[u64; 3], usize> = HashMap::new();
    let place: Vec<usize> = (v.iter().enumerate())
        .map(|(i, p)| *first.entry(key(*p)).or_insert(i))
        .collect();
    let rings: Vec<Vec<usize>> = (faces.iter())
        .map(|f| corners(f).iter().map(|&i| place[i as usize]).collect())
        .collect();
    let mut of_edge: HashMap<[usize; 2], Vec<(usize, bool)>> = HashMap::new();
    let mut around: HashMap<usize, Vec<usize>> = HashMap::new();
    for (k, r) in rings.iter().enumerate() {
        for i in 0..r.len() {
            let (a, b) = (r[i], r[(i + 1) % r.len()]);
            of_edge
                .entry([a.min(b), a.max(b)])
                .or_default()
                .push((k, a < b));
            around.entry(a).or_default().push(k);
        }
    }
    let mut free = vec![picked.is_none(); faces.len()];
    for &k in picked.unwrap_or(&[]) {
        *free.get_mut(k)? = true;
    }
    let mut regions = grow(v, &rings, &of_edge, free, round);
    // A region that does not get simpler leaves, and the others are laid out without it.
    loop {
        let gone = droppable(v, &around, &regions, round);
        let made: Vec<Option<Vec<Face>>> = (regions.iter())
            .map(|r| {
                let new = cover(v, r, &gone, round)?;
                (new.len() < r.faces.len()).then(|| own_corners(&new, r, faces, &place))
            })
            .collect();
        if made.iter().all(|m| m.is_some()) {
            return assemble(faces, &regions, made);
        }
        let mut keep = made.iter().map(|m| m.is_some());
        regions.retain(|_| keep.next() == Some(true));
    }
}

/// The new faces of each region in the place of its first face.
fn assemble(faces: &[Face], regions: &[Region], made: Vec<Option<Vec<Face>>>) -> Option<Merged> {
    if regions.is_empty() {
        return None;
    }
    let mut out = Merged {
        faces: Vec::new(),
        before: 0,
        after: 0,
        regions: regions.len(),
    };
    let mut new: Vec<Option<Vec<Face>>> = faces.iter().map(|f| Some(vec![*f])).collect();
    for (r, m) in regions.iter().zip(made) {
        for &k in &r.faces {
            new[k] = None;
        }
        out.before += r.faces.len();
        out.after += m.as_ref().map_or(0, |m| m.len());
        new[r.faces[0]] = m;
    }
    out.faces = new.into_iter().flatten().flatten().collect();
    Some(out)
}

/// Positions as the vertices the region's own faces have there.
fn own_corners(new: &[Vec<usize>], r: &Region, faces: &[Face], place: &[usize]) -> Vec<Face> {
    let mut own: HashMap<usize, u32> = HashMap::new();
    for &k in &r.faces {
        for &i in corners(&faces[k]) {
            own.entry(place[i as usize]).or_insert(i);
        }
    }
    (new.iter())
        .map(|f| {
            let at = |i: usize| own[&f[i.min(f.len() - 1)]];
            [at(0), at(1), at(2), at(3)]
        })
        .collect()
}

/// The regions of two or more faces, from the largest face on.
fn grow(
    v: &[P3],
    rings: &[Vec<usize>],
    of_edge: &HashMap<[usize; 2], Vec<(usize, bool)>>,
    mut free: Vec<bool>,
    round: f64,
) -> Vec<Region> {
    let points = |k: usize| rings[k].iter().map(|&i| v[i]).collect::<Vec<P3>>();
    let normals: Vec<P3> = (0..rings.len()).map(|k| double_area(&points(k))).collect();
    let mut order: Vec<usize> = (0..rings.len()).collect();
    order.sort_by(|a, b| len(normals[*b]).total_cmp(&len(normals[*a])));
    let mut out = Vec::new();
    for seed in order {
        if !free[seed] {
            continue;
        }
        let Some(plane) = Plane::of(&points(seed), round) else {
            continue;
        };
        let fits = |k: usize| {
            let r = &rings[k];
            dot(normals[k], plane.n) > 0.0
                && (0..r.len()).all(|i| !r[..i].contains(&r[i]) && plane.has(v[r[i]], round))
        };
        if !fits(seed) {
            continue;
        }
        free[seed] = false;
        let (mut set, mut stack) = (vec![seed], vec![seed]);
        while let Some(k) = stack.pop() {
            for i in 0..rings[k].len() {
                let (a, b) = (rings[k][i], rings[k][(i + 1) % rings[k].len()]);
                if let [x, y] = of_edge[&[a.min(b), a.max(b)]][..] {
                    let other = if x.0 == k { y.0 } else { x.0 };
                    if x.1 != y.1 && free[other] && fits(other) {
                        free[other] = false;
                        set.push(other);
                        stack.push(other);
                    }
                }
            }
        }
        if set.len() > 1 {
            set.sort_unstable();
            let flat = Flat::of(plane.n);
            if let Some(loops) = outline(v, rings, of_edge, &set, flat) {
                out.push(Region {
                    faces: set,
                    loops,
                    flat,
                });
            }
        }
    }
    out
}

/// The loops around the faces `set`, which lie on their left.
fn outline(
    v: &[P3],
    rings: &[Vec<usize>],
    of_edge: &HashMap<[usize; 2], Vec<(usize, bool)>>,
    set: &[usize],
    flat: Flat,
) -> Option<Vec<Vec<usize>>> {
    let mut next: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut starts = Vec::new();
    for &k in set {
        for i in 0..rings[k].len() {
            let (a, b) = (rings[k][i], rings[k][(i + 1) % rings[k].len()]);
            let inside = match of_edge[&[a.min(b), a.max(b)]][..] {
                [x, y] => {
                    let other = if x.0 == k { y.0 } else { x.0 };
                    x.1 != y.1 && set.binary_search(&other).is_ok()
                }
                _ => false,
            };
            if !inside {
                next.entry(a).or_default().push(b);
                starts.push(a);
            }
        }
    }
    let mut loops = Vec::new();
    for start in starts {
        let Some(mut at) = next.get_mut(&start).and_then(|n| n.pop()) else {
            continue;
        };
        let (first, mut from) = (at, start);
        let mut ring = vec![start];
        loop {
            let ways = next.get_mut(&at);
            // Back at the start: the loop closes unless another way comes first.
            let closing = (at == start).then_some(first);
            let all: Vec<usize> = ways.iter().flat_map(|w| w.iter().copied()).collect();
            let back = flat.at(v[from]);
            let to = (all.into_iter().chain(closing)).reduce(|a, b| {
                if sooner(flat.at(v[at]), back, flat.at(v[a]), flat.at(v[b])) {
                    a
                } else {
                    b
                }
            })?;
            if closing == Some(to) {
                break;
            }
            let ways = next.get_mut(&at)?;
            ways.swap_remove(ways.iter().position(|w| *w == to)?);
            ring.push(at);
            (from, at) = (at, to);
        }
        loops.push(ring);
    }
    Some(loops)
}

/// Whether, turning clockwise at `o` from `back`, `a` comes before `b`.
fn sooner(o: P2, back: P2, a: P2, b: P2) -> bool {
    // In the first half turn from `back` (to its right), or after it.
    let late = |p: P2| turn(o, back, p) >= 0.0;
    match (late(a), late(b)) {
        (false, true) => true,
        (true, false) => false,
        _ => turn(o, a, b) < 0.0,
    }
}

/// The positions that can go: every face around them is in a region, and in each region
/// they are inside or on straight sides only.
fn droppable(
    v: &[P3],
    around: &HashMap<usize, Vec<usize>>,
    regions: &[Region],
    round: f64,
) -> HashMap<usize, bool> {
    let mut region_of: HashMap<usize, usize> = HashMap::new();
    for (n, r) in regions.iter().enumerate() {
        for &k in &r.faces {
            region_of.insert(k, n);
        }
    }
    let mut gone: HashMap<usize, bool> = HashMap::new();
    for r in regions {
        let mut seen: HashMap<usize, bool> = HashMap::new();
        for ring in &r.loops {
            let n = ring.len();
            for i in 0..n {
                let (a, p, b) = (v[ring[(i + n - 1) % n]], v[ring[i]], v[ring[(i + 1) % n]]);
                let (d, e) = (sub(p, a), sub(b, a));
                // Off the line from a to b, and between them.
                let line = len(cross(d, e)) <= round * len(e);
                let straight = line && dot(d, sub(b, p)) > 0.0;
                let ok = seen.entry(ring[i]).or_insert(true);
                *ok = *ok && straight;
            }
        }
        for (p, ok) in seen {
            let all = around[&p].iter().all(|k| region_of.contains_key(k));
            let g = gone.entry(p).or_insert(true);
            *g = *g && ok && all;
        }
    }
    gone
}

/// The region as triangles and convex quads between its remaining corners.
fn cover(v: &[P3], r: &Region, gone: &HashMap<usize, bool>, round: f64) -> Option<Vec<Vec<usize>>> {
    let at = |i: usize| r.flat.at(v[i]);
    let area = |ring: &[usize]| {
        (1..ring.len().saturating_sub(1))
            .map(|i| turn(at(ring[0]), at(ring[i]), at(ring[i + 1])))
            .sum::<f64>()
    };
    let whole: f64 = r.loops.iter().map(|l| area(l)).sum();
    let mut holes = Vec::new();
    let mut outer = None;
    for ring in &r.loops {
        let ring: Vec<usize> = ring.iter().copied().filter(|p| !gone[p]).collect();
        // A hole of two corners is a slit, where another part of the mesh stands on it.
        if ring.len() < 2 {
            return None;
        }
        if area(&ring) <= 0.0 {
            holes.push(ring);
        } else if outer.replace(ring).is_some() {
            return None;
        }
    }
    let ring = bridged(outer?, holes, &at, round)?;
    let triangles = ears(&ring, &at, round)?;
    let sum: f64 = triangles.iter().map(|t| area(t)).sum();
    let long = ring
        .iter()
        .map(|p| dist2(at(*p), at(ring[0])))
        .fold(0.0, f64::max)
        .sqrt();
    let slack = round * long * (ring.len() + r.faces.len()) as f64;
    ((sum - whole).abs() <= slack).then(|| quads(triangles, &at, round))
}

/// One ring from the outer one and the holes, joined by bridges walked both ways: each time
/// the shortest that meets nothing else.
fn bridged(
    mut ring: Vec<usize>,
    mut holes: Vec<Vec<usize>>,
    at: &dyn Fn(usize) -> P2,
    round: f64,
) -> Option<Vec<usize>> {
    while !holes.is_empty() {
        // The hole that reaches furthest: no other hole is between it and the ring there.
        let reach = |h: &Vec<usize>| h.iter().map(|q| at(*q)[0]).fold(f64::MIN, f64::max);
        let h = (0..holes.len()).max_by(|a, b| reach(&holes[*a]).total_cmp(&reach(&holes[*b])))?;
        let mut ways: Vec<(f64, usize, usize)> = Vec::new();
        for (j, q) in holes[h].iter().enumerate() {
            for (i, p) in ring.iter().enumerate() {
                ways.push((dist2(at(*p), at(*q)), i, j));
            }
        }
        ways.sort_by(|a, b| a.0.total_cmp(&b.0));
        let free = |&(_, i, j): &(f64, usize, usize)| {
            let (p, q) = (ring[i], holes[h][j]);
            // Among ways from one position the one that leaves into the region.
            let n = ring.len();
            let (before, after) = (ring[(i + n - 1) % n], ring[(i + 1) % n]);
            inside(at(before), at(p), at(after), at(q))
                && std::iter::once(&ring).chain(&holes).all(|l| {
                    (0..l.len()).all(|k| {
                        let (a, b) = (l[k], l[(k + 1) % l.len()]);
                        let touches =
                            |c: usize| c != p && c != q && off(at(c), at(p), at(q)) <= round;
                        let shares = [a, b].iter().any(|c| *c == p || *c == q);
                        !touches(a) && (shares || !crosses(at(a), at(b), at(p), at(q)))
                    })
                })
        };
        let &(_, i, j) = ways.iter().find(|w| free(w))?;
        let hole = holes.swap_remove(h);
        let around = (0..=hole.len()).map(|k| hole[(j + k) % hole.len()]);
        let back = ring[i];
        ring.splice(i + 1..i + 1, around.chain([back]).collect::<Vec<_>>());
    }
    Some(ring)
}

/// Whether q is in the angle at b of a ring a b c with the region on its left.
fn inside(a: P2, b: P2, c: P2, q: P2) -> bool {
    if turn(a, b, c) > 0.0 {
        turn(a, b, q) > 0.0 && turn(b, c, q) > 0.0
    } else {
        turn(a, b, q) > 0.0 || turn(b, c, q) > 0.0
    }
}

fn crosses(a: P2, b: P2, p: P2, q: P2) -> bool {
    turn(a, b, p) * turn(a, b, q) < 0.0 && turn(p, q, a) * turn(p, q, b) < 0.0
}

/// Triangles between the corners of a ring, by cutting off the ear with the shortest cut.
fn ears(ring: &[usize], at: &dyn Fn(usize) -> P2, round: f64) -> Option<Vec<Vec<usize>>> {
    let mut left = ring.to_vec();
    let mut out = Vec::with_capacity(ring.len());
    while left.len() >= 3 {
        let n = left.len();
        let corner = |i: usize| [left[(i + n - 1) % n], left[i], left[(i + 1) % n]];
        // Not flat to rounding.
        let solid = |[a, b, c]: [usize; 3]| {
            let long = [(a, b), (b, c), (c, a)]
                .map(|(x, y)| dist2(at(x), at(y)))
                .into_iter()
                .fold(0.0, f64::max);
            turn(at(a), at(b), at(c)) > 2.0 * round * long.sqrt()
        };
        let empty = |t: [usize; 3]| {
            let p = t.map(at);
            left.iter().filter(|q| !t.contains(q)).all(|q| {
                let q = at(*q);
                let sides = [(p[0], p[1]), (p[1], p[2]), (p[2], p[0])];
                sides.iter().any(|(a, b)| turn(*a, *b, q) < 0.0)
                    && sides.iter().all(|(a, b)| off(q, *a, *b) > round)
            })
        };
        let mut order: Vec<usize> = (0..n).filter(|i| solid(corner(*i))).collect();
        let cut = |i: &usize| dist2(at(corner(*i)[0]), at(corner(*i)[2]));
        order.sort_by(|a, b| cut(a).total_cmp(&cut(b)));
        let i = order.into_iter().find(|i| empty(corner(*i)))?;
        out.push(corner(i).to_vec());
        left.remove(i);
        if left.len() == 2 {
            break;
        }
    }
    Some(out)
}

/// Pairs of triangles as convex quads. The triangle with the fewest partners left goes
/// first, so that as few as possible stay alone; of its partners the one at its longest side.
fn quads(mut parts: Vec<Vec<usize>>, at: &dyn Fn(usize) -> P2, round: f64) -> Vec<Vec<usize>> {
    let mut sides: HashMap<[usize; 2], usize> = HashMap::new();
    let mut pairs = Vec::new();
    for (k, t) in parts.iter().enumerate() {
        for i in 0..3 {
            let (a, b, c) = (t[i], t[(i + 1) % 3], t[(i + 2) % 3]);
            if let Some(&o) = sides.get(&[b, a]) {
                let d = parts[o].iter().copied().find(|d| *d != a && *d != b);
                pairs.extend(d.map(|d| (dist2(at(a), at(b)), o, k, [a, d, b, c])));
            }
            sides.insert([a, b], k);
        }
    }
    pairs.retain(|(_, _, _, q)| {
        (0..4).all(|i| {
            let (a, b, c) = (at(q[i]), at(q[(i + 1) % 4]), at(q[(i + 2) % 4]));
            turn(a, b, c) > 2.0 * round * dist2(a, c).sqrt()
        })
    });
    loop {
        let mut partners = vec![0; parts.len()];
        for (_, o, k, _) in &pairs {
            partners[*o] += 1;
            partners[*k] += 1;
        }
        let few = |p: &(f64, usize, usize, [usize; 4])| partners[p.1].min(partners[p.2]);
        let Some(&(_, o, k, q)) =
            (pairs.iter()).min_by(|a, b| few(a).cmp(&few(b)).then(b.0.total_cmp(&a.0)))
        else {
            break;
        };
        parts[o] = q.to_vec();
        parts[k].clear();
        pairs.retain(|p| ![p.1, p.2].iter().any(|t| [o, k].contains(t)));
    }
    parts.retain(|p| !p.is_empty());
    parts
}
