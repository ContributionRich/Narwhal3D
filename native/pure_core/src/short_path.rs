// SPDX-License-Identifier: GPL-3.0-or-later
//! ShortPath: the shortest curve on a surface between two of its points.
//!
//! Which way round: a net of points over the face gives rough shortest routes, also such that
//! go another way (round the back of a cylinder). Each is then pulled tight, and the shortest
//! is taken. A seam and a pole of the surface do not stop a route.
//!
//! Pulled tight: points along the route move over the surface until no move makes the sum of
//! the squared steps smaller (Newton's method, each point in its own tangent plane). That
//! makes the steps equally long and the route a geodesic, but for an error that falls with
//! the square of the step. The number of points doubles, and what that error will come to is
//! taken off, until the path changes by far less than the tolerance.
//!
//! APPROX (named, deviation measured): a shortest path is seldom a NURBS curve, so a cubic is
//! fitted to it. A straight one is an exact line.
//!
//! OURS: a path that would have to follow a border of the face, or go over a hole, is refused.
use crate::fit_to_surface::{Foot, Surface};
use crate::mapped_fit::{apart, fit, Net};
use crate::surface_offset::{evaluate, point_at};
use std::cmp::Ordering;
use std::collections::BinaryHeap;

type P3 = [f64; 3];
type M2 = [[f64; 2]; 2];

/// Steps of a route at first, and at most.
const FIRST: usize = 32;
const MOST: usize = 8192;
/// Rounds of Newton's method for one number of steps.
const ROUNDS: usize = 200;
/// Points of the net in each direction.
const NET: usize = 49;
/// Routes looked at, and how much longer than the shortest rough one they may be.
const ROUTES: usize = 8;
const LONGER: f64 = 1.3;
/// The ways over the net are longer than they need be by up to this.
const ROUGH: f64 = 0.97;

/// To the sides of a place.
const NEXT: [[f64; 2]; 4] = [[1.0, 1.0], [-1.0, 1.0], [1.0, -1.0], [-1.0, -1.0]];

/// Why there is no path.
#[derive(Clone, Debug, PartialEq)]
pub enum Refusal {
    /// The surface, a point or the tolerance has no usable numbers.
    Invalid,
    /// The two points are the same.
    Same,
    /// The shortest path would leave the face.
    Leaves,
    /// The search did not settle.
    Unsettled,
    /// The fit would need too many control points.
    TooFine,
}

/// The shortest path, as a curve on the surface.
#[derive(Clone, Debug, PartialEq)]
pub struct Path {
    pub curve: Net,
    pub length: f64,
    /// The largest measured distance from the curve to the path; 0 for an exact line.
    pub deviation: f64,
    /// Another way is just as short.
    pub tie: bool,
}

/// Points along a route, each with its place on the surface.
type Route = Vec<Foot>;

