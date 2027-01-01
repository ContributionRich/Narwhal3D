//! SPDX-License-Identifier: GPL-3.0-or-later
//! DrapePt (#1771): where the parallel rays of a grid first meet surfaces and meshes.
//! Drape (#1770): the degree-3 surface through such points ([`drape`]).
//!
//! A surface is never faceted. Its Bezier patches are halved, and every part whose control
//! points show that the ray passes beside it is dropped (the convex hull property), so no
//! meeting is overlooked; what is left is solved on the surface itself by Newton steps until
//! they stop improving. The trims are the curves in the surface's parameter plane, tested
//! by the same halving. A mesh is met on its flat triangles.
//!
//! OURS: a ray within the tolerance of a border (or within 1e-4 of the size of the face or
//! triangle, where that is less) counts as meeting it, so a ray on the common edge of two
//! faces does not fall between them; elsewhere only rounding is allowed for. A surface or triangle seen exactly
//! edge-on is not met.
use crate::print2d::nurbs_bezier_points;
use crate::project_ops::NurbsSurfaceData;
use crate::srf_pt_grid::{open_lines, GridSurface};

type P3 = [f64; 3];
type H = [f64; 4];

fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn norm(a: P3) -> f64 {
    dot(a, a).sqrt()
}

/// The unit axes of a parallel view: right, up and into the view.
#[derive(Clone, Copy, Debug)]
pub struct Frame(pub [P3; 3]);

impl Frame {
    /// `p` as (right, up, depth).
    pub fn local(&self, p: P3) -> P3 {
        self.0.map(|x| dot(x, p))
    }

    pub fn world(&self, q: P3) -> P3 {
        std::array::from_fn(|k| (0..3).map(|i| q[i] * self.0[i][k]).sum())
    }
}

/// The rays: `count` places from `start` (right, up), `step` apart.
#[derive(Clone, Copy, Debug)]
pub struct Grid {
    pub start: [f64; 2],
    pub step: [f64; 2],
    pub count: [usize; 2],
}

impl Grid {
    /// The grid over the rectangle between two corners, both on it when `spacing` divides
    /// the sides. `None` when a side or the spacing is nothing or not finite.
    pub fn over(a: [f64; 2], b: [f64; 2], spacing: f64) -> Option<Grid> {
        if !(spacing.is_finite() && spacing > 0.0) {
            return None;
        }
        let mut g = Grid {
            start: a,
            step: [spacing; 2],
            count: [0; 2],
        };
        for k in 0..2 {
            let side = b[k] - a[k];
            if !side.is_finite() || side.abs() <= 1e-12 * (1.0 + a[k].abs()) {
                return None;
            }
            // Rounding must not take the far side away.
            let n = side.abs() / spacing;
            g.count[k] = ((n * (1.0 + 1e-12) + 1e-9).floor() as usize).saturating_add(1);
            g.step[k] = spacing * side.signum();
        }
        Some(g)
    }

    /// The grid that covers the whole rectangle between two corners, from its lower left
    /// one, with even steps of at most `spacing` and at least three of them each way.
    pub fn covering(a: [f64; 2], b: [f64; 2], spacing: f64) -> Option<Grid> {
        let [lo, hi] = [f64::min, f64::max].map(|m| [m(a[0], b[0]), m(a[1], b[1])]);
        Grid::over(lo, hi, spacing)?;
        let mut g = Grid {
            start: lo,
            step: [0.0; 2],
            count: [0; 2],
        };
        for k in 0..2 {
            let side = hi[k] - lo[k];
            // Rounding must not add a step.
            let steps = (side / spacing * (1.0 - 1e-12) - 1e-9).ceil().max(3.0);
            g.count[k] = (steps as usize).saturating_add(1);
            g.step[k] = side / steps;
        }
        Some(g)
    }

    /// The grid of `count` places each way, evenly from one corner to the other, both on
    /// it. `None` when a side is nothing or not finite, or a count is below two.
    pub fn counted(a: [f64; 2], b: [f64; 2], count: [usize; 2]) -> Option<Grid> {
        Grid::over(a, b, 1.0)?;
        if count.iter().any(|&n| n < 2) {
            return None;
        }
        Some(Grid {
            start: a,
            step: std::array::from_fn(|k| (b[k] - a[k]) / (count[k] - 1) as f64),
            count,
        })
    }

    /// The same places and those midway between them.
    pub fn halved(&self) -> Grid {
        Grid {
            start: self.start,
            step: self.step.map(|x| 0.5 * x),
            count: self.count.map(|n| 2 * n - 1),
        }
    }

    pub fn total(&self) -> usize {
        self.count[0].saturating_mul(self.count[1])
    }

    pub fn at(&self, i: usize, j: usize) -> [f64; 2] {
        [
            self.start[0] + self.step[0] * i as f64,
            self.start[1] + self.step[1] * j as f64,
        ]
    }

    /// The places along direction `k` between `lo` and `hi`.
    fn within(&self, k: usize, lo: f64, hi: f64) -> std::ops::Range<usize> {
        let at = |x: f64| (x - self.start[k]) / self.step[k];
        let (p, q) = (at(lo), at(hi));
        let first = (p.min(q) - 1e-6).ceil().max(0.0);
        let end = (p.max(q) + 1e-6).floor() + 1.0;
        // A cast takes a negative or a huge number to the nearest end.
        (first as usize)..(end as usize).min(self.count[k])
    }
}

