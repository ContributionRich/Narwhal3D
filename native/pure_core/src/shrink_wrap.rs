//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `ShrinkWrap` (#1885) and `QuadRemesh` (#1883): a closed all-quad mesh around triangles
//! and points, from a distance field on an even grid.
//!
//! MEASURED (reference help, ShrinkWrap): the wrap is one closed mesh around every input
//! object at about `TargetEdgeLength`; `Offset` inflates (positive) or shrinks (negative);
//! `SmoothingIterations` (0 disables) smooths and deflates; `InflateVerticesAndPoints`
//! builds the wrap from each vertex and point, the inflated parts merging where they meet.
//! MEASURED (reference help, QuadRemesh): a quad mesh from surfaces or meshes at about a
//! `TargetQuadCount` (scale independent) or a `TargetEdgeLength` (scale dependent).
//!
//! OURS, the method: the grid nodes take their distance to the input; the nodes reached
//! from the grid's border without coming within half a cell of the input (or within
//! `Offset`) are outside. Every grid edge from an inside to an outside node gives one quad
//! between the four cells around it (surface nets), so every face is a quad and every mesh
//! edge is used by two faces, wound opposite ways. A cell's vertex is then put at `Offset`
//! from its nearest input point (on the input itself at `Offset = 0`), and smoothed.
//! Inflated points are spheres of radius `TargetEdgeLength + Offset` around each point.

type P3 = [f64; 3];

/// The largest grid, in nodes, and along one side.
pub const MAX_NODES: usize = 8_000_000;
pub const MAX_SIDE: usize = 500;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Refused {
    /// Nothing to wrap.
    Empty,
    NotFinite,
    /// The edge length is not a positive number.
    BadEdge,
    /// The grid would be larger than `MAX_NODES`; the smallest edge length that fits.
    TooFine(f64),
    /// Inflated points with a radius (`TargetEdgeLength + Offset`) of zero or less.
    NoRadius,
    /// Points only and `InflateVerticesAndPoints=No`: points bound no region.
    PointsNeedInflate,
    /// The wrap came out empty (the offset shrank it away).
    Vanished,
}

