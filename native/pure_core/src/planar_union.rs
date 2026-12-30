//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! The outline of overlapping triangles in a plane (`MeshOutline`, #1556).
//!
//! 1. A triangle side with a triangle on either side of it cannot be on the outline. What is
//!    left are the sides whose triangles all lie on one side.
//! 2. Those are split where they cross or touch each other; stretches that run together are
//!    one. Walking from piece to piece with the same area on the left goes round every area.
//! 3. Each area is covered by a triangle or not, everywhere alike: one point of it, well
//!    inside, decides.
//! 4. The outline is made of the pieces with a covered area on one side only.
//!
//! The corners of the outline are the given points and the crossings of given sides, not
//! moved. OURS: the whole method. Because each area is decided once, and the outline is read
//! from the areas, rounding can never leave it open.

use crate::detmath::DetMath;
use std::collections::HashMap;

type P2 = [f64; 2];

/// Points this close together, as a part of the whole extent, are one.
const SAME: f64 = 1e-10;
/// The search grid has at most this many cells along each side.
const CELLS: usize = 256;

fn sub(a: P2, b: P2) -> P2 {
    [a[0] - b[0], a[1] - b[1]]
}
fn cross(a: P2, b: P2) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}
fn length(a: P2) -> f64 {
    a[0].dhypot(a[1])
}

/// How far `p` is to the left of the line from `a` to `b`.
fn left_of(a: P2, b: P2, p: P2) -> f64 {
    let d = sub(b, a);
    cross(d, sub(p, a)) / length(d)
}

/// Twice the area of a polygon, positive counterclockwise.
fn area2(p: &[P2]) -> f64 {
    let o = p[0];
    (0..p.len())
        .map(|k| cross(sub(p[k], o), sub(p[(k + 1) % p.len()], o)))
        .sum()
}

/// Points, those within `same` of an earlier one taken as that one.
struct Nodes {
    same: f64,
    at: Vec<P2>,
    cells: HashMap<[i64; 2], Vec<usize>>,
}

impl Nodes {
    fn of(&mut self, p: P2) -> usize {
        let cell = p.map(|x| (x / self.same).floor() as i64);
        for i in -1..=1 {
            for j in -1..=1 {
                let near = self.cells.get(&[cell[0] + i, cell[1] + j]);
                for &n in near.into_iter().flatten() {
                    if length(sub(self.at[n], p)) <= self.same {
                        return n;
                    }
                }
            }
        }
        self.at.push(p);
        self.cells.entry(cell).or_default().push(self.at.len() - 1);
        self.at.len() - 1
    }
}

/// Which items' boxes reach into which cell of the plane.
struct Grid {
    low: P2,
    cell: f64,
    count: [usize; 2],
    items: Vec<Vec<u32>>,
}

impl Grid {
    fn new(low: P2, high: P2, items: usize) -> Self {
        let size = sub(high, low);
        let along = ((items as f64).sqrt() as usize).clamp(1, CELLS);
        let cell = size[0].max(size[1]) / along as f64;
        let count = size.map(|s| ((s / cell) as usize + 1).min(along + 1));
        Self {
            low,
            cell,
            count,
            items: vec![Vec::new(); count[0] * count[1]],
        }
    }

    fn cells(&self, points: &[P2]) -> impl Iterator<Item = usize> + use<> {
        let range = |k: usize| {
            let at =
                |x: f64| (((x - self.low[k]) / self.cell).max(0.0) as usize).min(self.count[k] - 1);
            let least = points.iter().fold(f64::INFINITY, |m, p| m.min(p[k]));
            let most = points.iter().fold(f64::NEG_INFINITY, |m, p| m.max(p[k]));
            at(least)..=at(most)
        };
        let (across, up, row) = (range(0), range(1), self.count[1]);
        across.flat_map(move |i| up.clone().map(move |j| i * row + j))
    }

    fn put(&mut self, item: usize, points: &[P2]) {
        for c in self.cells(points) {
            self.items[c].push(item as u32);
        }
    }