/// The least and the greatest of the projected control points.
fn hull(c: &[H]) -> (P3, P3) {
    let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
    for h in c {
        for k in 0..3 {
            let x = h[k] / h[3];
            lo[k] = lo[k].min(x);
            hi[k] = hi[k].max(x);
        }
    }
    (lo, hi)
}

/// Both halves of a Bezier curve given by its homogeneous points.
fn halves(c: &[H]) -> (Vec<H>, Vec<H>) {
    let mut row = c.to_vec();
    let (mut left, mut right) = (vec![row[0]], vec![row[row.len() - 1]]);
    while row.len() > 1 {
        row = row
            .windows(2)
            .map(|w| std::array::from_fn(|k| 0.5 * (w[0][k] + w[1][k])))
            .collect();
        left.push(row[0]);
        right.push(row[row.len() - 1]);
    }
    right.reverse();
    (left, right)
}

/// A Bezier patch: its points, `n[0]` rows of `n[1]`, in the view's axes, and its place in
/// the surface's parameters.
#[derive(Clone, Debug)]
struct Patch {
    n: [usize; 2],
    c: Vec<H>,
    range: [[f64; 2]; 2],
    lo: P3,
    hi: P3,
}

impl Patch {
    fn new(n: [usize; 2], c: Vec<H>, range: [[f64; 2]; 2]) -> Patch {
        let (lo, hi) = hull(&c);
        Patch {
            n,
            c,
            range,
            lo,
            hi,
        }
    }

    fn may_meet(&self, q: [f64; 2], tol: f64) -> bool {
        (0..2).all(|k| self.lo[k] - tol <= q[k] && q[k] <= self.hi[k] + tol)
    }

    /// How far the patch reaches across the ray.
    fn across(&self) -> f64 {
        (self.hi[0] - self.lo[0]).max(self.hi[1] - self.lo[1])
    }

    fn line(&self, dir: usize, k: usize) -> Vec<H> {
        match dir {
            0 => (0..self.n[0]).map(|i| self.c[i * self.n[1] + k]).collect(),
            _ => self.c[k * self.n[1]..(k + 1) * self.n[1]].to_vec(),
        }
    }

    /// How far the patch reaches across the ray along parameter `dir`.
    fn reach(&self, dir: usize) -> f64 {
        (0..self.n[1 - dir]).fold(0.0, |far: f64, k| {
            let (lo, hi) = hull(&self.line(dir, k));
            far.max(hi[0] - lo[0]).max(hi[1] - lo[1])
        })
    }

    fn split(&self) -> [Patch; 2] {
        let dir = usize::from(self.reach(1) > self.reach(0));
        let (rows, m) = (self.n[1 - dir], self.n[dir]);
        let mut parts = [self.c.clone(), self.c.clone()];
        for k in 0..rows {
            let (a, b) = halves(&self.line(dir, k));
            for (part, half) in parts.iter_mut().zip([a, b]) {
                for (i, h) in half.into_iter().enumerate().take(m) {
                    let at = if dir == 0 {
                        i * self.n[1] + k
                    } else {
                        k * self.n[1] + i
                    };
                    part[at] = h;
                }
            }
        }
        let [a, b] = self.range[dir];
        let middle = 0.5 * (a + b);
        let [left, right] = parts;
        [(left, [a, middle]), (right, [middle, b])].map(|(c, r)| {
            let mut range = self.range;
            range[dir] = r;
            Patch::new(self.n, c, range)
        })
    }
}

/// A trim curve in the surface's parameter plane: order, openNURBS knots, homogeneous
/// points.
pub type Trim<'a> = (usize, &'a [f64], &'a [f64]);

/// A trimmed surface made ready for the rays of one view.
pub struct Face<'a> {
    surface: &'a NurbsSurfaceData<'a>,
    frame: Frame,
    patches: Vec<Patch>,
    /// The Bezier spans of every loop; empty: untrimmed.
    trims: Vec<Vec<H>>,
    lo: P3,
    hi: P3,
    /// How near a border counts as on it, and how near the ray a point has to be.
    tol: f64,
    fine: f64,
}

/// The Bezier spans of a curve, `degree + 1` homogeneous points each.
fn spans(order: usize, knots: &[f64], cvs: &[f64]) -> Option<Vec<Vec<H>>> {
    if cvs.chunks_exact(4).any(|h| h[3].is_nan() || h[3] <= 0.0) {
        return None;
    }
    let flat = nurbs_bezier_points(order, knots, cvs)?;
    let points: Vec<H> = flat
        .chunks_exact(4)
        .map(|h| [h[0], h[1], h[2], h[3]])
        .collect();
    let p = order - 1;
    if points.len() < order || !(points.len() - 1).is_multiple_of(p) {
        return None;
    }
    Some(
        (0..(points.len() - 1) / p)
            .map(|s| points[s * p..=(s + 1) * p].to_vec())
            .collect(),
    )
}