impl Refused {
    pub fn reason(self) -> String {
        match self {
            Self::Empty => "there is nothing to wrap".into(),
            Self::NotFinite => "the input has a point that is not finite".into(),
            Self::BadEdge => "TargetEdgeLength must be more than 0".into(),
            Self::TooFine(e) => format!(
                "the target edge length is too small for this size; use at least {}",
                crate::coords_message::py_format_g(e)
            ),
            Self::NoRadius => {
                "inflated points need TargetEdgeLength + Offset to be more than 0".into()
            }
            Self::PointsNeedInflate => {
                "points and point clouds need InflateVerticesAndPoints=Yes".into()
            }
            Self::Vanished => "the offset shrinks the wrap away; nothing is left".into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Options {
    /// The grid cell size: about the edge length of the result.
    pub edge: f64,
    pub offset: f64,
    pub inflate: bool,
    pub smoothing: u32,
}

/// What is wrapped: triangles on `vertices`, and loose `points`.
#[derive(Clone, Copy, Debug)]
pub struct Input<'a> {
    pub vertices: &'a [P3],
    pub triangles: &'a [[u32; 3]],
    pub points: &'a [P3],
}

#[derive(Clone, Debug, PartialEq)]
pub struct Wrapped {
    pub vertices: Vec<P3>,
    pub quads: Vec<[u32; 4]>,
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
fn len(a: P3) -> f64 {
    dot(a, a).sqrt()
}
fn along(a: P3, d: P3, t: f64) -> P3 {
    [a[0] + d[0] * t, a[1] + d[1] * t, a[2] + d[2] * t]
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
        return along(a, ab, d1 / (d1 - d3));
    }
    let cp = sub(p, c);
    let (d5, d6) = (dot(ab, cp), dot(ac, cp));
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        return along(a, ac, d2 / (d2 - d6));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        return along(b, sub(c, b), (d4 - d3) / ((d4 - d3) + (d5 - d6)));
    }
    let denom = 1.0 / (va + vb + vc);
    let (v, w) = (vb * denom, vc * denom);
    [
        a[0] + ab[0] * v + ac[0] * w,
        a[1] + ab[1] * v + ac[1] * w,
        a[2] + ab[2] * v + ac[2] * w,
    ]
}

/// The area of triangles on `vertices`.
pub fn area(vertices: &[P3], triangles: &[[u32; 3]]) -> f64 {
    triangles
        .iter()
        .map(|t| {
            let [a, b, c] = t.map(|i| vertices[i as usize]);
            len(cross(sub(b, a), sub(c, a))) / 2.0
        })
        .sum()
}

/// QuadRemesh: the edge length that gives about `count` quads over `area`.
pub fn edge_for_count(area: f64, count: u32) -> f64 {
    (area / f64::from(count.max(1))).sqrt()
}

/// Whether every edge of `quads` is used exactly twice, once each way (closed, manifold).
pub fn is_closed(quads: &[[u32; 4]]) -> bool {
    let mut seen = std::collections::HashMap::new();
    for q in quads {
        for k in 0..4 {
            *seen.entry((q[k], q[(k + 1) % 4])).or_insert(0u32) += 1;
        }
    }
    seen.iter()
        .all(|(&(a, b), &n)| n == 1 && seen.get(&(b, a)) == Some(&1))
}

#[derive(Clone, Copy)]
enum Element {
    Triangle(P3, P3, P3),
    Point(P3),
}

impl Element {
    fn nearest(&self, p: P3) -> P3 {
        match *self {
            Element::Triangle(a, b, c) => closest_on_triangle(p, a, b, c),
            Element::Point(q) => q,
        }
    }
    fn bounds(&self) -> (P3, P3) {
        let pts: &[P3] = match self {
            Element::Triangle(a, b, c) => &[*a, *b, *c],
            Element::Point(q) => std::slice::from_ref(q),
        };
        let mut lo = pts[0];
        let mut hi = pts[0];
        for p in pts {
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        (lo, hi)
    }
}

struct Grid {
    lo: P3,
    h: f64,
    n: [usize; 3],
}

impl Grid {
    fn at(&self, i: [usize; 3]) -> usize {
        (i[2] * self.n[1] + i[1]) * self.n[0] + i[0]
    }
    fn point(&self, i: [usize; 3]) -> P3 {
        std::array::from_fn(|k| self.lo[k] + self.h * i[k] as f64)
    }
    fn index(&self, f: usize) -> [usize; 3] {
        let x = f % self.n[0];
        let y = (f / self.n[0]) % self.n[1];
        [x, y, f / (self.n[0] * self.n[1])]
    }
}

/// The closed quad mesh around `input`.
pub fn wrap(input: Input, o: Options) -> Result<Wrapped, Refused> {
    if !(o.edge > 0.0 && o.edge.is_finite()) {
        return Err(Refused::BadEdge);
    }
    if !o.offset.is_finite() {
        return Err(Refused::NotFinite);
    }
    let all = || input.vertices.iter().chain(input.points);
    if all().any(|p| p.iter().any(|x| !x.is_finite())) {
        return Err(Refused::NotFinite);
    }
    if input
        .triangles
        .iter()
        .flatten()
        .any(|&i| i as usize >= input.vertices.len())
    {
        return Err(Refused::Empty);
    }
    let h = o.edge;
    let elements: Vec<Element> = if o.inflate {
        let used: Vec<P3> = if input.triangles.is_empty() {
            Vec::new()
        } else {
            input.vertices.to_vec()
        };
        (used.iter().chain(input.points))
            .map(|&p| Element::Point(p))
            .collect()
    } else {
        if input.triangles.is_empty() {
            return Err(if input.points.is_empty() {
                Refused::Empty
            } else {
                Refused::PointsNeedInflate
            });
        }
        let v = |i: u32| input.vertices[i as usize];
        (input.triangles.iter())
            .map(|t| Element::Triangle(v(t[0]), v(t[1]), v(t[2])))
            .chain(input.points.iter().map(|&p| Element::Point(p)))
            .collect()
    };
    if elements.is_empty() {
        return Err(Refused::Empty);
    }
    let radius = h + o.offset;
    if o.inflate && radius <= 0.0 {
        return Err(Refused::NoRadius);
    }
    // The level of the wrap: its distance from the input.
    let level = if o.inflate { radius } else { o.offset };
    // Nodes at most this far from the input stop the flood from the border.
    let barrier = if o.inflate {
        radius
    } else {
        (0.5 * h).max(o.offset)
    };
    let pad = barrier.max(level.abs()) + 2.0 * h;
    let (mut lo, mut hi) = elements[0].bounds();
    for e in &elements {
        let (a, b) = e.bounds();
        for k in 0..3 {
            lo[k] = lo[k].min(a[k]);
            hi[k] = hi[k].max(b[k]);
        }
    }
    let lo: P3 = std::array::from_fn(|k| lo[k] - pad);
    let side = |k: usize| ((hi[k] + pad - lo[k]) / h).ceil() as usize + 1;
    let n = [side(0), side(1), side(2)];
    let nodes = n[0].saturating_mul(n[1]).saturating_mul(n[2]);
    if nodes > MAX_NODES || n.iter().any(|&s| s > MAX_SIDE) {
        let extent = (0..3).map(|k| hi[k] - lo[k] + pad).fold(0.0, f64::max);
        let by_side = extent / (MAX_SIDE - 3) as f64;
        let volume: f64 = (0..3).map(|k| hi[k] - lo[k] + pad).product();
        use narwhal_detmath::DetMath;
        let by_nodes = (volume / (MAX_NODES as f64 * 0.9)).dpowf(1.0 / 3.0);
        return Err(Refused::TooFine(by_side.max(by_nodes)));
    }
    let g = Grid { lo, h, n };
    // Distance from each node within `pad + h` of an element, and that element.
    let mut dist = vec![f64::INFINITY; nodes];
    let mut near = vec![u32::MAX; nodes];
    let band = pad + h;
    for (k, e) in elements.iter().enumerate() {
        let (a, b) = e.bounds();
        let from = |c: usize| (((a[c] - band - g.lo[c]) / h).floor().max(0.0)) as usize;
        let to = |c: usize| ((((b[c] + band - g.lo[c]) / h).ceil()) as usize).min(n[c] - 1);
        for z in from(2)..=to(2) {
            for y in from(1)..=to(1) {
                for x in from(0)..=to(0) {
                    let i = [x, y, z];
                    let p = g.point(i);
                    let d = len(sub(p, e.nearest(p)));
                    let f = g.at(i);
                    if d < dist[f] {
                        dist[f] = d;
                        near[f] = k as u32;
                    }
                }
            }
        }
    }
    // The field: positive outside the wrap.
    let field: Vec<f64> = if o.inflate {
        dist.iter().map(|d| d - level).collect()
    } else {
        let mut out = vec![false; nodes];
        let mut stack = vec![0usize];
        out[0] = true;
        while let Some(f) = stack.pop() {
            let i = g.index(f);
            for k in 0..3 {
                for up in [false, true] {
                    let mut j = i;
                    if up {
                        if j[k] + 1 >= n[k] {
                            continue;
                        }
                        j[k] += 1;
                    } else {
                        if j[k] == 0 {
                            continue;
                        }
                        j[k] -= 1;
                    }
                    let t = g.at(j);
                    if !out[t] && dist[t] > barrier {
                        out[t] = true;
                        stack.push(t);
                    }
                }
            }
        }
        (0..nodes)
            .map(|f| match (out[f], level >= 0.0) {
                (true, _) => dist[f] - level,
                (false, true) => -(dist[f] - level).abs().max(1e-12 * h),
                (false, false) => -level - dist[f],
            })
            .collect()
    };
    let inside = |f: usize| field[f] <= 0.0;
    // Surface nets: one vertex per cell that a sign change passes through.
    let cells = [n[0] - 1, n[1] - 1, n[2] - 1];
    let cell_at = |c: [usize; 3]| (c[2] * cells[1] + c[1]) * cells[0] + c[0];
    let mut vertex_of = std::collections::HashMap::<usize, u32>::new();
    let mut vertices: Vec<P3> = Vec::new();
    let mut corners: Vec<[usize; 3]> = Vec::new();
    let mut quads = Vec::new();
    for f in 0..nodes {
        let i = g.index(f);
        for a in 0..3 {
            if i[a] + 1 >= n[a] {
                continue;
            }
            let mut j = i;
            j[a] += 1;
            let (p_in, q_in) = (inside(f), inside(g.at(j)));
            if p_in == q_in {
                continue;
            }
            let (b, c) = ((a + 1) % 3, (a + 2) % 3);
            if i[b] == 0 || i[c] == 0 {
                continue;
            }
            let cell = |db: usize, dc: usize| {
                let mut k = i;
                k[b] -= 1 - db;
                k[c] -= 1 - dc;
                k
            };
            let mut quad = [cell(0, 0), cell(1, 0), cell(1, 1), cell(0, 1)].map(|k| {
                *vertex_of.entry(cell_at(k)).or_insert_with(|| {
                    corners.push(k);
                    vertices.push([0.0; 3]);
                    (vertices.len() - 1) as u32
                })
            });
            if q_in {
                quad.reverse();
            }
            quads.push(quad);
        }
    }
    if quads.is_empty() {
        return Err(Refused::Vanished);
    }
    // Each vertex: the mean of the crossings on its cell's edges, then put at `level`
    // from the nearest input point of the cell's corners.
    for (v, c) in vertices.iter_mut().zip(&corners) {
        let corner = |m: usize| [c[0] + (m & 1), c[1] + ((m >> 1) & 1), c[2] + (m >> 2)];
        let (mut sum, mut count) = ([0.0; 3], 0.0);
        for m in 0..8 {
            for a in 0..3 {
                if m & (1 << a) != 0 {
                    continue;
                }
                let (p, q) = (corner(m), corner(m | (1 << a)));
                let (fp, fq) = (field[g.at(p)], field[g.at(q)]);
                if (fp <= 0.0) == (fq <= 0.0) {
                    continue;
                }
                let t = (fp / (fp - fq)).clamp(0.0, 1.0);
                let (pp, pq) = (g.point(p), g.point(q));
                for k in 0..3 {
                    sum[k] += pp[k] + t * (pq[k] - pp[k]);
                }
                count += 1.0;
            }
        }
        let mean = sum.map(|s| s / count);
        let mut best: Option<(f64, P3)> = None;
        for m in 0..8 {
            let e = near[g.at(corner(m))];
            if e == u32::MAX {
                continue;
            }
            let q = elements[e as usize].nearest(mean);
            let d = len(sub(mean, q));
            if best.is_none_or(|(b, _)| d < b) {
                best = Some((d, q));
            }
        }
        *v = match best {
            Some((d, q)) if d > 1e-12 * h => along(q, sub(mean, q), level.abs() / d),
            Some((_, q)) if level == 0.0 => q,
            _ => mean,
        };
    }
    smooth(&mut vertices, &quads, o.smoothing);
    Ok(Wrapped { vertices, quads })
}

/// `passes` of umbrella smoothing: each vertex halfway to the mean of its neighbours.
fn smooth(vertices: &mut [P3], quads: &[[u32; 4]], passes: u32) {
    if passes == 0 {
        return;
    }
    let mut next: Vec<Vec<u32>> = vec![Vec::new(); vertices.len()];
    for q in quads {
        for k in 0..4 {
            let (a, b) = (q[k], q[(k + 1) % 4]);
            if !next[a as usize].contains(&b) {
                next[a as usize].push(b);
            }
            if !next[b as usize].contains(&a) {
                next[b as usize].push(a);
            }
        }
    }
    for _ in 0..passes {
        let was = vertices.to_vec();
        for (v, around) in vertices.iter_mut().zip(&next) {
            if around.is_empty() {
                continue;
            }
            let m = around.len() as f64;
            for k in 0..3 {
                let mean = around.iter().map(|&j| was[j as usize][k]).sum::<f64>() / m;
                v[k] = 0.5 * (v[k] + mean);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A closed box mesh `[0, s]^3`, wound outward.
    fn cube(s: f64) -> (Vec<P3>, Vec<[u32; 3]>) {
        let v: Vec<P3> = (0..8)
            .map(|m| {
                [
                    (m & 1) as f64 * s,
                    ((m >> 1) & 1) as f64 * s,
                    (m >> 2) as f64 * s,
                ]
            })
            .collect();
        let q = [
            [0, 2, 3, 1],
            [4, 5, 7, 6],
            [0, 1, 5, 4],
            [2, 6, 7, 3],
            [0, 4, 6, 2],
            [1, 3, 7, 5],
        ];
        let t = q
            .iter()
            .flat_map(|&[a, b, c, d]| [[a, b, c], [a, c, d]])
            .collect();
        (v, t)
    }

    fn opts(edge: f64, offset: f64) -> Options {
        Options {
            edge,
            offset,
            inflate: false,
            smoothing: 0,
        }
    }

    fn signed_volume(w: &Wrapped) -> f64 {
        let v = |i: u32| w.vertices[i as usize];
        w.quads
            .iter()
            .flat_map(|q| [[q[0], q[1], q[2]], [q[0], q[2], q[3]]])
            .map(|[a, b, c]| dot(v(a), cross(v(b), v(c))) / 6.0)
            .sum()
    }

    #[test]
    fn a_cube_wraps_closed_on_its_surface() {
        let (v, t) = cube(2.0);
        let input = Input {
            vertices: &v,
            triangles: &t,
            points: &[],
        };
        let w = wrap(input, opts(0.25, 0.0)).unwrap();
        assert!(is_closed(&w.quads));
        // Every vertex on the cube's surface.
        for p in &w.vertices {
            let d = p.iter().map(|x| x.min(2.0 - x)).fold(f64::MAX, f64::min);
            assert!(d.abs() < 1e-9 && p.iter().all(|x| (-1e-9..=2.0 + 1e-9).contains(x)));
        }
        // Outward, about the cube's volume (its corners are cut).
        let vol = signed_volume(&w);
        assert!(vol > 7.0 && vol <= 8.0 + 1e-9, "{vol}");
        // One inner shell is not made: the count of the outer shell only.
        assert!(w.quads.len() < 6 * 10 * 10, "{}", w.quads.len());
    }

    #[test]
    fn an_offset_inflates_and_a_negative_one_shrinks() {
        let (v, t) = cube(2.0);
        let input = Input {
            vertices: &v,
            triangles: &t,
            points: &[],
        };
        let out = wrap(input, opts(0.25, 0.5)).unwrap();
        assert!(is_closed(&out.quads));
        for p in &out.vertices {
            let c = p.map(|x| x.clamp(0.0, 2.0));
            assert!((len(sub(*p, c)) - 0.5).abs() < 1e-9, "{p:?}");
        }
        assert!(signed_volume(&out) > 8.0);
        let inn = wrap(input, opts(0.25, -0.5)).unwrap();
        assert!(is_closed(&inn.quads));
        let vol = signed_volume(&inn);
        assert!(vol > 0.0 && vol < 1.0 + 1e-9, "{vol}");
    }

    #[test]
    fn inflated_points_merge_into_one_wrap() {
        let pts = [[0.0, 0.0, 0.0], [0.5, 0.0, 0.0]];
        let input = Input {
            vertices: &[],
            triangles: &[],
            points: &pts,
        };
        let o = Options {
            inflate: true,
            ..opts(0.1, 0.2)
        };
        let w = wrap(input, o).unwrap();
        assert!(is_closed(&w.quads));
        for p in &w.vertices {
            let d = pts
                .iter()
                .map(|q| len(sub(*p, *q)))
                .fold(f64::MAX, f64::min);
            assert!((d - 0.3).abs() < 1e-9, "{d}");
        }
        assert_eq!(
            wrap(input, opts(0.1, 0.0)).unwrap_err(),
            Refused::PointsNeedInflate
        );
        let o = Options {
            inflate: true,
            ..opts(0.1, -0.1)
        };
        assert_eq!(wrap(input, o).unwrap_err(), Refused::NoRadius);
    }

    #[test]
    fn smoothing_deflates_and_refusals_are_named() {
        let (v, t) = cube(2.0);
        let input = Input {
            vertices: &v,
            triangles: &t,
            points: &[],
        };
        let sharp = signed_volume(&wrap(input, opts(0.25, 0.0)).unwrap());
        let o = Options {
            smoothing: 5,
            ..opts(0.25, 0.0)
        };
        assert!(signed_volume(&wrap(input, o).unwrap()) < sharp);
        assert_eq!(wrap(input, opts(0.0, 0.0)).unwrap_err(), Refused::BadEdge);
        let Err(Refused::TooFine(e)) = wrap(input, opts(1e-4, 0.0)) else {
            panic!("too fine")
        };
        assert!(e > 1e-4 && wrap(input, opts(e * 1.01, 0.0)).is_ok(), "{e}");
        let none = Input {
            vertices: &[],
            triangles: &[],
            points: &[],
        };
        assert_eq!(wrap(none, opts(1.0, 0.0)).unwrap_err(), Refused::Empty);
    }

    #[test]
    fn two_separate_cubes_give_two_shells_of_one_mesh() {
        let (mut v, mut t) = cube(1.0);
        let (v2, t2) = cube(1.0);
        let k = v.len() as u32;
        v.extend(v2.iter().map(|p| [p[0] + 5.0, p[1], p[2]]));
        t.extend(t2.iter().map(|f| f.map(|i| i + k)));
        let input = Input {
            vertices: &v,
            triangles: &t,
            points: &[],
        };
        let w = wrap(input, opts(0.2, 0.0)).unwrap();
        assert!(is_closed(&w.quads));
        let vol = signed_volume(&w);
        assert!(vol > 1.5 && vol <= 2.0 + 1e-9, "{vol}");
    }

    #[test]
    fn edge_for_count_and_area() {
        let (v, t) = cube(2.0);
        assert!((area(&v, &t) - 24.0).abs() < 1e-12);
        assert!((edge_for_count(24.0, 600) - 0.2).abs() < 1e-12);
        assert!(!is_closed(&[[0, 1, 2, 3]]));
    }
}