    fn near<'a>(&'a self, points: &[P2]) -> impl Iterator<Item = usize> + 'a {
        let cells = self.cells(points);
        cells.flat_map(|c| self.items[c].iter().map(|k| *k as usize))
    }
}

/// The pieces between nodes: half edge `2k` runs along piece `k`, `2k + 1` back.
struct Pieces {
    at: Vec<P2>,
    ends: Vec<[usize; 2]>,
    /// The half edges that leave each node, counterclockwise.
    leaving: Vec<Vec<usize>>,
    /// The place of each half edge among those that leave its node.
    place: Vec<usize>,
}

impl Pieces {
    fn new(at: Vec<P2>, ends: Vec<[usize; 2]>) -> Self {
        let mut leaving = vec![Vec::new(); at.len()];
        let mut place = vec![0; 2 * ends.len()];
        for (k, [a, b]) in ends.iter().enumerate() {
            leaving[*a].push(2 * k);
            leaving[*b].push(2 * k + 1);
        }
        for (n, all) in leaving.iter_mut().enumerate() {
            let angle = |h: &usize| {
                let d = sub(at[ends[h / 2][1 - h % 2]], at[n]);
                d[1].datan2(d[0])
            };
            all.sort_by(|a, b| angle(a).total_cmp(&angle(b)));
            for (k, h) in all.iter().enumerate() {
                place[*h] = k;
            }
        }
        Self {
            at,
            ends,
            leaving,
            place,
        }
    }

    fn from(&self, h: usize) -> usize {
        self.ends[h / 2][h % 2]
    }

    /// Every loop of the half edges in `keep`, each with the same area on its left.
    fn loops(&self, keep: &[bool]) -> Vec<Vec<usize>> {
        let mut seen: Vec<bool> = keep.iter().map(|k| !k).collect();
        let mut out = Vec::new();
        for start in 0..seen.len() {
            let (mut h, mut round) = (start, Vec::new());
            while !seen[h] {
                seen[h] = true;
                round.push(h);
                let back = h ^ 1;
                let all = &self.leaving[self.from(back)];
                let n = all.len();
                h = (1..=n)
                    .map(|k| all[(self.place[back] + n - k) % n])
                    .find(|k| keep[*k])
                    .unwrap_or(start);
            }
            if !round.is_empty() {
                out.push(round);
            }
        }
        out
    }
}