/// The ends of the Bezier spans of a knot vector (with its two outermost knots).
fn breaks(full: &[f64], degree: usize, count: usize) -> Vec<f64> {
    let (a, b) = (full[degree], full[count]);
    let mut k: Vec<f64> = (full.iter().copied())
        .filter(|&t| t >= a && t <= b)
        .collect();
    k.dedup();
    k
}

impl<'a> Face<'a> {
    /// `loops`: every loop, outer and inner, as its trims in order (none: untrimmed).
    /// `None` when the data is no surface that can be evaluated.
    pub fn new(
        frame: Frame,
        surface: &'a NurbsSurfaceData<'a>,
        loops: &[Vec<Trim<'_>>],
        tol: f64,
    ) -> Option<Face<'a>> {
        let s = surface;
        let (du, dv) = (s.degree_u, s.degree_v);
        if du == 0 || dv == 0 {
            return None;
        }
        let inner = |full: &[f64]| full[1..full.len() - 1].to_vec();
        let (ku, kv) = (inner(&s.full_knots_u), inner(&s.full_knots_v));
        let (bu, bv) = (
            breaks(&s.full_knots_u, du, s.cv_u),
            breaks(&s.full_knots_v, dv, s.cv_v),
        );
        // Every column along u, then every row of those along v.
        let mut columns = Vec::new();
        for j in 0..s.cv_v {
            let column: Vec<f64> = (0..s.cv_u)
                .flat_map(|i| {
                    let h = &s.cvs[4 * (i * s.cv_v + j)..][..4];
                    let q = frame.local([h[0], h[1], h[2]]);
                    [q[0] * h[3], q[1] * h[3], q[2] * h[3], h[3]]
                })
                .collect();
            let made = nurbs_bezier_points(du + 1, &ku, &column)?;
            if made.len() != 4 * (du * (bu.len() - 1) + 1) {
                return None;
            }
            columns.push(made);
        }
        let rows = du * (bu.len() - 1) + 1;
        let mut full: Vec<Vec<f64>> = Vec::with_capacity(rows);
        for i in 0..rows {
            let row: Vec<f64> = columns
                .iter()
                .flat_map(|c| c[4 * i..4 * i + 4].to_vec())
                .collect();
            let made = nurbs_bezier_points(dv + 1, &kv, &row)?;
            if made.len() != 4 * (dv * (bv.len() - 1) + 1) {
                return None;
            }
            full.push(made);
        }
        let mut patches = Vec::new();
        for (a, u) in bu.windows(2).enumerate() {
            for (b, v) in bv.windows(2).enumerate() {
                let mut c = Vec::with_capacity((du + 1) * (dv + 1));
                for row in &full[a * du..=(a + 1) * du] {
                    let part = &row[4 * b * dv..4 * ((b + 1) * dv + 1)];
                    c.extend(part.chunks_exact(4).map(|h| [h[0], h[1], h[2], h[3]]));
                }
                patches.push(Patch::new(
                    [du + 1, dv + 1],
                    c,
                    [[u[0], u[1]], [v[0], v[1]]],
                ));
            }
        }
        let mut trims = Vec::new();
        for ring in loops {
            let mut parts = Vec::new();
            for &(order, knots, cvs) in ring {
                parts.extend(spans(order, knots, cvs)?);
            }
            // The ends of two trims may differ by rounding: close the loop all the same.
            for k in 0..parts.len() {
                let end = *parts[k].last()?;
                let next = parts[(k + 1) % parts.len()][0];
                trims.push(vec![end, next]);
            }
            trims.extend(parts);
        }
        let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        for p in &patches {
            for k in 0..3 {
                lo[k] = lo[k].min(p.lo[k]);
                hi[k] = hi[k].max(p.hi[k]);
            }
        }
        let size = (hi[0] - lo[0]).max(hi[1] - lo[1]);
        let far = (0..3).fold(1.0, |m: f64, k| m.max(lo[k].abs()).max(hi[k].abs()));
        let fine = 1e-12 * far;
        Some(Face {
            surface,
            frame,
            patches,
            trims,
            lo,
            hi,
            tol: tol.min(1e-4 * size).max(fine),
            fine,
        })
    }

    /// The parameters near `(u, v)` where the surface is on the ray, and the point there.
    fn solve(&self, q: [f64; 2], mut u: f64, mut v: f64) -> Option<([f64; 2], P3, [f64; 2])> {
        let [x, y, _] = self.frame.0;
        let (u0, u1) = self.surface.domain_u();
        let (v0, v1) = self.surface.domain_v();
        let mut best: Option<(f64, [f64; 2], P3, [f64; 2])> = None;
        for _ in 0..60 {
            let (p, su, sv) = self.surface.eval_with_derivs(u, v);
            let (f, g) = (dot(p, x) - q[0], dot(p, y) - q[1]);
            let off = (f * f + g * g).sqrt();
            // Converged when rounding, not the step, decides.
            if best.is_some_and(|b| off >= b.0 && b.0 <= self.fine) {
                break;
            }
            if best.is_none_or(|b| off < b.0) {
                best = Some((off, [u, v], p, [norm(su), norm(sv)]));
            }
            let (a, b, c, d) = (dot(su, x), dot(sv, x), dot(su, y), dot(sv, y));
            let det = a * d - b * c;
            let step = [(b * g - d * f) / det, (c * f - a * g) / det];
            if off == 0.0 || !step.iter().all(|s| s.is_finite()) {
                break;
            }
            u = (u + step[0]).clamp(u0, u1);
            v = (v + step[1]).clamp(v0, v1);
        }
        // On the surface's own border the ray may pass beside it by the tolerance.
        let border = |at: [f64; 2]| at[0] == u0 || at[0] == u1 || at[1] == v0 || at[1] == v1;
        best.filter(|b| b.0 <= self.fine || b.0 <= self.tol && border(b.1))
            .map(|(_, at, p, speed)| (at, p, speed))
    }