fn sub(a: P3, b: P3) -> P3 {
    std::array::from_fn(|k| a[k] - b[k])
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

fn unit(a: P3) -> P3 {
    let l = dot(a, a).sqrt();
    a.map(|x| x / l)
}

fn between(a: P3, b: P3, s: f64) -> P3 {
    std::array::from_fn(|k| a[k] + s * (b[k] - a[k]))
}

/// The shortest path from the point of the surface nearest to `from` to the one nearest to
/// `to`.
pub fn shortest(surface: &Surface, from: P3, to: P3, tolerance: f64) -> Result<Path, Refusal> {
    let usable = from.iter().chain(&to).all(|x| x.is_finite());
    if !(usable && tolerance > 0.0 && tolerance.is_finite()) {
        return Err(Refusal::Invalid);
    }
    let ends = [from, to].map(|q| surface.foot(q).ok_or(Refusal::Invalid));
    let [a, b] = ends;
    let ends = [a?, b?];
    // On a border the nearest point of a trimmed face is on its loop, beside the parameters.
    let ends = ends.map(|f| surface.foot_near(f.point, f.uv).unwrap_or(f));
    if apart(ends[0].point, ends[1].point) <= tolerance {
        return Err(Refusal::Same);
    }
    let size = apart(ends[0].point, ends[1].point);
    // The pulled ways, and the length of the rough one each came from.
    let mut found: Vec<(f64, Route, f64)> = Vec::new();
    let mut failed = Refusal::Unsettled;
    // The length of a way that stays on the face where the pulled one leaves it.
    let mut around = f64::INFINITY;
    for (rough, inside) in routes(surface, &ends) {
        let Some((route, rough)) = spread(surface, &ends, &rough) else {
            continue;
        };
        let rough = if inside { rough } else { f64::INFINITY };
        match tight(surface, route, tolerance) {
            Ok(route) => {
                let long = length(&route);
                let same = |f: &&mut (f64, Route, f64)| !other_way(&f.1, &route, long);
                match found.iter_mut().find(same) {
                    Some(f) => f.2 = f.2.min(rough),
                    None => found.push((long, route, rough)),
                }
            }
            Err(e) => {
                if e == Refusal::Leaves {
                    around = around.min(rough);
                }
                failed = e;
            }
        }
    }
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    while !found.is_empty() {
        // A few steps do not tell which of two nearly equal ways is the shorter.
        let near = found.partition_point(|f| f.0 <= 1.02 * found[0].0);
        let mut settled = Vec::new();
        for (_, route, rough) in found.drain(..near) {
            let (route, long) = settle(surface, route, tolerance)?;
            let mut out = 0.0f64;
            for f in &route {
                out = out.max(surface.outside(f.uv, f.point).ok_or(Refusal::Invalid)?);
            }
            if out > tolerance {
                around = around.min(rough);
                failed = Refusal::Leaves;
            } else {
                settled.push((route, long));
            }
        }
        settled.sort_by(|a, b| a.1.total_cmp(&b.1));
        let Some(((route, long), rest)) = settled.split_first() else {
            continue;
        };
        if ROUGH * around < *long {
            return Err(Refusal::Leaves);
        }
        let tie = rest
            .iter()
            .any(|r| r.1 - long <= 1e-6 * size && other_way(&r.0, route, size));
        let (curve, deviation) = curve(surface, route, tolerance)?;
        return Ok(Path {
            curve,
            length: *long,
            deviation,
            tie,
        });
    }
    Err(failed)
}

fn length(route: &[Foot]) -> f64 {
    route
        .windows(2)
        .map(|w| apart(w[0].point, w[1].point))
        .sum()
}

/// Are these two different ways?
fn other_way(a: &[Foot], b: &[Foot], size: f64) -> bool {
    apart(a[a.len() / 2].point, b[b.len() / 2].point) > 1e-3 * size
}

/// A node on the way of a search, the nearest first.
#[derive(PartialEq)]
struct Next(f64, usize);
impl Eq for Next {}
impl Ord for Next {
    fn cmp(&self, o: &Self) -> Ordering {
        o.0.total_cmp(&self.0).then(o.1.cmp(&self.1))
    }
}
impl PartialOrd for Next {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}

/// The net over the face: points, and the nodes next to each with their distances.
struct Graph {
    points: Vec<Option<P3>>,
    next: Vec<Vec<(usize, f64)>>,
}

impl Graph {
    fn join(&mut self, a: usize, b: usize) {
        if let (Some(p), Some(q)) = (self.points[a], self.points[b]) {
            let d = apart(p, q);
            self.next[a].push((b, d));
            self.next[b].push((a, d));
        }
    }

    /// The distance of every node from `start`, and the node before it.
    fn from(&self, start: usize) -> (Vec<f64>, Vec<usize>) {
        let mut far = vec![f64::INFINITY; self.points.len()];
        let mut before = vec![usize::MAX; far.len()];
        let mut heap = BinaryHeap::from([Next(0.0, start)]);
        far[start] = 0.0;
        while let Some(Next(d, a)) = heap.pop() {
            if d > far[a] {
                continue;
            }
            for &(b, step) in &self.next[a] {
                if d + step < far[b] {
                    far[b] = d + step;
                    before[b] = a;
                    heap.push(Next(far[b], b));
                }
            }
        }
        (far, before)
    }

    fn back(&self, before: &[usize], mut at: usize) -> Vec<P3> {
        let mut way = Vec::new();
        while at != usize::MAX {
            way.extend(self.points[at]);
            at = before[at];
        }
        way
    }
}

/// Rough ways from one end to the other, the shortest first, and whether they are known to
/// stay on the face.
fn routes(surface: &Surface, ends: &[Foot; 2]) -> Vec<(Vec<P3>, bool)> {
    let reach = surface.reach();
    let at = |d: usize, i: usize| {
        let (a, b) = reach[d];
        a + (b - a) * i as f64 / (NET - 1) as f64
    };
    let id = |i: usize, j: usize| i * NET + j;
    let mut g = Graph {
        points: Vec::with_capacity(NET * NET + 2),
        next: vec![Vec::new(); NET * NET + 2],
    };
    for i in 0..NET {
        for j in 0..NET {
            let (u, v) = (at(0, i), at(1, j));
            // On a border counts: some place right beside it is inside.
            let inside = NEXT.into_iter().any(|[x, y]| {
                let small = |d: usize| 1e-9 * (reach[d].1 - reach[d].0);
                surface.inside([u + x * small(0), v + y * small(1)])
            });
            let p = inside.then(|| point_at(&surface.srf, u, v));
            g.points.push(p.and_then(Result::ok));
        }
    }
    g.points.extend(ends.iter().map(|e| Some(e.point)));
    let steps = [
        (0, 1),
        (1, 0),
        (1, 1),
        (1, -1),
        (1, 2),
        (2, 1),
        (1, -2),
        (2, -1),
    ];
    let n = NET as isize;
    for i in 0..n {
        for j in 0..n {
            for (x, y) in steps {
                let (k, l) = (i + x, j + y);
                if k < n && (0..n).contains(&l) {
                    g.join(id(i as usize, j as usize), id(k as usize, l as usize));
                }
            }
        }
    }
    // A seam joins the two sides. Round a pole the net is narrow enough.
    for d in (0..2).filter(|&d| surface.seam[d] && reach[d] == surface.domain[d]) {
        for i in 0..NET {
            let node = |x: usize| if d == 0 { id(x, i) } else { id(i, x) };
            g.join(node(0), node(NET - 1));
        }
    }
    for (e, end) in ends.iter().enumerate() {
        let cell = [0, 1].map(|d| {
            let (a, b) = reach[d];
            let t = (end.uv[d] - a) / (b - a) * (NET - 1) as f64;
            (t.max(0.0) as usize).min(NET - 2)
        });
        for (x, y) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
            g.join(NET * NET + e, id(cell[0] + x, cell[1] + y));
        }
    }
    let (start, end) = (NET * NET, NET * NET + 1);
    // The straight way in the parameters always counts: a face may be narrower than the net.
    let [a, b] = [ends[0].uv, ends[1].uv];
    let straight = (0..=FIRST).filter_map(|i| {
        let s = i as f64 / FIRST as f64;
        let [u, v] = [0, 1].map(|d| a[d] + s * (b[d] - a[d]));
        point_at(&surface.srf, u, v).ok()
    });
    let mut ways = vec![(straight.collect(), false)];
    let (there, came) = g.from(start);
    let (back, left) = g.from(end);
    let whole = there[end];
    if !whole.is_finite() {
        return ways;
    }
    // By way of a node: the shortest, then ever others away from those before.
    let mut via: Vec<usize> = (0..there.len())
        .filter(|&i| there[i] + back[i] <= LONGER * whole)
        .collect();
    via.sort_by(|&i, &j| (there[i] + back[i]).total_cmp(&(there[j] + back[j])));
    let mut taken: Vec<P3> = Vec::new();
    for i in via {
        let Some(p) = g.points[i] else { continue };
        if taken.iter().any(|q| apart(p, *q) < 0.12 * whole) {
            continue;
        }
        let mut way = g.back(&came, i);
        way.reverse();
        way.extend(g.back(&left, i).into_iter().skip(1));
        taken.extend(&way);
        ways.push((way, true));
        if ways.len() > ROUTES {
            break;
        }
    }
    ways
}