/// The parts between the nodes on each of `sides`, every stretch once.
fn split(sides: &[[usize; 2]], nodes: &mut Nodes) -> Vec<[usize; 2]> {
    let same = nodes.same;
    let mut on: Vec<Vec<usize>> = sides.iter().map(|s| s.to_vec()).collect();
    let span = |s: [usize; 2], k: usize, at: &[P2]| {
        let (a, b) = (at[s[0]][k], at[s[1]][k]);
        (a.min(b) - same, a.max(b) + same)
    };
    let mut order: Vec<usize> = (0..sides.len()).collect();
    order.sort_by(|a, b| {
        let at = |k: usize| span(sides[k], 0, &nodes.at).0;
        at(*a).total_cmp(&at(*b))
    });
    for (n, &i) in order.iter().enumerate() {
        let (to, up) = (span(sides[i], 0, &nodes.at).1, span(sides[i], 1, &nodes.at));
        for &j in &order[n + 1..] {
            if span(sides[j], 0, &nodes.at).0 > to {
                break;
            }
            let v = span(sides[j], 1, &nodes.at);
            if v.0 > up.1 || v.1 < up.0 {
                continue;
            }
            let [a, b] = sides[i].map(|k| nodes.at[k]);
            let [c, d] = sides[j].map(|k| nodes.at[k]);
            // Ends of the one on the other.
            let lies = |p: P2, a: P2, b: P2| {
                let along = sub(b, a);
                let t = (sub(p, a)[0] * along[0] + sub(p, a)[1] * along[1]) / length(along);
                left_of(a, b, p).abs() <= same && t > 0.0 && t < length(along)
            };
            let mut touches = false;
            for (k, p) in [c, d].into_iter().enumerate() {
                if lies(p, a, b) {
                    on[i].push(sides[j][k]);
                    touches = true;
                }
            }
            for (k, p) in [a, b].into_iter().enumerate() {
                if lies(p, c, d) {
                    on[j].push(sides[i][k]);
                    touches = true;
                }
            }
            if touches || sides[i].iter().any(|k| sides[j].contains(k)) {
                continue;
            }
            let (p, q) = (left_of(c, d, a), left_of(c, d, b));
            let (r, s) = (left_of(a, b, c), left_of(a, b, d));
            if p * q < 0.0 && r * s < 0.0 {
                let t = p / (p - q);
                let x = nodes.of([0, 1].map(|k| a[k] + (b[k] - a[k]) * t));
                on[i].push(x);
                on[j].push(x);
            }
        }
    }
    let mut out = Vec::new();
    for (side, mut on) in sides.iter().zip(on) {
        let away = |n: usize| length(sub(nodes.at[n], nodes.at[side[0]]));
        on.sort_by(|a, b| away(*a).total_cmp(&away(*b)));
        on.dedup();
        out.extend(on.windows(2).map(|w| [w[0].min(w[1]), w[0].max(w[1])]));
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// A point of the area left of the half edge loop `round`: straight in from the middle of
/// one of its longest pieces, halfway to what lies there.
fn inside(pieces: &Pieces, grid: &Grid, round: &[usize]) -> P2 {
    let ends = |h: usize| [pieces.from(h), pieces.from(h ^ 1)].map(|n| pieces.at[n]);
    let size = |h: usize| {
        let [a, b] = ends(h);
        length(sub(b, a))
    };
    let mut longest: Vec<usize> = round.to_vec();
    longest.sort_by(|a, b| size(*b).total_cmp(&size(*a)));
    let mut best = (f64::NEG_INFINITY, [0.0; 2]);
    for &h in longest.iter().take(8) {
        let [a, b] = ends(h);
        let m = [0, 1].map(|k| 0.5 * (a[k] + b[k]));
        let d = sub(b, a).map(|x| x / size(h));
        let n = [-d[1], d[0]];
        // As far as the search grid's cells are wide is deep enough.
        let mut deep = grid.cell;
        let far = [m[0] + n[0] * deep, m[1] + n[1] * deep];
        for k in grid.near(&[m, far]) {
            if k == h / 2 {
                continue;
            }
            let [c, e] = ends(2 * k).map(|p| sub(p, m));
            let (s, t) = (cross(n, c), cross(n, e));
            if (s > 0.0) != (t > 0.0) {
                let c_in = c[0] * n[0] + c[1] * n[1];
                let e_in = e[0] * n[0] + e[1] * n[1];
                let at = c_in + (e_in - c_in) * s / (s - t);
                if at > 0.0 {
                    deep = deep.min(at);
                }
            }
        }
        if deep > best.0 {
            best = (deep, [m[0] + n[0] * 0.5 * deep, m[1] + n[1] * 0.5 * deep]);
        }
    }
    best.1
}

/// The outline of `triangles` taken together, as closed loops of their corners, each given
/// once: outer loops counterclockwise, holes clockwise. Corners on a straight line are left
/// out, and so are loops that are nowhere wider than about `width`.
///
/// `None` for a corner that is not there or not finite.
pub fn outline(points: &[P2], triangles: &[[u32; 3]], width: f64) -> Option<Vec<Vec<P2>>> {
    let (mut low, mut high) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    for i in triangles.iter().flatten() {
        let p = points.get(*i as usize)?;
        for k in 0..2 {
            if !p[k].is_finite() {
                return None;
            }
            low[k] = low[k].min(p[k]);
            high[k] = high[k].max(p[k]);
        }
    }
    let extent = length(sub(high, low));
    if triangles.is_empty() || extent <= 0.0 {
        return Some(Vec::new());
    }
    // Coordinates far from the origin are themselves only so exact.
    let far = [low, high]
        .concat()
        .iter()
        .fold(0.0f64, |m, x| m.max(x.abs()));
    let same = (extent * SAME).max(far * 1e-14);
    let mut nodes = Nodes {
        same,
        at: Vec::new(),
        cells: HashMap::new(),
    };

    // The triangles that cover something, counterclockwise.
    let mut slots: Vec<Option<usize>> = vec![None; points.len()];
    let mut cover: Vec<[usize; 3]> = Vec::new();
    for t in triangles {
        let mut n = t.map(|i| {
            let i = i as usize;
            *slots[i].get_or_insert_with(|| nodes.of(points[i]))
        });
        let p = n.map(|k| nodes.at[k]);
        let double = area2(&p);
        let longest = (0..3).fold(0.0f64, |m, k| m.max(length(sub(p[(k + 1) % 3], p[k]))));
        if double.abs() <= 2.0 * same * longest {
            continue;
        }
        if double < 0.0 {
            n.swap(1, 2);
        }
        cover.push(n);
    }
    let mut sides: HashMap<[usize; 2], u8> = HashMap::new();
    for t in &cover {
        for k in 0..3 {
            let (a, b) = (t[k], t[(k + 1) % 3]);
            *sides.entry([a.min(b), a.max(b)]).or_default() |= if a < b { 1 } else { 2 };
        }
    }
    let mut sides: Vec<[usize; 2]> = (sides.into_iter())
        .filter(|(_, on)| *on != 3)
        .map(|(s, _)| s)
        .collect();
    sides.sort_unstable();

    let ends = split(&sides, &mut nodes);
    let pieces = Pieces::new(nodes.at, ends);
    let mut lines = Grid::new(low, high, pieces.ends.len());
    for (k, e) in pieces.ends.iter().enumerate() {
        lines.put(k, &e.map(|n| pieces.at[n]));
    }
    let mut areas = Grid::new(low, high, cover.len());
    for (k, t) in cover.iter().enumerate() {
        areas.put(k, &t.map(|n| pieces.at[n]));
    }
    let covered = |p: P2| {
        areas.near(&[p]).any(|k| {
            let [a, b, c] = cover[k].map(|n| pieces.at[n]);
            [(a, b), (b, c), (c, a)]
                .iter()
                .all(|(a, b)| left_of(*a, *b, p) >= -same)
        })
    };
    let mut left = vec![false; 2 * pieces.ends.len()];
    for round in pieces.loops(&vec![true; left.len()]) {
        let is = covered(inside(&pieces, &lines, &round));
        round.iter().for_each(|h| left[*h] = is);
    }
    let rim: Vec<bool> = (0..left.len()).map(|h| left[h] && !left[h ^ 1]).collect();
    let mut out = Vec::new();
    for round in pieces.loops(&rim) {
        let all: Vec<P2> = round.iter().map(|h| pieces.at[pieces.from(*h)]).collect();
        let p = corners(&all, same);
        if p.len() < 3 {
            continue;
        }
        let around: f64 = (0..p.len())
            .map(|k| length(sub(p[(k + 1) % p.len()], p[k])))
            .sum();
        if area2(&p).abs() > width.max(2.0 * same) * around {
            out.push(p);
        }
    }
    Some(out)
}

/// The points of a closed loop at which it turns.
fn corners(p: &[P2], same: f64) -> Vec<P2> {
    // The point farthest from the first is a corner; start there.
    let away = |k: &usize| length(sub(p[*k], p[0]));
    let start = (0..p.len())
        .max_by(|a, b| away(a).total_cmp(&away(b)))
        .unwrap_or(0);
    let mut out: Vec<P2> = vec![p[start]];
    // The points left out since the last corner must all stay on the line.
    let mut passed: Vec<P2> = Vec::new();
    for k in 1..=p.len() {
        let next = p[(start + k) % p.len()];
        let last = out[out.len() - 1];
        let straight = |q: &P2| {
            let (d, at) = (sub(next, last), sub(*q, last));
            let along = d[0] * at[0] + d[1] * at[1];
            length(d) > 0.0
                && left_of(last, next, *q).abs() <= same
                && along >= 0.0
                && along <= d[0] * d[0] + d[1] * d[1]
        };
        if !passed.is_empty() && !passed.iter().all(straight) {
            out.push(passed[passed.len() - 1]);
            passed.clear();
        }
        passed.push(next);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two triangles over the box from `a` to `b`, the second wound the other way.
    fn boxed(points: &mut Vec<P2>, triangles: &mut Vec<[u32; 3]>, a: P2, b: P2) {
        let n = points.len() as u32;
        points.extend([a, [b[0], a[1]], b, [a[0], b[1]]]);
        triangles.extend([[n, n + 1, n + 2], [n, n + 3, n + 2]]);
    }

    fn boxes(all: &[(P2, P2)]) -> Vec<Vec<P2>> {
        let (mut p, mut t) = (Vec::new(), Vec::new());
        for (a, b) in all {
            boxed(&mut p, &mut t, *a, *b);
        }
        sorted(outline(&p, &t, 0.0).unwrap())
    }

    /// Each loop from its least corner on; the loops by that corner.
    fn sorted(loops: Vec<Vec<P2>>) -> Vec<Vec<P2>> {
        let mut all: Vec<Vec<P2>> = (loops.into_iter())
            .map(|mut l| {
                let less = |a: &P2, b: &P2| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1]));
                let k = (0..l.len()).min_by(|a, b| less(&l[*a], &l[*b])).unwrap();
                l.rotate_left(k);
                l
            })
            .collect();
        all.sort_by(|a, b| {
            a[0][0]
                .total_cmp(&b[0][0])
                .then(a[0][1].total_cmp(&b[0][1]))
        });
        all
    }

    #[test]
    fn a_box_is_its_four_corners() {
        let want = [[1., 2.], [4., 2.], [4., 7.], [1., 7.]];
        assert_eq!(boxes(&[([1., 2.], [4., 7.])]), [want]);
        // The same twice, as the top and the bottom of a solid box are.
        let twice = [([1., 2.], [4., 7.]), ([1., 2.], [4., 7.])];
        assert_eq!(boxes(&twice), [want]);
    }

    #[test]
    fn overlapping_boxes_are_one_outline_with_exact_crossings() {
        let got = boxes(&[([0., 0.], [4., 4.]), ([3., 1.], [6., 9.])]);
        let want = [
            [0., 0.],
            [4., 0.],
            [4., 1.],
            [6., 1.],
            [6., 9.],
            [3., 9.],
            [3., 4.],
            [0., 4.],
        ];
        assert_eq!(got, [want]);
    }

    #[test]
    fn boxes_side_by_side_join_and_boxes_apart_do_not() {
        // Sides that run together over a part only, with corners inside the other's side.
        let got = boxes(&[([0., 0.], [2., 4.]), ([2., 1.], [5., 3.])]);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].len(), 8);
        // Sides of the same length: one box, no corners left over.
        let got = boxes(&[([0., 0.], [2., 4.]), ([2., 0.], [5., 4.])]);
        assert_eq!(got, [[[0., 0.], [5., 0.], [5., 4.], [0., 4.]]]);
        assert_eq!(
            boxes(&[([0., 0.], [1., 1.]), ([2., 0.], [3., 1.])]).len(),
            2
        );
        // Touching at one corner: two loops, neither crosses itself.
        let got = boxes(&[([0., 0.], [1., 1.]), ([1., 1.], [2., 2.])]);
        assert_eq!(got.iter().map(Vec::len).collect::<Vec<_>>(), [4, 4]);
        // One inside the other adds nothing.
        let got = boxes(&[([0., 0.], [9., 9.]), ([2., 2.], [3., 3.])]);
        assert_eq!(got, [[[0., 0.], [9., 0.], [9., 9.], [0., 9.]]]);
    }

    /// Four boxes round a hole with an island in it.
    #[test]
    fn a_hole_runs_clockwise_and_an_island_in_it_is_a_loop_of_its_own() {
        let frame = [
            ([0., 0.], [9., 2.]),
            ([0., 7.], [9., 9.]),
            ([0., 0.], [2., 9.]),
            ([7., 0.], [9., 9.]),
        ];
        let got = boxes(&frame);
        let areas: Vec<f64> = got.iter().map(|l| area2(l) / 2.0).collect();
        assert_eq!(areas, [81.0, -25.0]);
        let island = [&frame[..], &[([4., 4.], [5., 5.])]].concat();
        let areas: Vec<f64> = boxes(&island).iter().map(|l| area2(l) / 2.0).collect();
        assert_eq!(areas, [81.0, -25.0, 1.0]);
    }

    /// Many thin triangles turned about one point, a star with a round rim of tips.
    #[test]
    fn many_overlapping_triangles_give_one_closed_outline() {
        let (mut p, mut t) = (Vec::new(), Vec::new());
        let n = 60;
        for k in 0..n {
            let a = std::f64::consts::TAU * f64::from(k) / f64::from(n);
            for (r, turn) in [(3.0, 0.0), (1.0, 2.0), (1.0, 4.0)] {
                let (sin, cos) = (a + turn).dsin_cos();
                p.push([r * cos + 100.0, r * sin - 50.0]);
            }
            t.push([3 * k, 3 * k + 1, 3 * k + 2]);
        }
        let got = outline(&p, &t, 0.0).unwrap();
        assert_eq!(got.len(), 1);
        // A tip and a notch for each.
        assert_eq!(got[0].len(), 2 * n as usize);
        // The area again, by counting the points of a raster in any triangle.
        let hit = |q: P2| {
            t.iter().any(|t| {
                let c = t.map(|i| p[i as usize]);
                (0..3).all(|k| left_of(c[k], c[(k + 1) % 3], q) >= 0.0)
            })
        };
        let m = 200;
        let step = 6.0 / f64::from(m);
        let inside = (0..m * m)
            .filter(|k| {
                let at = |i: i32| (f64::from(i) + 0.5) * step - 3.0;
                hit([at(k / m) + 100.0, at(k % m) - 50.0])
            })
            .count();
        let raster = inside as f64 * step * step;
        assert!((area2(&got[0]) / 2.0 - raster).abs() < 0.05);
    }

    /// The gap between two faces that were meshed apart is no hole once `width` covers it.
    #[test]
    fn slits_narrower_than_the_width_are_no_holes() {
        let p = [
            [0., 0.],
            [4., 0.],
            [4., 4.],
            [0., 4.],
            [1., 1.],
            [3., 3.],
            [2.001, 2.],
            [2., 2.001],
        ];
        // A square of two halves; a stretch of their common side bends apart in the middle.
        let half = [[0, 1, 4], [1, 6, 4], [1, 5, 6], [1, 2, 5]];
        let other = [[2, 3, 5], [3, 7, 5], [3, 4, 7], [3, 0, 4]];
        let t = [half, other].concat();
        assert_eq!(outline(&p, &t, 0.0).unwrap().len(), 2);
        let got = outline(&p, &t, 0.001).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(area2(&got[0]), 32.0);
    }

    #[test]
    fn nothing_and_what_is_seen_edge_on_have_no_outline() {
        assert_eq!(outline(&[], &[], 0.0).unwrap(), Vec::<Vec<P2>>::new());
        let line = [[0., 0.], [1., 0.], [3., 0.]];
        assert!(outline(&line, &[[0, 1, 2]], 0.0).unwrap().is_empty());
        assert!(outline(&line[..1], &[[0, 0, 0]], 0.0).unwrap().is_empty());
        assert_eq!(outline(&line, &[[0, 1, 3]], 0.0), None);
        let bad = [[0., 0.], [1., 0.], [f64::NAN, 1.]];
        assert_eq!(outline(&bad, &[[0, 1, 2]], 0.0), None);
    }
}