    /// Whether the parameters lie on the face or within the tolerance of its border.
    fn inside(&self, at: [f64; 2], speed: [f64; 2]) -> bool {
        if self.trims.is_empty() {
            return true;
        }
        // The tolerance in each parameter; where the surface stands still, all of it.
        let (u0, u1) = self.surface.domain_u();
        let (v0, v1) = self.surface.domain_v();
        let near = [
            (self.tol / speed[0]).min(u1 - u0),
            (self.tol / speed[1]).min(v1 - v0),
        ];
        let mut odd = false;
        let mut stack: Vec<(Vec<H>, u32)> = Vec::new();
        for span in &self.trims {
            stack.push((span.clone(), 0));
            while let Some((c, depth)) = stack.pop() {
                let (lo, hi) = hull(&c);
                let x = [(lo[0] - at[0]) / near[0], (hi[0] - at[0]) / near[0]];
                let y = [(lo[1] - at[1]) / near[1], (hi[1] - at[1]) / near[1]];
                if x[0] <= 1.0 && x[1] >= -1.0 && y[0] <= 1.0 && y[1] >= -1.0 {
                    if depth > 60 || x[0] >= -1.0 && x[1] <= 1.0 && y[0] >= -1.0 && y[1] <= 1.0 {
                        return true;
                    }
                } else if y[0] > 0.0 || y[1] <= 0.0 || x[1] < 0.0 {
                    continue;
                } else if x[0] > 0.0 {
                    let above = |h: &H| h[1] / h[3] > at[1];
                    odd ^= above(&c[0]) != above(&c[c.len() - 1]);
                    continue;
                }
                let (a, b) = halves(&c);
                stack.push((a, depth + 1));
                stack.push((b, depth + 1));
            }
        }
        odd
    }

    /// The first point of the face on the ray at `q` (right, up) that is nearer than
    /// `before`, with its depth.
    pub fn first(&self, q: [f64; 2], before: f64) -> Option<(f64, P3)> {
        let mut best: Option<(f64, P3)> = None;
        let small = 1e-3 * (self.hi[0] - self.lo[0]).max(self.hi[1] - self.lo[1]);
        let mut stack: Vec<Patch> = (self.patches.iter())
            .filter(|p| p.may_meet(q, self.tol))
            .cloned()
            .collect();
        stack.sort_by(|a, b| b.lo[2].total_cmp(&a.lo[2]));
        while let Some(p) = stack.pop() {
            if p.lo[2] >= best.map_or(before, |b| b.0) {
                continue;
            }
            let across = p.across();
            if across <= small || across <= self.tol {
                let [[u0, u1], [v0, v1]] = p.range;
                let (w, h) = (u1 - u0, v1 - v0);
                let met = self
                    .solve(q, 0.5 * (u0 + u1), 0.5 * (v0 + v1))
                    .filter(|(at, _, _)| {
                        // Another patch finds what lies farther away.
                        (u0 - w..=u1 + w).contains(&at[0]) && (v0 - h..=v1 + h).contains(&at[1])
                    });
                if let Some((at, point, speed)) = met {
                    let depth = dot(point, self.frame.0[2]);
                    if depth < best.map_or(before, |b| b.0) && self.inside(at, speed) {
                        best = Some((depth, point));
                    }
                    continue;
                }
                if across <= self.tol {
                    continue;
                }
            }
            let mut parts = p.split();
            if parts[0].lo[2] < parts[1].lo[2] {
                parts.swap(0, 1);
            }
            stack.extend(parts.into_iter().filter(|p| p.may_meet(q, self.tol)));
        }
        best
    }
}