/// Equal steps along a rough way, on the surface, and its length.
fn spread(surface: &Surface, ends: &[Foot; 2], way: &[P3]) -> Option<(Route, f64)> {
    let mut far = vec![0.0];
    for w in way.windows(2) {
        far.push(far.last()? + apart(w[0], w[1]));
    }
    let whole = *far.last()?;
    if !(whole > 0.0 && whole.is_finite()) {
        return None;
    }
    let mut route = vec![ends[0]];
    let mut k = 0;
    for i in 1..FIRST {
        let s = whole * i as f64 / FIRST as f64;
        while k + 2 < far.len() && far[k + 1] < s {
            k += 1;
        }
        let step = far[k + 1] - far[k];
        let t = if step > 0.0 { (s - far[k]) / step } else { 0.0 };
        let q = between(way[k], way[k + 1], t.clamp(0.0, 1.0));
        let mut f = surface.foot(q)?;
        // The border loops count only at the end.
        f.point = point_at(&surface.srf, f.uv[0], f.uv[1]).ok()?;
        route.push(f);
    }
    route.push(ends[1]);
    Some((route, whole))
}

/// Two directions in the tangent plane, and how the surface bends along them.
fn frame(surface: &Surface, f: &Foot) -> ([P3; 2], M2) {
    let n = f.normal;
    let least = (0..3)
        .min_by(|&a, &b| n[a].abs().total_cmp(&n[b].abs()))
        .unwrap_or(0);
    let x = unit(cross(n, std::array::from_fn(|k| f64::from(k == least))));
    let e = [x, cross(n, x)];
    let flat = (e, [[0.0; 2]; 2]);
    let Ok([_, su, sv, suu, suv, svv]) = evaluate(&surface.srf, f.uv[0], f.uv[1], 2, 0)
        .map(|r| -> [P3; 6] { std::array::from_fn(|i| r[i]) })
    else {
        return flat;
    };
    let (a, b, c) = (dot(su, su), dot(su, sv), dot(sv, sv));
    let det = a * c - b * b;
    if det.is_nan() || det <= 1e-12 * a * c {
        return flat; // a pole: slower there, not wrong
    }
    // The direction e[i] in the parameters.
    let w = e.map(|e| {
        let (p, q) = (dot(e, su), dot(e, sv));
        [(c * p - b * q) / det, (a * q - b * p) / det]
    });
    let (l, m, k) = (dot(suu, n), dot(suv, n), dot(svv, n));
    let bend = |p: [f64; 2], q: [f64; 2]| {
        l * p[0] * q[0] + m * (p[0] * q[1] + p[1] * q[0]) + k * p[1] * q[1]
    };
    let bends = [0, 1].map(|i| [0, 1].map(|j| bend(w[i], w[j])));
    if bends.iter().flatten().all(|x| x.is_finite()) {
        (e, bends)
    } else {
        flat
    }
}

fn mul(a: M2, b: M2) -> M2 {
    [0, 1].map(|i| [0, 1].map(|j| a[i][0] * b[0][j] + a[i][1] * b[1][j]))
}

fn apply(a: M2, x: [f64; 2]) -> [f64; 2] {
    [0, 1].map(|i| a[i][0] * x[0] + a[i][1] * x[1])
}

fn turned(a: M2) -> M2 {
    [[a[0][0], a[1][0]], [a[0][1], a[1][1]]]
}

/// The inverse of a symmetric matrix that is positive, else none.
fn inverse(a: M2) -> Option<M2> {
    let det = a[0][0] * a[1][1] - a[0][1] * a[1][0];
    (a[0][0] > 0.0 && det > 1e-14 * a[0][0] * a[1][1]).then(|| {
        [
            [a[1][1] / det, -a[0][1] / det],
            [-a[1][0] / det, a[0][0] / det],
        ]
    })
}