/// The depth at which the ray at `q` meets a triangle given in the view's axes.
fn triangle(t: [P3; 3], q: [f64; 2], tol: f64) -> Option<f64> {
    let turn =
        |a: P3, b: P3, c: [f64; 2]| (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
    let side = |a: P3, b: P3| {
        let (x, y) = (b[0] - a[0], b[1] - a[1]);
        (x * x + y * y).sqrt()
    };
    let [a, b, c] = t;
    let area = turn(a, b, [c[0], c[1]]);
    let sides = [side(b, c), side(c, a), side(a, b)];
    let longest = sides[0].max(sides[1]).max(sides[2]);
    if area.is_nan() || area.abs() <= 1e-12 * longest * longest {
        return None;
    }
    let tol = tol.min(1e-4 * longest);
    let parts = [turn(b, c, q), turn(c, a, q), turn(a, b, q)].map(|x| x * area.signum());
    if (0..3).any(|k| parts[k] < -tol * sides[k]) {
        return None;
    }
    let parts = parts.map(|x| x.max(0.0));
    let sum: f64 = parts.iter().sum();
    Some((0..3).map(|k| parts[k] * t[k][2]).sum::<f64>() / sum)
}

/// For each ray, a row (along `right`) at a time, the first point it meets; `None` where it
/// meets nothing. `meshes`: vertices and triangles.
pub fn first_points(
    frame: Frame,
    grid: &Grid,
    faces: &[Face<'_>],
    meshes: &[(&[P3], &[[u32; 3]])],
    tol: f64,
) -> Vec<Option<P3>> {
    let mut best: Vec<(f64, Option<P3>)> = vec![(f64::INFINITY, None); grid.total()];
    for (vertices, triangles) in meshes {
        let v: Vec<P3> = vertices.iter().map(|p| frame.local(*p)).collect();
        for t in *triangles {
            if t.iter().any(|&k| k as usize >= v.len()) {
                continue;
            }
            let t = t.map(|k| v[k as usize]);
            let range = |k: usize| {
                let lo = t[0][k].min(t[1][k]).min(t[2][k]);
                let hi = t[0][k].max(t[1][k]).max(t[2][k]);
                grid.within(k, lo - tol, hi + tol)
            };
            for j in range(1) {
                for i in range(0) {
                    let q = grid.at(i, j);
                    let b = &mut best[j * grid.count[0] + i];
                    if let Some(d) = triangle(t, q, tol).filter(|d| *d < b.0) {
                        *b = (d, Some(frame.world([q[0], q[1], d])));
                    }
                }
            }
        }
    }
    for f in faces {
        for j in grid.within(1, f.lo[1] - tol, f.hi[1] + tol) {
            for i in grid.within(0, f.lo[0] - tol, f.hi[0] + tol) {
                let b = &mut best[j * grid.count[0] + i];
                if let Some((d, p)) = f.first(grid.at(i, j), b.0) {
                    *b = (d, Some(p));
                }
            }
        }
    }
    best.into_iter().map(|b| b.1).collect()
}

/// What [`drape`] makes.
#[derive(Clone, Debug, PartialEq)]
pub struct Drape {
    /// Degree 3 both ways, U along `right` and V along `up`, so its normal looks at the
    /// viewer; the parameters are lengths.
    pub surface: GridSurface,
    /// The greatest distance along the view between the surface and what the rays met, at
    /// the points of the grid and midway between them.
    pub deviation: f64,
    /// Points of the grid at the depth `floor`, for want of an object nearer than it.
    pub missed: usize,
}

/// The cubic surface that passes through the first meeting of every ray of `grid`, and is at
/// the depth `floor` where a ray meets nothing nearer. `seen`: what the rays of
/// `grid.halved()` meet ([`first_points`]). `None` when no ray of `grid` meets anything
/// nearer, or the surface cannot be solved.
///
/// The places are evenly spaced, so the surface is a height field over the rectangle: right
/// and up change linearly with U and V, and only the depth is a true cubic interpolation.
pub fn drape(frame: Frame, grid: &Grid, seen: &[Option<P3>], floor: f64) -> Option<Drape> {
    let half = grid.halved();
    if seen.len() != half.total() || grid.count.iter().any(|&n| n < 4) || !floor.is_finite() {
        return None;
    }
    let slack = 1e-9 * (1.0 + floor.abs());
    let depth: Vec<Option<f64>> = (seen.iter())
        .map(|p| p.map(|p| frame.local(p)[2]).filter(|d| *d <= floor + slack))
        .collect();
    let [nu, nv] = grid.count;
    let met = |i: usize, j: usize| depth[2 * j * half.count[0] + 2 * i];
    let missed = (0..nv)
        .flat_map(|j| (0..nu).map(move |i| (i, j)))
        .filter(|&(i, j)| met(i, j).is_none())
        .count();
    if missed == nu * nv {
        return None;
    }
    let rows: Vec<Vec<P3>> = (0..nv)
        .map(|j| {
            (0..nu)
                .map(|i| {
                    let [x, y] = grid.at(i, j);
                    [x, y, met(i, j).unwrap_or(floor)]
                })
                .collect()
        })
        .collect();
    let params = [0, 1].map(|k| -> Vec<f64> {
        (0..grid.count[k])
            .map(|i| grid.step[k] * i as f64)
            .collect()
    });
    let (ku, along) = open_lines(rows, &params[0], 3).ok()?;
    let columns: Vec<Vec<P3>> = (0..nu)
        .map(|i| along.iter().map(|l| l[i]).collect())
        .collect();
    let (kv, poles) = open_lines(columns, &params[1], 3).ok()?;
    let mut surface = GridSurface {
        degree: [3, 3],
        count: grid.count,
        knots: [ku, kv],
        poles: poles.concat(),
        params,
    };
    let mut deviation = 0.0f64;
    for j in 0..half.count[1] {
        for i in 0..half.count[0] {
            if let Some(d) = depth[j * half.count[0] + i] {
                let at = surface.point(half.step[0] * i as f64, half.step[1] * j as f64);
                deviation = deviation.max((at[2] - d).abs());
            }
        }
    }
    for p in &mut surface.poles {
        *p = frame.world(*p);
    }
    Some(Drape {
        surface,
        deviation,
        missed,
    })
}

// ---------------------------------------------------------------------------
// Drape Patch to Scan: one single-span patch laid straight down onto a scan.
// The patch's control net is a quad grid; every CV may only move along one
// direction (the caller's drape direction), so the patch keeps its plan
// view. Every surface point is a fixed mix of CVs, so the fit is linear:
// minimise sum_k w_k (S_k t - h_k)^2 + smoothness * fairness(t) over the CV
// heights t, where S_k are the patch's basis weights at sample k, h_k the
// scan's height under the sample (plus clearance, caller's raycast), and
// w_k carries (n . up)^2 turning the height difference into a distance
// along the scan's normal. Robust weights (re-solved a few times) let go of
// panel gaps; one-sided Drape pushes the patch up where it dips into the
// scan and only lightly pulls it down where it stands above it, so it
// bridges gaps instead of diving in.
// ---------------------------------------------------------------------------

/// One sample of the scan under the patch: parameters `(u, v)` on the
/// patch, the target displacement `height` along the drape direction (scan
/// height less the laid-out sample's height, clearance included by the
/// caller), and `cos_up`, the scan normal's component along the drape
/// direction there (the caller signs it positive toward the viewer side).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrapeSample {
    pub u: f64,
    pub v: f64,
    pub height: f64,
    pub cos_up: f64,
}

/// Knobs of [`drape_patch`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrapeOptions {
    /// Fairness weight against the second differences of the CV heights.
    pub smoothness: f64,
    /// One-sided sheet behaviour (bridge gaps instead of diving in).
    pub drape: bool,
    /// Weight kept where the patch stands above the scan when draping.
    pub drape_slack: f64,
    /// Robust reweighting rounds (the first solve is unweighted-robust).
    pub iterations: usize,
    /// Scene size for the robust scale floor.
    pub reach: f64,
}