/// The inner points' moves: block elimination of the tridiagonal system. None: the matrix is
/// not positive, so the step would not lead down.
fn solve(diagonal: &[M2], above: &[M2], right: &[[f64; 2]]) -> Option<Vec<[f64; 2]>> {
    let n = diagonal.len();
    let (mut inv, mut r) = (Vec::with_capacity(n), right.to_vec());
    for i in 0..n {
        let mut d = diagonal[i];
        if i > 0 {
            let m = mul(turned(above[i - 1]), inv[i - 1]);
            let s = mul(m, above[i - 1]);
            d = [0, 1].map(|a| [0, 1].map(|b| d[a][b] - s[a][b]));
            let back = apply(m, r[i - 1]);
            r[i] = [r[i][0] - back[0], r[i][1] - back[1]];
        }
        inv.push(inverse(d)?);
    }
    for i in (0..n).rev() {
        if i + 1 < n {
            let over = apply(above[i], r[i + 1]);
            r[i] = [r[i][0] - over[0], r[i][1] - over[1]];
        }
        r[i] = apply(inv[i], r[i]);
    }
    Some(r)
}

/// Moves the inner points until no move over the surface makes the squared steps smaller.
fn tight(surface: &Surface, mut route: Route, tolerance: f64) -> Result<Route, Refusal> {
    let energy = |r: &[Foot]| -> f64 {
        r.windows(2)
            .map(|w| {
                let d = sub(w[1].point, w[0].point);
                dot(d, d)
            })
            .sum()
    };
    let long = length(&route);
    let (mut now, mut damped) = (energy(&route), 0.0f64);
    for _ in 0..ROUNDS {
        let inner = 1..route.len() - 1;
        let frames: Vec<([P3; 2], M2)> = route.iter().map(|f| frame(surface, f)).collect();
        let (mut diagonal, mut above, mut right) = (Vec::new(), Vec::new(), Vec::new());
        for i in inner.clone() {
            let (a, b, c) = (route[i - 1].point, route[i].point, route[i + 1].point);
            let pull: P3 = std::array::from_fn(|k| a[k] + c[k] - 2.0 * b[k]);
            let (e, bends) = &frames[i];
            let up = -dot(pull, route[i].normal);
            diagonal.push(
                [0, 1].map(|p| [0, 1].map(|q| if p == q { 2.0 } else { 0.0 } + up * bends[p][q])),
            );
            right.push([dot(pull, e[0]), dot(pull, e[1])]);
            let o = &frames[i + 1].0;
            above.push([0, 1].map(|p| [0, 1].map(|q| -dot(e[p], o[q]))));
        }
        let mut moved = None;
        while damped <= 1e6 {
            let d: Vec<M2> = diagonal
                .iter()
                .map(|m| [[m[0][0] + damped, m[0][1]], [m[1][0], m[1][1] + damped]])
                .collect();
            if let Some(x) = solve(&d, &above, &right) {
                let most = x
                    .iter()
                    .map(|x| (x[0] * x[0] + x[1] * x[1]).sqrt())
                    .fold(0.0, f64::max);
                let mut next = route.clone();
                let mut past = 0.0f64;
                for (i, x) in inner.clone().zip(&x) {
                    let (e, p) = (&frames[i].0, route[i].point);
                    let q = std::array::from_fn(|k| p[k] + x[0] * e[0][k] + x[1] * e[1][k]);
                    next[i] = surface
                        .foot_near(q, route[i].uv)
                        .ok_or(Refusal::Unsettled)?;
                    past = past.max(next[i].past);
                }
                let then = energy(&next);
                if most <= 1e-11 * long {
                    return Ok(route);
                }
                if then < now {
                    moved = Some((next, then));
                    break;
                }
                if most <= 1e-7 * long && past <= tolerance {
                    return Ok(route); // as low as rounding lets it
                }
                if past > tolerance && damped > 1e3 {
                    return Err(Refusal::Leaves);
                }
            }
            damped = (damped * 8.0).max(1e-3);
        }
        let Some((next, then)) = moved else {
            return Err(Refusal::Unsettled);
        };
        (route, now) = (next, then);
        damped = if damped > 1e-3 { damped / 16.0 } else { 0.0 };
    }
    // Held by a border it goes on for ever.
    let held = route.iter().any(|f| f.past > tolerance);
    let why = if held {
        Refusal::Leaves
    } else {
        Refusal::Unsettled
    };
    Err(why)
}

/// The cubic through the four points around the place `s` (0 to 1) of an evenly spaced row.
fn on_row(row: &[P3], s: f64) -> P3 {
    let n = row.len() - 1;
    let t = s * n as f64;
    let i = (t as usize).min(n - 1).saturating_sub(1).min(n - 3);
    let x = t - i as f64;
    if x.fract() == 0.0 {
        return row[i + x as usize];
    }
    let w = [
        -(x - 1.0) * (x - 2.0) * (x - 3.0) / 6.0,
        x * (x - 2.0) * (x - 3.0) / 2.0,
        -x * (x - 1.0) * (x - 3.0) / 2.0,
        x * (x - 1.0) * (x - 2.0) / 6.0,
    ];
    std::array::from_fn(|k| (0..4).map(|j| w[j] * row[i + j][k]).sum())
}