impl Default for DrapeOptions {
    fn default() -> Self {
        DrapeOptions {
            smoothness: 0.01,
            drape: false,
            drape_slack: 0.01,
            iterations: 6,
            reach: 1.0,
        }
    }
}

/// CV height displacements of a draped patch, row-major over (u index,
/// v index): entry `i * counts[1] + j` adds along the drape direction to
/// the laid-out CV (i, j).
#[derive(Clone, Debug, PartialEq)]
pub struct DrapePatch {
    pub heights: Vec<f64>,
    pub counts: [usize; 2],
}

fn drape_bernstein(degree: usize, u: f64) -> Vec<f64> {
    let mut binom = 1.0f64;
    (0..=degree)
        .map(|k| {
            if k > 0 {
                binom = binom * (degree - k + 1) as f64 / k as f64;
            }
            binom * u.powi(k as i32) * (1.0 - u).powi((degree - k) as i32)
        })
        .collect()
}

#[allow(clippy::needless_range_loop)]
fn drape_solve(a: &[Vec<f64>], b: &[f64]) -> Option<Vec<f64>> {
    let n = b.len();
    if n == 0 || a.len() != n || a.iter().any(|r| r.len() != n) {
        return None;
    }
    let mut m: Vec<Vec<f64>> = a.to_vec();
    let mut x = b.to_vec();
    for c in 0..n {
        let piv = (c..n).max_by(|&i, &j| {
            m[i][c]
                .abs()
                .partial_cmp(&m[j][c].abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        })?;
        if m[piv][c] == 0.0 || !m[piv][c].is_finite() {
            return None;
        }
        m.swap(c, piv);
        x.swap(c, piv);
        for r in (c + 1)..n {
            let f = m[r][c] / m[c][c];
            if f == 0.0 {
                continue;
            }
            for k in c..n {
                m[r][k] -= f * m[c][k];
            }
            x[r] -= f * x[c];
        }
    }
    let mut out = vec![0.0; n];
    for i in (0..n).rev() {
        let mut s = x[i];
        for k in (i + 1)..n {
            s -= m[i][k] * out[k];
        }
        out[i] = s / m[i][i];
    }
    out.iter().all(|v| v.is_finite()).then_some(out)
}

/// Solve the CV heights of one single-span patch (degrees `counts - 1` per
/// direction) so it lies on the scan samples. `fixed` optionally holds
/// (mask, heights) per CV in row-major order: those CVs keep the given
/// displacement exactly. `None` for malformed input (counts under 2 or
/// over the dense-solve cap, samples off the patch or non-finite, a weight
/// sum of zero) or a singular system.
pub fn drape_patch(
    samples: &[DrapeSample],
    counts: [usize; 2],
    options: &DrapeOptions,
    fixed: Option<(&[bool], &[f64])>,
) -> Option<DrapePatch> {
    let (nu, nv) = (counts[0], counts[1]);
    let n = nu.checked_mul(nv)?;
    if nu < 2
        || nv < 2
        || n > 1024
        || samples.is_empty()
        || !options.smoothness.is_finite()
        || options.smoothness < 0.0
        || !options.drape_slack.is_finite()
        || options.drape_slack < 0.0
        || !options.reach.is_finite()
        || options.reach <= 0.0
        || options.iterations == 0
    {
        return None;
    }
    let (fixed_mask, fixed_h): (Vec<bool>, Vec<f64>) = match fixed {
        Some((mask, h))
            if mask.len() == n
                && h.len() == n
                && mask.iter().zip(h).all(|(&m, &v)| !m || v.is_finite()) =>
        {
            (mask.to_vec(), h.to_vec())
        }
        Some(_) => return None,
        None => (vec![false; n], vec![0.0; n]),
    };
    // Sample rows S_k over the CVs.
    let mut rows: Vec<Vec<f64>> = Vec::with_capacity(samples.len());
    for s in samples {
        if !s.u.is_finite()
            || !s.v.is_finite()
            || !s.height.is_finite()
            || !s.cos_up.is_finite()
            || s.u < -1e-9
            || s.u > 1.0 + 1e-9
            || s.v < -1e-9
            || s.v > 1.0 + 1e-9
        {
            return None;
        }
        let bu = drape_bernstein(nu - 1, s.u.clamp(0.0, 1.0));
        let bv = drape_bernstein(nv - 1, s.v.clamp(0.0, 1.0));
        let mut row = vec![0.0; n];
        for i in 0..nu {
            for j in 0..nv {
                row[i * nv + j] = bu[i] * bv[j];
            }
        }
        rows.push(row);
    }
    // Fairness rows: second differences along u, along v, and the twist.
    let mut fair: Vec<Vec<(usize, f64)>> = Vec::new();
    let idx = |i: usize, j: usize| i * nv + j;
    for i in 0..nu.saturating_sub(2) {
        for j in 0..nv {
            fair.push(vec![
                (idx(i, j), 1.0),
                (idx(i + 1, j), -2.0),
                (idx(i + 2, j), 1.0),
            ]);
        }
    }
    for i in 0..nu {
        for j in 0..nv.saturating_sub(2) {
            fair.push(vec![
                (idx(i, j), 1.0),
                (idx(i, j + 1), -2.0),
                (idx(i, j + 2), 1.0),
            ]);
        }
    }
    for i in 0..nu - 1 {
        for j in 0..nv - 1 {
            fair.push(vec![
                (idx(i, j), 1.0),
                (idx(i + 1, j), -1.0),
                (idx(i, j + 1), -1.0),
                (idx(i + 1, j + 1), 1.0),
            ]);
        }
    }
    let free: Vec<usize> = (0..n).filter(|&i| !fixed_mask[i]).collect();
    let mut t = fixed_h.clone();
    for it in 0..options.iterations {
        let r: Vec<f64> = rows
            .iter()
            .zip(samples)
            .map(|(row, s)| {
                let st: f64 = row.iter().zip(&t).map(|(a, b)| a * b).sum();
                (st - s.height) * s.cos_up
            })
            .collect();
        let mut w: Vec<f64> = vec![1.0; samples.len()];
        if it > 0 {
            let mut mags: Vec<f64> = r.iter().map(|v| v.abs()).collect();
            mags.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            let med = if mags.len() % 2 == 1 {
                mags[mags.len() / 2]
            } else {
                0.5 * (mags[mags.len() / 2 - 1] + mags[mags.len() / 2])
            };
            let sig = (10.0 * med).max(1e-6 * options.reach);
            for (wk, &rk) in w.iter_mut().zip(&r) {
                *wk = 1.0 / (1.0 + (rk / sig).powi(2));
            }
        }
        let mut wsum = 0.0;
        for (wk, (s, &rk)) in w.iter_mut().zip(samples.iter().zip(&r)) {
            *wk *= s.cos_up * s.cos_up;
            if options.drape && rk > 0.0 {
                *wk *= options.drape_slack;
            }
            wsum += *wk;
        }
        if !(wsum.is_finite() && wsum > 0.0) {
            return None;
        }
        for wk in &mut w {
            *wk /= wsum;
        }
        // Normal equations over all CVs, then reduction to the free set.
        let mut m_all = vec![vec![0.0; n]; n];
        let mut b_all = vec![0.0; n];
        for ((row, &wk), s) in rows.iter().zip(&w).zip(samples.iter()) {
            if wk == 0.0 {
                continue;
            }
            for i in 0..n {
                if row[i] == 0.0 {
                    continue;
                }
                b_all[i] += wk * row[i] * s.height;
                for j in 0..n {
                    m_all[i][j] += wk * row[i] * row[j];
                }
            }
        }
        let fscale = options.smoothness / (fair.len().max(1) as f64);
        if fscale > 0.0 {
            for row in &fair {
                for &(i, ci) in row {
                    for &(j, cj) in row {
                        m_all[i][j] += fscale * ci * cj;
                    }
                }
            }
        }
        for (i, row) in m_all.iter_mut().enumerate() {
            row[i] += 1e-12;
        }
        let f = free.len();
        if f == 0 {
            break;
        }
        let mut mf = vec![vec![0.0; f]; f];
        let mut bf = vec![0.0; f];
        for (a, &ia) in free.iter().enumerate() {
            let mut v = b_all[ia];
            for j in 0..n {
                if fixed_mask[j] {
                    v -= m_all[ia][j] * t[j];
                }
            }
            bf[a] = v;
            for (b, &ib) in free.iter().enumerate() {
                mf[a][b] = m_all[ia][ib];
            }
        }
        let sol = drape_solve(&mf, &bf)?;
        for (a, &ia) in free.iter().enumerate() {
            t[ia] = sol[a];
        }
    }
    if t.iter().any(|v| !v.is_finite()) {
        return None;
    }
    Some(DrapePatch { heights: t, counts })
}

#[cfg(test)]
mod drape_patch_tests {
    use super::*;

    fn grid_samples(
        nu: usize,
        nv: usize,
        per: usize,
        h: impl Fn(f64, f64) -> f64,
    ) -> Vec<DrapeSample> {
        let mut out = Vec::new();
        for a in 0..per {
            for b in 0..per {
                let u = (a as f64 + 0.5) / per as f64;
                let v = (b as f64 + 0.5) / per as f64;
                out.push(DrapeSample {
                    u,
                    v,
                    height: h(u, v),
                    cos_up: 1.0,
                });
            }
        }
        let _ = (nu, nv);
        out
    }

    fn eval(p: &DrapePatch, u: f64, v: f64) -> f64 {
        let bu = drape_bernstein(p.counts[0] - 1, u);
        let bv = drape_bernstein(p.counts[1] - 1, v);
        let mut s = 0.0;
        for (bi, row) in bu.iter().zip(p.heights.chunks_exact(p.counts[1])) {
            for (bj, t) in bv.iter().zip(row) {
                s += bi * bj * t;
            }
        }
        s
    }

    #[test]
    fn a_plane_is_recovered_exactly() {
        let samples = grid_samples(6, 6, 16, |u, v| 1.0 + 2.0 * u + 3.0 * v);
        let opts = DrapeOptions {
            smoothness: 0.0,
            iterations: 1,
            ..Default::default()
        };
        let p = drape_patch(&samples, [6, 6], &opts, None).unwrap();
        for i in 0..6 {
            for j in 0..6 {
                let want = 1.0 + 2.0 * i as f64 / 5.0 + 3.0 * j as f64 / 5.0;
                assert!(
                    (p.heights[i * 6 + j] - want).abs() < 1e-6,
                    "CV {i},{j}: {} vs {want}",
                    p.heights[i * 6 + j]
                );
            }
        }
    }

    #[test]
    fn drape_bridges_a_groove_instead_of_diving_in() {
        // A wide hollow (40% of the patch): the plain fit dives into it,
        // the one-sided drape bridges across it.
        let samples = grid_samples(
            6,
            6,
            24,
            |u, _v| {
                if (0.3..=0.7).contains(&u) {
                    -1.0
                } else {
                    0.0
                }
            },
        );
        let mk = |drape: bool| {
            let opts = DrapeOptions {
                smoothness: 0.01,
                drape,
                ..Default::default()
            };
            drape_patch(&samples, [6, 6], &opts, None).unwrap()
        };
        let plain = mk(false);
        let bridged = mk(true);
        let depth = |p: &DrapePatch| {
            (0..=20)
                .map(|i| eval(p, 0.4 + 0.01 * i as f64, 0.5))
                .fold(f64::INFINITY, f64::min)
        };
        assert!(
            depth(&bridged) > depth(&plain),
            "bridged {} vs plain {}",
            depth(&bridged),
            depth(&plain)
        );
        assert!(
            depth(&plain) < -0.5,
            "plain patch follows the hollow: {}",
            depth(&plain)
        );
        assert!(
            depth(&bridged) > -0.05,
            "bridged patch stays off the hollow: {}",
            depth(&bridged)
        );
    }

    #[test]
    fn fixed_cvs_keep_their_height() {
        let samples = grid_samples(6, 6, 16, |u, v| 1.0 + 2.0 * u + 3.0 * v);
        let mut mask = vec![false; 36];
        let mut h = vec![0.0; 36];
        mask[0] = true;
        h[0] = 5.0;
        let opts = DrapeOptions {
            smoothness: 0.0,
            iterations: 1,
            ..Default::default()
        };
        let p = drape_patch(&samples, [6, 6], &opts, Some((&mask, &h))).unwrap();
        assert_eq!(p.heights[0], 5.0);
    }

    #[test]
    fn drape_refuses_bad_input() {
        let samples = grid_samples(6, 6, 8, |_, _| 0.0);
        let opts = DrapeOptions::default();
        assert!(drape_patch(&samples, [1, 6], &opts, None).is_none());
        assert!(drape_patch(&[], [6, 6], &opts, None).is_none());
        let mut off = samples.clone();
        off[0].u = 1.5;
        assert!(drape_patch(&off, [6, 6], &opts, None).is_none());
        let mut zero = samples.clone();
        for s in &mut zero {
            s.cos_up = 0.0;
        }
        assert!(drape_patch(&zero, [6, 6], &opts, None).is_none());
        let mut nan = samples.clone();
        nan[0].height = f64::NAN;
        assert!(drape_patch(&nan, [6, 6], &opts, None).is_none());
    }
}