/// Doubles the steps until the path no longer changes, and tells its length.
fn settle(surface: &Surface, mut route: Route, tolerance: f64) -> Result<(Route, f64), Refusal> {
    let mut before: Option<Vec<P3>> = None;
    while route.len() <= MOST {
        let mut finer = Vec::with_capacity(2 * route.len());
        for w in route.windows(2) {
            let q = between(w[0].point, w[1].point, 0.5);
            finer.push(w[0]);
            finer.push(surface.foot_near(q, w[0].uv).ok_or(Refusal::Unsettled)?);
        }
        finer.extend(route.last());
        let finer = tight(surface, finer, tolerance)?;
        // The error falls to a quarter with every doubling, of the path and of its length,
        // so two rows tell where it goes.
        let row: Vec<P3> = route
            .iter()
            .zip(finer.iter().step_by(2))
            .map(|(a, b)| between(a.point, b.point, 4.0 / 3.0))
            .collect();
        if let Some(before) = &before {
            let n = (row.len() - 1) as f64;
            let change = row
                .iter()
                .enumerate()
                .map(|(i, p)| apart(*p, on_row(before, i as f64 / n)))
                .fold(0.0, f64::max);
            if change <= 0.2 * tolerance {
                let long = (4.0 * length(&finer) - length(&route)) / 3.0;
                let put = |(p, f): (&P3, &Foot)| surface.foot_near(*p, f.uv);
                let route: Option<Route> =
                    row.iter().zip(finer.iter().step_by(2)).map(put).collect();
                return Ok((route.ok_or(Refusal::Unsettled)?, long));
            }
        }
        before = Some(row);
        route = finer;
    }
    Err(Refusal::Unsettled)
}

/// The cubic through the path, or a line where it is one.
fn curve(surface: &Surface, route: &[Foot], tolerance: f64) -> Result<(Net, f64), Refusal> {
    let (a, b) = (route[0].point, route[route.len() - 1].point);
    let n = route.len() - 1;
    let size = apart(a, b);
    let straight = route.iter().enumerate().all(|(i, f)| {
        let on = between(a, b, i as f64 / n as f64);
        apart(f.point, on) <= 1e-10 * size
    });
    let line = |order: usize| Net {
        order: [order, 1],
        count: [order, 1],
        knots: [
            [vec![0.0; order - 1], vec![1.0; order - 1]].concat(),
            vec![],
        ],
        cvs: (0..order)
            .flat_map(|i| {
                let p = between(a, b, i as f64 / (order - 1) as f64);
                [p[0], p[1], p[2], 1.0]
            })
            .collect(),
    };
    if straight {
        return Ok((line(2), 0.0));
    }
    let row: Vec<P3> = route.iter().map(|f| f.point).collect();
    let place = |s: f64| -> Option<P3> {
        let near = route[(s * n as f64 + 0.5) as usize].uv;
        Some(surface.foot_near(on_row(&row, s), near)?.point)
    };
    // The fit runs over a line whose x is the place along the path.
    let mut along = line(4);
    for (i, p) in along.cvs.chunks_exact_mut(4).enumerate() {
        p.copy_from_slice(&[i as f64 / 3.0, 0.0, 0.0, 1.0]);
    }
    let image = |p: P3| place(p[0].clamp(0.0, 1.0)).unwrap_or([f64::NAN; 3]);
    let made = fit(&along, image, 0.9 * tolerance).map_err(|e| match e {
        crate::mapped_fit::Refusal::Invalid => Refusal::Unsettled,
        crate::mapped_fit::Refusal::TooFine => Refusal::TooFine,
    })?;
    Ok((made.net, made.deviation))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detmath::DetMath;
    use crate::nearest::Nurbs;

    const H: f64 = std::f64::consts::FRAC_1_SQRT_2;
    const PI: f64 = std::f64::consts::PI;
    const TOL: f64 = 1e-4;

    fn net(order: [usize; 2], knots: [Vec<f64>; 2], cvs: Vec<f64>) -> Net {
        Net {
            count: [0, 1].map(|d| knots[d].len() + 2 - order[d]),
            order,
            knots,
            cvs,
        }
    }

    /// z = 0 over [0, 10] x [0, 10], the parameters its x and y.
    fn plane() -> Net {
        let cvs = [[0., 0.], [0., 10.], [10., 0.], [10., 10.]];
        let knots = [vec![0., 10.], vec![0., 10.]];
        net(
            [2, 2],
            knots,
            cvs.iter().flat_map(|p| [p[0], p[1], 0., 1.]).collect(),
        )
    }

    /// A full turn of the profile `(r, z, w)` of degree `order - 1` about the z axis; the
    /// seam at y = 0, x > 0.
    fn turned(order: usize, knots: &[f64], profile: &[[f64; 3]]) -> Net {
        let ring = [
            (1., 0., 1.),
            (1., 1., H),
            (0., 1., 1.),
            (-1., 1., H),
            (-1., 0., 1.),
            (-1., -1., H),
            (0., -1., 1.),
            (1., -1., H),
            (1., 0., 1.),
        ];
        let cvs = ring.iter().flat_map(|(x, y, a)| {
            profile.iter().flat_map(move |[r, z, b]| {
                let w = a * b;
                [x * r * w, y * r * w, z * w, w]
            })
        });
        let around = vec![0., 0., 1., 1., 2., 2., 3., 3., 4., 4.];
        net([3, order], [around, knots.to_vec()], cvs.collect())
    }

    /// Radius 2, z from 0 to 6.
    fn cylinder() -> Net {
        turned(2, &[0., 1.], &[[2., 0., 1.], [2., 6., 1.]])
    }

    /// Radius 2 about the origin, its poles on the z axis.
    fn sphere() -> Net {
        let arc = [
            [0., -2., 1.],
            [2., -2., H],
            [2., 0., 1.],
            [2., 2., H],
            [0., 2., 1.],
        ];
        turned(3, &[0., 0., 1., 1., 2., 2.], &arc)
    }

    /// The tip at the origin, radius 3 at z = 4.
    fn cone() -> Net {
        turned(2, &[0., 1.], &[[0., 0., 1.], [3., 4., 1.]])
    }

    /// A hilly patch over [0, 10] x [0, 10].
    fn hills() -> Net {
        let up = [
            [0., 1., 0., 2., 0.],
            [1., 4., -2., 1., 0.],
            [0., -3., 5., 0., 2.],
            [2., 0., 1., -3., 1.],
            [0., 1., 3., 0., 0.],
        ];
        let knots = vec![0., 0., 0., 1., 2., 2., 2.];
        let cvs = (0..25).flat_map(|i| {
            let (a, b) = (i / 5, i % 5);
            [a as f64 * 2.5, b as f64 * 2.5, up[a][b], 1.]
        });
        net([4, 4], [knots.clone(), knots], cvs.collect())
    }

    fn at(r: f64, angle: f64, z: f64) -> P3 {
        [r * angle.dcos(), r * angle.dsin(), z]
    }

    fn points(c: &Net, many: usize) -> Vec<P3> {
        let n = Nurbs::new(c.order[0], &c.knots[0], &c.cvs, true).unwrap();
        let (a, b) = n.domain();
        (0..=many)
            .map(|i| n.point(a + (b - a) * i as f64 / many as f64))
            .collect()
    }

    fn measured(c: &Net) -> f64 {
        let p = points(c, 20_000);
        p.windows(2).map(|w| apart(w[0], w[1])).sum()
    }

    fn run(srf: &Net, a: P3, b: P3) -> Result<Path, Refusal> {
        let p = shortest(&Surface::new(srf).unwrap(), a, b, TOL)?;
        let on = points(&p.curve, 1);
        assert!(apart(on[0], a) < 1e-9 && apart(on[1], b) < 1e-9, "{on:?}");
        assert!(p.deviation <= TOL);
        let long = measured(&p.curve);
        assert!((long - p.length).abs() < TOL, "{long} {p:?}");
        Ok(p)
    }

    fn close(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-6, "{a} is not {b}");
    }

    #[test]
    fn on_a_plane_it_is_the_exact_line() {
        for (a, b) in [
            ([1., 2., 0.], [8., 3., 0.]),
            ([0., 0., 0.], [0., 10., 0.]), // along its border
            ([0., 0., 0.], [10., 10., 0.]),
        ] {
            let p = run(&plane(), a, b).unwrap();
            assert_eq!((p.curve.order[0], p.curve.count[0]), (2, 2));
            assert_eq!(p.deviation, 0.0);
            close(p.length, apart(a, b));
            assert!(!p.tie);
        }
    }

    #[test]
    fn on_a_cylinder_it_is_the_helix_the_short_way_round() {
        // From 20 degrees to 320 degrees: 60 degrees back, over the seam.
        for (from, to, turn) in [
            (20., 320., -60.),
            (40., 200., 160.),
            (350., 180., -170.),
            (10., 189., 179.),
        ] {
            let r = |d: f64| d * PI / 180.0;
            let (a, b) = (at(2., r(from), 1.), at(2., r(to), 5.));
            let p = run(&cylinder(), a, b).unwrap();
            close(p.length, (r(turn) * 2.0 * r(turn) * 2.0 + 16.0).sqrt());
            assert!(!p.tie);
            for q in points(&p.curve, 300) {
                let s = (q[2] - 1.0) / 4.0;
                let want = at(2., r(from + s * turn), q[2]);
                assert!(apart(q, want) <= 1.2 * TOL, "{q:?} {want:?}");
            }
        }
        // Up the side it is a line, and opposite points have two ways.
        let up = run(&cylinder(), [0., 2., 1.], [0., 2., 5.]).unwrap();
        assert_eq!(up.curve.order[0], 2);
        let tie = run(&cylinder(), [2., 0., 3.], [-2., 0., 3.]).unwrap();
        assert!(tie.tie);
        close(tie.length, 2.0 * PI);
    }

    #[test]
    fn on_a_sphere_it_is_the_great_circle_also_over_a_pole() {
        let s = |a: f64, b: f64| {
            let p = at(2. * a.dcos(), b, 2. * a.dsin());
            [p[0], p[1], p[2]]
        };
        for (a, b) in [
            (s(0.2, 0.3), s(0.9, 2.0)),
            (s(0.9, 1.0), s(1.1, 1.0 + PI)), // through the pole
            (s(0.5, 6.0), s(-0.7, 0.4)),
            (s(0.5, 6.0), [0., 0., 2.]), // ends in it
        ] {
            let p = run(&sphere(), a, b).unwrap();
            let n = unit(cross(a, b));
            let angle = (apart(a, b) / 4.0).dasin() * 2.0;
            close(p.length, 2.0 * angle);
            for q in points(&p.curve, 300) {
                assert!(dot(q, n).abs() <= 1.2 * TOL, "{q:?}");
                assert!((dot(q, q).sqrt() - 2.0).abs() <= 1.2 * TOL);
            }
        }
        assert!(run(&sphere(), [0., 0., 2.], [0., 0., -2.]).unwrap().tie);
    }

    #[test]
    fn on_a_cone_it_is_straight_once_unrolled() {
        // Slant 5 for radius 3: a turn of t is 3/5 t unrolled.
        let (a, b) = (at(3.0, 0.5, 4.0), at(1.5, 2.9, 2.0));
        let t: f64 = 2.4 * 0.6;
        let want = (25.0f64 + 6.25 - 25.0 * t.dcos()).sqrt();
        close(run(&cone(), a, b).unwrap().length, want);
    }

    /// A cone ten thousand times as large, where the steps of the search show: every point of the
    /// path is on the unrolled straight line.
    #[test]
    fn a_large_cone_takes_as_many_steps_as_it_needs() {
        let big = turned(2, &[0., 1.], &[[0., 0., 1.], [3e4, 4e4, 1.]]);
        let (a, b) = (at(3e4, 0.5, 4e4), at(1.5e4, 2.9, 2e4));
        let p = shortest(&Surface::new(&big).unwrap(), a, b, TOL).unwrap();
        let unrolled = |q: P3| {
            let far = dot(q, q).sqrt();
            let t = (q[1].datan2(q[0]) - 0.5) * 0.6;
            [far * t.dcos(), far * t.dsin(), 0.0]
        };
        let (a, b) = (unrolled(a), unrolled(b));
        assert!((p.length - apart(a, b)).abs() < TOL);
        let aside = cross(unit(sub(b, a)), [0., 0., 1.]);
        for q in points(&p.curve, 1000) {
            let off = dot(sub(unrolled(q), a), aside).abs();
            assert!(off <= 1.5 * TOL, "{q:?} {off}");
        }
    }

    /// Steep hills with many ways between them: the same length from either end, and never
    /// longer than the rough ways.
    #[test]
    fn on_steep_hills_both_directions_agree() {
        let up = |i: usize, j: usize| ((i * 7 + j * 13 + i * j * 5) % 11) as f64 * 0.8;
        let knots = [vec![0.; 3], (1..9).map(f64::from).collect(), vec![9.; 3]].concat();
        let cvs = (0..144).flat_map(|k| {
            let (i, j) = (k / 12, k % 12);
            [i as f64 * 2., j as f64 * 2., up(i, j), 1.]
        });
        let surface = Surface::new(&net([4, 4], [knots.clone(), knots], cvs.collect())).unwrap();
        for (a, b) in [
            ([1., 2.], [20., 19.]),
            ([3., 20.], [18., 1.]),
            ([11., 1.], [9., 21.]),
        ] {
            let [a, b] = [a, b].map(|p| surface.foot([p[0], p[1], 4.0]).unwrap());
            let p = shortest(&surface, a.point, b.point, 1e-3).unwrap();
            let q = shortest(&surface, b.point, a.point, 1e-3).unwrap();
            assert!(
                (p.length - q.length).abs() < 1e-5,
                "{} {}",
                p.length,
                q.length
            );
            for (way, _) in routes(&surface, &[a, b]) {
                let long = length(&spread(&surface, &[a, b], &way).unwrap().0);
                assert!(p.length < long * (1.0 + 1e-3), "{} {long}", p.length);
            }
        }
        // As good as it says: a path ten times as exact is that close to it.
        let [a, b] = [[1., 2.], [20., 19.]].map(|p| surface.foot([p[0], p[1], 4.0]).unwrap());
        let way = |tolerance| {
            let p = shortest(&surface, a.point, b.point, tolerance).unwrap();
            points(&p.curve, 500)
        };
        for (p, q) in way(1e-3).iter().zip(way(1e-4)) {
            assert!(apart(*p, q) < 1.3e-3, "{p:?} {q:?}");
        }
    }

    /// Moving the path to either side makes it longer, and its curvature has no part in the
    /// surface.
    #[test]
    fn on_hills_no_way_beside_it_is_shorter() {
        let net = hills();
        let surface = Surface::new(&net).unwrap();
        let on = |x, y| surface.foot([x, y, 1.0]).unwrap().point;
        let p = shortest(&surface, on(1., 2.), on(9., 7.), 1e-6).unwrap();
        let way = points(&p.curve, 400);
        let long = |w: &[P3]| -> f64 { w.windows(2).map(|w| apart(w[0], w[1])).sum() };
        let base = long(&way);
        for (waves, side) in [(1, 0.05), (1, -0.05), (2, 0.05), (3, 0.05), (3, -0.05)] {
            let beside: Vec<P3> = way
                .iter()
                .enumerate()
                .map(|(i, q)| {
                    let (a, b) = (way[i.max(1) - 1], way[(i + 1).min(400)]);
                    let f = surface.foot(*q).unwrap();
                    let out = unit(cross(f.normal, sub(b, a)));
                    let w = side * (f64::from(waves) * PI * i as f64 / 400.0).dsin();
                    surface
                        .foot(std::array::from_fn(|k| q[k] + w * out[k]))
                        .unwrap()
                        .point
                })
                .collect();
            assert!(long(&beside) > base + 1e-4, "{waves} {side}");
        }
        for i in (20..380).step_by(20) {
            let bend: P3 = std::array::from_fn(|k| way[i - 5][k] + way[i + 5][k] - 2.0 * way[i][k]);
            let f = surface.foot(way[i]).unwrap();
            let along = unit(sub(way[i + 5], way[i - 5]));
            let aside = dot(bend, cross(f.normal, along));
            let most = dot(bend, bend).sqrt();
            assert!(
                aside.abs() < 0.03 * most.max(1e-4),
                "{i}: {aside} of {most}"
            );
        }
    }

    fn square(a: f64, b: f64, c: f64, d: f64) -> Vec<Net> {
        let p = [[a, b], [c, b], [c, d], [a, d], [a, b]];
        p.windows(2)
            .map(|w| Net {
                order: [2, 1],
                count: [2, 1],
                knots: [vec![0., 1.], vec![]],
                cvs: vec![w[0][0], w[0][1], 0., 1., w[1][0], w[1][1], 0., 1.],
            })
            .collect()
    }

    #[test]
    fn a_hole_or_a_border_in_the_way_is_refused() {
        let trimmed = |net: &Net, loops: &[Vec<Net>]| Surface::new(net)?.trimmed(loops);
        let holed = trimmed(&plane(), &[square(1., 1., 9., 9.), square(4., 4., 6., 6.)]).unwrap();
        let go = |s: &Surface, a, b| shortest(s, a, b, TOL);
        let (a, b) = ([2., 5., 0.], [8., 5.5, 0.]);
        assert_eq!(go(&holed, a, b), Err(Refusal::Leaves));
        // Beside the hole, and from border to border.
        for (a, b) in [
            ([2., 7., 0.], [8., 6.5, 0.]),
            ([1., 3., 0.], [9., 2., 0.]),
            ([1., 1., 0.], [9., 1., 0.]),
        ] {
            close(go(&holed, a, b).unwrap().length, apart(a, b));
        }
        // A strip far narrower than the net of the whole surface.
        let strip = trimmed(&plane(), &[square(3., 5., 3.05, 9.)]).unwrap();
        let (a, b) = ([3.01, 5., 0.], [3.04, 9., 0.]);
        close(go(&strip, a, b).unwrap().length, apart(a, b));
        // A slanted one, that no point of the net is in.
        let p = [
            [1., 1.02],
            [8.97, 8.5],
            [8.97, 0.],
            [9., 0.],
            [9., 8.56],
            [1., 1.05],
            [1., 1.02],
        ];
        let slanted = p.windows(2).map(|w| Net {
            order: [2, 1],
            count: [2, 1],
            knots: [vec![0., 1.], vec![]],
            cvs: vec![w[0][0], w[0][1], 0., 1., w[1][0], w[1][1], 0., 1.],
        });
        let slanted = trimmed(&plane(), &[slanted.collect()]).unwrap();
        let (a, b) = ([1., 1.03, 0.], [9., 8.55, 0.]);
        close(go(&slanted, a, b).unwrap().length, apart(a, b));
        // Half a ring: the straight way is off it.
        let half = [
            [1., 0., 1.],
            [1., 1., H],
            [0., 1., 1.],
            [-1., 1., H],
            [-1., 0., 1.],
        ];
        let cvs = half.iter().flat_map(|[x, y, w]| {
            [2., 4.]
                .into_iter()
                .flat_map(move |r| [x * r * w, y * r * w, 0., *w])
        });
        let ring = net(
            [3, 2],
            [vec![0., 0., 1., 1., 2., 2.], vec![0., 1.]],
            cvs.collect(),
        );
        let ring = Surface::new(&ring).unwrap();
        assert_eq!(go(&ring, [3., 0., 0.], [-3., 0., 0.]), Err(Refusal::Leaves));
        close(
            go(&ring, [3., 0.1, 0.], [2., 2.5, 0.]).unwrap().length,
            apart([3., 0.1, 0.], [2., 2.5, 0.]),
        );
        // A tube whose lower border rises to z = 5 at 90 degrees: over that rise it is shorter
        // than round the back, where nothing is in the way.
        let mut tube = cylinder();
        tube.cvs[2 * 2 * 4 + 2] = 5.0;
        let tube = Surface::new(&tube).unwrap();
        let (a, b) = (at(2., PI / 6.0, 1.5), at(2., 5.0 * PI / 6.0, 1.5));
        assert_eq!(go(&tube, a, b), Err(Refusal::Leaves));
        let (a, b) = (at(2., -PI / 6.0, 1.5), at(2., -5.0 * PI / 6.0, 1.5));
        close(go(&tube, a, b).unwrap().length, 4.0 * PI / 3.0);
        // A hole on the short side of a cylinder: close round it is the shortest. Where the
        // hole leaves only narrow edges, the way round the back is.
        for (low, high, a, b, back) in [(0.3, 0.7, 0.9, 2.4, false), (0.02, 0.98, 0.3, 3.0, true)] {
            let hole = square(0.8, low, 1.2, high);
            let side = trimmed(&cylinder(), &[square(0., 0., 4., 1.), hole]).unwrap();
            let got = go(&side, at(2., a, 3.), at(2., b, 3.));
            if back {
                let got = got.unwrap();
                close(got.length, 2.0 * (2.0 * PI - (b - a)));
                assert!(!got.tie);
            } else {
                assert_eq!(got, Err(Refusal::Leaves));
            }
        }
    }

    #[test]
    fn unusable_input_is_refused() {
        let s = Surface::new(&plane()).unwrap();
        let a = [1., 1., 0.];
        assert_eq!(shortest(&s, a, a, TOL), Err(Refusal::Same));
        assert_eq!(shortest(&s, a, [f64::NAN; 3], TOL), Err(Refusal::Invalid));
        assert_eq!(shortest(&s, a, [2., 2., 0.], 0.0), Err(Refusal::Invalid));
    }
}
