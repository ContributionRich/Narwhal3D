// SPDX-License-Identifier: GPL-3.0-or-later
//! DISPLAY tessellation only. Every vertex here is a sample of the exact NURBS geometry in
//! `document`; nothing produced here is ever written back, measured or exported.
//!
//! * Curves and edges (wires) are evaluated with pure_core's openNURBS-order evaluator at
//!   a VIEW-DEPENDENT density: each span gets enough segments that no segment turns more
//!   than `CURVE_MAX_ANGLE_DEG` (the app's `tessellate.CURVE_MAX_ANGLE_DEG`) and none is
//!   longer than `WIRE_MAX_SEGMENT_PX` on screen (OURS).
//! * Faces: a planar face is triangulated inside its outer trim loop (pure_core's ear
//!   clipper, as the app's `_add_trimmed_planar_face`); any other face is grid-sampled over
//!   its domain (the app's display grid for untrimmed primitive faces), a face trimmed to a
//!   rectangle of its parameters over that, and other trims by [`trimmed_face`].

use crate::document::{Document, Geometry, NurbsCurve, NurbsSurface};
use crate::pick_index::{Lazy, Lines, Triangles};
use narwhal_pure_core::earclip::ear_clip;
use narwhal_pure_core::nearest::Nurbs;

pub const CURVE_MAX_ANGLE_DEG: f64 = 5.0;
/// OURS: longest wire segment on screen.
pub const WIRE_MAX_SEGMENT_PX: f64 = 6.0;
/// OURS: face grid angle per segment (coarser than wires; shading hides facets).
pub const FACE_MAX_ANGLE_DEG: f64 = 7.5;
const MAX_SEGMENTS_PER_SPAN: usize = 256;
const FACE_MAX_PER_SPAN: usize = 48;

pub type P3 = [f64; 3];

/// The vertices `start .. start + len` of [`Shaded`] show face `face` (the exact shape's
/// `TopExp::MapShapes` order) of object `owner`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FaceSpan {
    pub owner: u32,
    pub face: u32,
    pub start: u32,
    pub len: u32,
}

/// Display mesh of every object: positions, smooth normals, triangles; owner per triangle.
#[derive(Clone, Debug, Default)]
pub struct Shaded {
    pub positions: Vec<P3>,
    pub normals: Vec<P3>,
    pub triangles: Vec<[u32; 3]>,
    pub owner: Vec<u32>,
    /// Per triangle: a block-instance member's own resolved colour (None: the owning object's).
    pub tint: Vec<Option<[u8; 4]>>,
    /// Per drawn exact face: the run of vertices that shows it (DraftAngleAnalysis).
    pub face_spans: Vec<FaceSpan>,
    pub(crate) index: Lazy<Triangles>,
}

impl Shaded {
    /// Only the triangles of the owners `keep` accepts (what a view picks from).
    pub(crate) fn of_owners(&self, keep: impl Fn(u32) -> bool) -> Shaded {
        let kept = |k: &usize| keep(self.owner[*k]);
        let at: Vec<usize> = (0..self.triangles.len()).filter(kept).collect();
        Shaded {
            positions: self.positions.clone(),
            normals: self.normals.clone(),
            triangles: at.iter().map(|&k| self.triangles[k]).collect(),
            owner: at.iter().map(|&k| self.owner[k]).collect(),
            tint: (at.iter())
                .map(|&k| self.tint.get(k).copied().flatten())
                .collect(),
            ..Default::default()
        }
    }
}

/// Display polylines (curves, brep edges): flat points with `offsets[k]..offsets[k+1]`.
#[derive(Clone, Debug, Default)]
pub struct Wires {
    pub points: Vec<P3>,
    pub offsets: Vec<u64>,
    pub owner: Vec<u32>,
    /// Per polyline: a block-instance member's own resolved colour (None: the owning object's).
    pub tint: Vec<Option<[u8; 4]>>,
    /// Per polyline: an exact solid's edge (drawn lighter than a curve in shaded views;
    /// see `render::SOLID_EDGE_ALPHA`). Empty or short means "not a solid edge".
    pub solid_edge: Vec<bool>,
    pub(crate) index: Lazy<Lines>,
}

impl Wires {
    /// The boxes picks use, built on first use (None: the wires changed since).
    pub(crate) fn boxes(&self) -> Option<&Lines> {
        self.index.get([self.points.len(), self.owner.len()], || {
            Lines::new(&self.points, &self.offsets, &self.owner)
        })
    }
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
fn norm(a: P3) -> f64 {
    dot(a, a).sqrt()
}
fn unit(a: P3) -> P3 {
    let n = norm(a);
    if n > 0.0 {
        [a[0] / n, a[1] / n, a[2] / n]
    } else {
        [0.0, 0.0, 1.0]
    }
}

fn euclid(cv: &[f64]) -> P3 {
    let w = if cv[3] != 0.0 { cv[3] } else { 1.0 };
    [cv[0] / w, cv[1] / w, cv[2] / w]
}

/// Non-empty spans in openNURBS numbering: span `i` is `knots[i + order - 2] ..
/// knots[i + order - 1]` and is shaped by CVs `i .. i + order`.
fn spans(order: usize, knots: &[f64], count: usize) -> Vec<(usize, f64, f64)> {
    (0..=count - order)
        .map(|i| (i, knots[i + order - 2], knots[i + order - 1]))
        .filter(|(_, a, b)| b > a)
        .collect()
}

/// Turning of the control polygon `pts` (radians).
fn polygon_turn(pts: &[P3]) -> f64 {
    let mut turn = 0.0;
    for w in pts.windows(3) {
        let (a, b) = (sub(w[1], w[0]), sub(w[2], w[1]));
        let (na, nb) = (norm(a), norm(b));
        if na > 0.0 && nb > 0.0 {
            turn += (dot(a, b) / (na * nb)).clamp(-1.0, 1.0).acos();
        }
    }
    turn
}

fn polygon_length(pts: &[P3]) -> f64 {
    pts.windows(2).map(|w| norm(sub(w[1], w[0]))).sum()
}

/// Parameters along one direction: per-span counts from the turning and on-screen length
/// of each row's control polygon over that span.
fn params(
    order: usize,
    knots: &[f64],
    rows: &[Vec<P3>],
    max_angle_deg: f64,
    max_len: Option<f64>,
    cap: usize,
) -> Vec<f64> {
    let count = rows[0].len();
    let spans = spans(order, knots, count);
    let mut out = Vec::new();
    for &(i, a, b) in &spans {
        let mut n = 1usize;
        if order > 2 {
            for row in rows {
                let cvs = &row[i..i + order];
                let turn = polygon_turn(cvs).to_degrees();
                n = n.max((turn / max_angle_deg).ceil() as usize).max(2);
                if let Some(len) = max_len {
                    n = n.max((polygon_length(cvs) / len).ceil() as usize);
                }
            }
        }
        let n = n.min(cap);
        for k in 0..n {
            out.push(a + (b - a) * k as f64 / n as f64);
        }
    }
    if let Some(&(_, _, b)) = spans.last() {
        out.push(b);
    }
    out
}

fn curve_eval(c: &NurbsCurve) -> Option<Nurbs<'_>> {
    Nurbs::new(c.order, &c.knots, &c.cvs, c.rational)
}

/// Display samples of a curve. `pixels_per_unit` sets the on-screen segment bound.
pub fn sample_curve(c: &NurbsCurve, pixels_per_unit: f64) -> Vec<P3> {
    let Some(eval) = curve_eval(c) else {
        return Vec::new();
    };
    let pts: Vec<P3> = c.cvs.chunks_exact(4).map(euclid).collect();
    let max_len = (pixels_per_unit > 0.0).then(|| WIRE_MAX_SEGMENT_PX / pixels_per_unit);
    let ts = params(
        c.order,
        &c.knots,
        &[pts],
        CURVE_MAX_ANGLE_DEG,
        max_len,
        MAX_SEGMENTS_PER_SPAN,
    );
    ts.iter().map(|&t| eval.point(t)).collect()
}

/// Evaluates a NURBS surface on a parameter grid: `grid[i][j]` at `(us[i], vs[j])`.
/// Two passes of pure_core's curve evaluator: along v per CV row (homogeneous, as
/// non-rational 4-vectors), then the rational curve along u.
pub fn surface_grid(s: &NurbsSurface, us: &[f64], vs: &[f64]) -> Option<Vec<Vec<P3>>> {
    let [nu, nv] = s.count;
    // Row i, v-direction: channel arrays [X,Y,Z,1] and [W,0,0,1] (non-rational).
    let mut rows_xyz = Vec::with_capacity(nu);
    let mut rows_w = Vec::with_capacity(nu);
    for i in 0..nu {
        let mut xyz = Vec::with_capacity(nv * 4);
        let mut w = Vec::with_capacity(nv * 4);
        for j in 0..nv {
            let cv = &s.cvs[(i * nv + j) * 4..(i * nv + j) * 4 + 4];
            xyz.extend_from_slice(&[cv[0], cv[1], cv[2], 1.0]);
            w.extend_from_slice(&[cv[3], 0.0, 0.0, 1.0]);
        }
        rows_xyz.push(xyz);
        rows_w.push(w);
    }
    let mut grid = vec![Vec::with_capacity(vs.len()); us.len()];
    let mut column = vec![0.0; nu * 4];
    for &v in vs {
        for i in 0..nu {
            let p = Nurbs::new(s.order[1], &s.knots[1], &rows_xyz[i], false)?.point(v);
            let w = Nurbs::new(s.order[1], &s.knots[1], &rows_w[i], false)?.point(v)[0];
            column[i * 4..i * 4 + 4].copy_from_slice(&[p[0], p[1], p[2], w]);
        }
        let ucurve = Nurbs::new(s.order[0], &s.knots[0], &column, s.rational)?;
        for (k, &u) in us.iter().enumerate() {
            grid[k].push(ucurve.point(u));
        }
    }
    Some(grid)
}

pub fn surface_params(s: &NurbsSurface, dir: usize) -> Vec<f64> {
    let [nu, nv] = s.count;
    let pt = |i: usize, j: usize| euclid(&s.cvs[(i * nv + j) * 4..(i * nv + j) * 4 + 4]);
    let rows: Vec<Vec<P3>> = if dir == 0 {
        (0..nv)
            .map(|j| (0..nu).map(|i| pt(i, j)).collect())
            .collect()
    } else {
        (0..nu)
            .map(|i| (0..nv).map(|j| pt(i, j)).collect())
            .collect()
    };
    params(
        s.order[dir],
        &s.knots[dir],
        &rows,
        FACE_MAX_ANGLE_DEG,
        None,
        FACE_MAX_PER_SPAN,
    )
}

impl Shaded {
    /// The boxes picks use, built on first use (None: the mesh changed since).
    pub(crate) fn boxes(&self) -> Option<&Triangles> {
        self.index
            .get([self.positions.len(), self.triangles.len()], || {
                Triangles::new(&self.positions, &self.triangles, &self.owner)
            })
    }

    /// Appends an indexed mesh with area-weighted vertex normals (smooth within it).
    pub(crate) fn push_mesh(&mut self, vertices: &[P3], triangles: &[[u32; 3]], owner: u32) {
        let base = self.positions.len() as u32;
        // Vertices at the same place share one normal: a face's seam (a sphere's or a
        // cylinder's u = 0 / 2 pi) and its poles are duplicated in the display mesh and
        // would otherwise shade as a visible crease. Faces are pushed one at a time, so
        // the edges BETWEEN faces stay sharp. MEASURED (parity sphere pair): today's
        // display mesh is smooth across the seam.
        let key = |p: P3| p.map(|v| (v * 1e6).round() as i64);
        let mut slot: std::collections::HashMap<[i64; 3], usize> = Default::default();
        let at: Vec<usize> = vertices
            .iter()
            .enumerate()
            .map(|(i, &p)| *slot.entry(key(p)).or_insert(i))
            .collect();
        let mut sums = vec![[0.0; 3]; vertices.len()];
        for t in triangles {
            let [a, b, c] = t.map(|i| vertices[i as usize]);
            let n = cross(sub(b, a), sub(c, a));
            for &i in t {
                let m = &mut sums[at[i as usize]];
                *m = [m[0] + n[0], m[1] + n[1], m[2] + n[2]];
            }
        }
        self.positions.extend_from_slice(vertices);
        self.normals.extend(at.iter().map(|&k| unit(sums[k])));
        for t in triangles {
            self.triangles.push(t.map(|i| base + i));
            self.owner.push(owner);
        }
    }

    fn push_grid(&mut self, grid: &[Vec<P3>], owner: u32) {
        let (nu, nv) = (grid.len(), grid[0].len());
        if nu < 2 || nv < 2 {
            return;
        }
        let base = self.positions.len() as u32;
        for i in 0..nu {
            for j in 0..nv {
                let du = sub(grid[(i + 1).min(nu - 1)][j], grid[i.saturating_sub(1)][j]);
                let dv = sub(grid[i][(j + 1).min(nv - 1)], grid[i][j.saturating_sub(1)]);
                let mut n = cross(du, dv);
                if norm(n) < 1e-14 {
                    // degenerate (pole): use the neighbouring row's normal direction
                    let ii = if i == 0 { 1 } else { nu - 2 };
                    let du = sub(grid[(ii + 1).min(nu - 1)][j], grid[ii.saturating_sub(1)][j]);
                    let dv = sub(grid[ii][(j + 1).min(nv - 1)], grid[ii][j.saturating_sub(1)]);
                    n = cross(du, dv);
                }
                self.positions.push(grid[i][j]);
                self.normals.push(unit(n));
            }
        }
        self.push_cells(base, [nu, nv], owner);
    }

    /// The triangles of a grid of `nu` x `nv` points that starts at point `base`.
    fn push_cells(&mut self, base: u32, [nu, nv]: [usize; 2], owner: u32) {
        let at = |i: usize, j: usize| base + (i * nv + j) as u32;
        for i in 0..nu - 1 {
            for j in 0..nv - 1 {
                self.triangles
                    .push([at(i, j), at(i + 1, j), at(i + 1, j + 1)]);
                self.triangles
                    .push([at(i, j), at(i + 1, j + 1), at(i, j + 1)]);
                self.owner.extend([owner, owner]);
            }
        }
    }

    fn push_polygon(&mut self, loop3: &[P3], holes: &[Vec<P3>], owner: u32) -> bool {
        if loop3.len() < 3 {
            return false;
        }
        // Newell normal, then a 2-D frame in that plane.
        let mut n = [0.0; 3];
        for k in 0..loop3.len() {
            let (a, b) = (loop3[k], loop3[(k + 1) % loop3.len()]);
            n[0] += (a[1] - b[1]) * (a[2] + b[2]);
            n[1] += (a[2] - b[2]) * (a[0] + b[0]);
            n[2] += (a[0] - b[0]) * (a[1] + b[1]);
        }
        let n = unit(n);
        let x = unit(if n[0].abs() < 0.9 {
            cross([1.0, 0.0, 0.0], n)
        } else {
            cross([0.0, 1.0, 0.0], n)
        });
        let y = cross(n, x);
        let flat =
            |l: &[P3]| -> Vec<[f64; 2]> { l.iter().map(|&p| [dot(p, x), dot(p, y)]).collect() };
        let holes: Vec<(Vec<P3>, Vec<[f64; 2]>)> = holes
            .iter()
            .filter(|h| h.len() >= 3)
            .map(|h| (h.clone(), flat(h)))
            .collect();
        let Some((merged, poly)) = bridge_holes(loop3.to_vec(), flat(loop3), holes) else {
            return false;
        };
        let tris = ear_clip(&poly);
        if tris.len() + 2 < poly.len() {
            return false;
        }
        let base = self.positions.len() as u32;
        self.positions.extend_from_slice(&merged);
        self.normals.extend(std::iter::repeat_n(n, merged.len()));
        for t in tris {
            self.triangles
                .push([base + t[0] as u32, base + t[1] as u32, base + t[2] as u32]);
            self.owner.push(owner);
        }
        true
    }
}

fn area2(p: &[[f64; 2]]) -> f64 {
    (0..p.len())
        .map(|i| {
            let (a, b) = (p[i], p[(i + 1) % p.len()]);
            a[0] * b[1] - b[0] * a[1]
        })
        .sum()
}

/// True when open segments `a-b` and `c-d` cross (shared endpoints do not count).
fn crosses(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> bool {
    let o = |p: [f64; 2], q: [f64; 2], r: [f64; 2]| {
        (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0])
    };
    if a == c || a == d || b == c || b == d {
        return false;
    }
    let (d1, d2, d3, d4) = (o(c, d, a), o(c, d, b), o(a, b, c), o(a, b, d));
    d1 * d2 < 0.0 && d3 * d4 < 0.0
}

/// Joins the holes into the outer loop with zero-width bridges (the standard
/// hole-to-outer cut: from each hole's right-most vertex to the nearest outer vertex it
/// can see), so one ear clip fills a face with holes. The outer loop runs
/// counter-clockwise and each hole clockwise in the 2-D frame. `None` when a hole has
/// no visible bridge (not a simple face).
#[allow(clippy::type_complexity)]
fn bridge_holes(
    mut outer3: Vec<P3>,
    mut outer: Vec<[f64; 2]>,
    mut holes: Vec<(Vec<P3>, Vec<[f64; 2]>)>,
) -> Option<(Vec<P3>, Vec<[f64; 2]>)> {
    if area2(&outer) < 0.0 {
        outer.reverse();
        outer3.reverse();
    }
    for (h3, h) in &mut holes {
        if area2(h) > 0.0 {
            h.reverse();
            h3.reverse();
        }
    }
    let right = |h: &[[f64; 2]]| {
        (0..h.len())
            .max_by(|&i, &j| h[i][0].total_cmp(&h[j][0]))
            .unwrap_or(0)
    };
    holes.sort_by(|a, b| b.1[right(&b.1)][0].total_cmp(&a.1[right(&a.1)][0]));
    for k in 0..holes.len() {
        let (h3, h) = &holes[k];
        let m = right(h);
        let mp = h[m];
        let edges = |l: &[[f64; 2]]| -> Vec<([f64; 2], [f64; 2])> {
            (0..l.len()).map(|i| (l[i], l[(i + 1) % l.len()])).collect()
        };
        let mut blockers = edges(&outer);
        for (_, other) in &holes[k..] {
            blockers.extend(edges(other));
        }
        let visible = |v: [f64; 2]| !blockers.iter().any(|&(c, d)| crosses(mp, v, c, d));
        let vi = (0..outer.len())
            .filter(|&i| visible(outer[i]))
            .min_by(|&i, &j| {
                let d = |p: [f64; 2]| (p[0] - mp[0]).powi(2) + (p[1] - mp[1]).powi(2);
                d(outer[i]).total_cmp(&d(outer[j]))
            })?;
        let r2: Vec<[f64; 2]> = (0..=h.len()).map(|t| h[(m + t) % h.len()]).collect();
        let r3: Vec<P3> = (0..=h3.len()).map(|t| h3[(m + t) % h3.len()]).collect();
        let at = vi + 1;
        let back2 = [outer[vi]];
        let back3 = [outer3[vi]];
        outer.splice(at..at, r2.into_iter().chain(back2));
        outer3.splice(at..at, r3.into_iter().chain(back3));
    }
    Some((outer3, outer))
}

/// OURS: the most triangles one trimmed face may refine to.
pub const TRIM_MAX_TRIANGLES: usize = 1 << 15;

/// A closed loop's points, each curve sampled from its own shape.
fn sample_loop(curves: &[NurbsCurve]) -> Vec<P3> {
    let mut out = Vec::new();
    for c in curves {
        let p = sample_curve(c, 0.0);
        out.extend_from_slice(&p[..p.len().saturating_sub(1)]);
    }
    out
}

/// The `[u, v]` ranges of a face trimmed to a rectangle of its parameters (a cylinder's or
/// a cone's side, a fillet, a face with no trim but its own border); `None`: other trims.
fn trim_rectangle(outer: &[P3]) -> Option<[[f64; 2]; 2]> {
    let range = |k: usize| {
        let (lo, hi) = outer
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), p| {
                (lo.min(p[k]), hi.max(p[k]))
            });
        (hi - lo > 1e-12).then_some([lo, hi])
    };
    let r = [range(0)?, range(1)?];
    let near = |k: usize, v: f64, to: f64| (v - to).abs() <= 1e-9 * (r[k][1] - r[k][0]);
    // Every side of the loop lies on one border, and it goes once around the whole rectangle.
    let mut area = 0.0;
    for (i, p) in outer.iter().enumerate() {
        let q = outer[(i + 1) % outer.len()];
        let on = |k: usize| r[k].iter().any(|&b| near(k, p[k], b) && near(k, q[k], b));
        if !on(0) && !on(1) {
            return None;
        }
        let (a, b) = (
            [p[0] - r[0][0], p[1] - r[1][0]],
            [q[0] - r[0][0], q[1] - r[1][0]],
        );
        area += (a[0] * b[1] - b[0] * a[1]) / 2.0;
    }
    let whole = (r[0][1] - r[0][0]) * (r[1][1] - r[1][0]);
    ((area.abs() / whole - 1.0).abs() < 1e-6).then_some(r)
}

/// `at` inside `range`, with its ends.
fn params_within(at: &[f64], [lo, hi]: [f64; 2]) -> Vec<f64> {
    let gap = 1e-9 * (hi - lo);
    let inner = at.iter().filter(|&&p| p > lo + gap && p < hi - gap);
    std::iter::once(lo)
        .chain(inner.copied())
        .chain([hi])
        .collect()
}

/// A grid of points, `[u][v]`, and the parameters they are at.
type Grid = (Vec<Vec<P3>>, [Vec<f64>; 2]);

/// The grid of `s` at the parameters `at`, each direction split until no edge along it is
/// farther than `tol` from the surface at its middle; and where it was split.
fn grid_within(s: &NurbsSurface, mut at: [Vec<f64>; 2], tol: f64) -> Option<Grid> {
    let mut grid = surface_grid(s, &at[0], &at[1])?;
    if !(tol > 0.0 && tol.is_finite()) {
        return Some((grid, at));
    }
    for _ in 0..TRIM_MAX_PASSES {
        let mut any = false;
        for k in 0..2 {
            let mids: Vec<f64> = at[k].windows(2).map(|w| (w[0] + w[1]) / 2.0).collect();
            let middle = if k == 0 {
                surface_grid(s, &mids, &at[1])?
            } else {
                surface_grid(s, &at[0], &mids)?
            };
            let point = |g: &[Vec<P3>], i: usize, j: usize| if k == 0 { g[i][j] } else { g[j][i] };
            let far = |i: usize| {
                (0..at[1 - k].len()).any(|j| {
                    let (a, b) = (point(&grid, i, j), point(&grid, i + 1, j));
                    let chord = [0, 1, 2].map(|c| (a[c] + b[c]) / 2.0);
                    norm(sub(point(&middle, i, j), chord)) > tol
                })
            };
            let split: Vec<f64> = (0..mids.len())
                .filter(|&i| far(i))
                .map(|i| mids[i])
                .collect();
            if split.is_empty() {
                continue;
            }
            let cells = 2 * (at[k].len() + split.len()) * at[1 - k].len();
            if cells > TRIM_MAX_TRIANGLES {
                return Some((grid, at));
            }
            at[k].extend(split);
            at[k].sort_by(f64::total_cmp);
            grid = surface_grid(s, &at[0], &at[1])?;
            any = true;
        }
        if !any {
            break;
        }
    }
    Some((grid, at))
}

/// The surface's normals at the grid's points, from its tangents there. A point where the
/// surface closes up (a pole, a cone's tip) gets the mean of those around it.
fn grid_normals(s: &NurbsSurface, (grid, at): &Grid) -> Option<Vec<P3>> {
    // The tangents by a small step to both sides, to one side on a border.
    let tangents = |k: usize| -> Option<Vec<Vec<P3>>> {
        let (lo, hi) = (at[k][0], at[k][at[k].len() - 1]);
        let step = 1e-5 * (hi - lo);
        let by = |d: f64| -> Option<Vec<Vec<P3>>> {
            let moved: Vec<f64> = at[k].iter().map(|p| (p + d).clamp(lo, hi)).collect();
            if k == 0 {
                surface_grid(s, &moved, &at[1])
            } else {
                surface_grid(s, &at[0], &moved)
            }
        };
        let (a, b) = (by(-step)?, by(step)?);
        let row =
            |(a, b): (&Vec<P3>, &Vec<P3>)| a.iter().zip(b).map(|(a, b)| sub(*b, *a)).collect();
        Some(a.iter().zip(&b).map(row).collect())
    };
    let (du, dv) = (tangents(0)?, tangents(1)?);
    let (nu, nv) = (at[0].len(), at[1].len());
    let longest = |t: &[Vec<P3>]| t.iter().flatten().map(|v| norm(*v)).fold(0.0, f64::max);
    let small = 1e-6 * longest(&du) * longest(&dv);
    let normal = |i: usize, j: usize| {
        let n = cross(du[i][j], dv[i][j]);
        (norm(n) > small).then(|| unit(n))
    };
    let closed = |i: usize, j: usize| {
        let same = |p: P3| norm(sub(p, grid[i][j])) < 1e-9;
        let inner = |k: usize, n: usize| if k == 0 { 1 } else { n - 2 };
        let around: Vec<P3> = if grid.iter().all(|row| same(row[j])) {
            (0..nu).filter_map(|k| normal(k, inner(j, nv))).collect()
        } else {
            (0..nv).filter_map(|k| normal(inner(i, nu), k)).collect()
        };
        unit([0, 1, 2].map(|c| around.iter().map(|n| n[c]).sum()))
    };
    let all = (0..nu).flat_map(|i| (0..nv).map(move |j| (i, j)));
    Some(
        all.map(|(i, j)| normal(i, j).unwrap_or_else(|| closed(i, j)))
            .collect(),
    )
}

/// A trimmed face's display mesh, built in its (u, v) parameter domain: the trim loops
/// (outer + holes, sampled exactly from their 2-D curves) are bridged and ear-clipped,
/// then every triangle is split 1-to-4 the same number of times until no edge is longer
/// than the untrimmed grid's spacing (`us`, `vs`: the same density as untrimmed faces;
/// shared midpoints, so no cracks), and the vertices are evaluated on the surface.
/// `None` when the loops do not make a simple region.
pub fn trimmed_face(
    face: &crate::document::Face,
    us: &[f64],
    vs: &[f64],
    tol: f64,
) -> Option<(Vec<P3>, Vec<[u32; 3]>)> {
    let flat = |l: &[P3]| l.iter().map(|p| [p[0], p[1]]).collect::<Vec<_>>();
    let outer = sample_loop(&face.uv_loops[0]);
    let holes: Vec<(Vec<P3>, Vec<[f64; 2]>)> = face.uv_loops[1..]
        .iter()
        .map(|l| sample_loop(l))
        .filter(|h| h.len() >= 3)
        .map(|h| {
            let f = flat(&h);
            (h, f)
        })
        .collect();
    if outer.len() < 3 {
        return None;
    }
    let (_, poly) = bridge_holes(outer.clone(), flat(&outer), holes)?;
    let mut tris: Vec<[usize; 3]> = ear_clip(&poly);
    if tris.len() + 2 < poly.len() {
        return None;
    }
    // Grid spacing per direction (the untrimmed density); edges are measured in units of it.
    let step = |p: &[f64]| {
        p.windows(2)
            .map(|w| w[1] - w[0])
            .filter(|d| *d > 1e-12)
            .fold(f64::INFINITY, f64::min)
    };
    let (su, sv) = (step(us), step(vs));
    if !su.is_finite() || !sv.is_finite() {
        return None;
    }
    let mut uv: Vec<[f64; 2]> = poly;
    let len = |a: [f64; 2], b: [f64; 2]| ((a[0] - b[0]) / su).hypot((a[1] - b[1]) / sv);
    let longest = tris
        .iter()
        .flat_map(|t| [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])])
        .map(|(a, b)| len(uv[a], uv[b]))
        .fold(0.0, f64::max);
    let mut depth = 0;
    while longest / f64::from(1u32 << depth) > 1.0
        && tris.len() << (2 * (depth + 1)) <= TRIM_MAX_TRIANGLES
    {
        depth += 1;
    }
    for _ in 0..depth {
        let mut mid = std::collections::HashMap::new();
        let mut split = |a: usize, b: usize, uv: &mut Vec<[f64; 2]>| {
            *mid.entry((a.min(b), a.max(b))).or_insert_with(|| {
                uv.push([(uv[a][0] + uv[b][0]) / 2.0, (uv[a][1] + uv[b][1]) / 2.0]);
                uv.len() - 1
            })
        };
        let mut next = Vec::with_capacity(tris.len() * 4);
        for [a, b, c] in tris {
            let (ab, bc, ca) = (
                split(a, b, &mut uv),
                split(b, c, &mut uv),
                split(c, a, &mut uv),
            );
            next.extend([[a, ab, ca], [ab, b, bc], [ca, bc, c], [ab, bc, ca]]);
        }
        tris = next;
    }
    let eval = |p: [f64; 2]| surface_grid(&face.surface, &[p[0]], &[p[1]]).map(|g| g[0][0]);
    let mut points = Vec::with_capacity(uv.len());
    for p in &uv {
        points.push(eval(*p)?);
    }
    // Then to the screen tolerance: an edge whose parameter midpoint lies farther than
    // `tol` from its chord is split, and every triangle is split by its split edges
    // (1, 2 or 3), so neighbours always agree and no crack opens.
    if tol > 0.0 && tol.is_finite() {
        for _ in 0..TRIM_MAX_PASSES {
            let mut mid: std::collections::HashMap<(usize, usize), Option<usize>> =
                std::collections::HashMap::new();
            let mut any = false;
            for t in &tris {
                for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
                    let key = (a.min(b), a.max(b));
                    if mid.contains_key(&key) {
                        continue;
                    }
                    let m = [(uv[a][0] + uv[b][0]) / 2.0, (uv[a][1] + uv[b][1]) / 2.0];
                    let s = eval(m)?;
                    let chord = [0, 1, 2].map(|k| (points[a][k] + points[b][k]) / 2.0);
                    let dev = (0..3)
                        .map(|k| (s[k] - chord[k]).powi(2))
                        .sum::<f64>()
                        .sqrt();
                    let split = (dev > tol).then(|| {
                        uv.push(m);
                        points.push(s);
                        uv.len() - 1
                    });
                    any |= split.is_some();
                    mid.insert(key, split);
                }
            }
            if !any {
                break;
            }
            let at = |a: usize, b: usize| mid[&(a.min(b), a.max(b))];
            let mut next = Vec::with_capacity(tris.len() * 3);
            for t in &tris {
                // Rotate so the split edges are ab (one) or ab and bc (two).
                let mut r = *t;
                let n = [(r[0], r[1]), (r[1], r[2]), (r[2], r[0])]
                    .iter()
                    .filter(|(a, b)| at(*a, *b).is_some())
                    .count();
                for _ in 0..3 {
                    let ok = match n {
                        1 => at(r[0], r[1]).is_some(),
                        2 => at(r[2], r[0]).is_none(),
                        _ => true,
                    };
                    if ok {
                        break;
                    }
                    r = [r[1], r[2], r[0]];
                }
                let [a, b, c] = r;
                match (at(a, b), at(b, c), at(c, a)) {
                    (Some(x), Some(y), Some(z)) => {
                        next.extend([[a, x, z], [x, b, y], [z, y, c], [x, y, z]])
                    }
                    (Some(x), Some(y), None) => next.extend([[a, x, y], [x, b, y], [a, y, c]]),
                    (Some(x), None, None) => next.extend([[a, x, c], [x, b, c]]),
                    _ => next.push(r),
                }
            }
            if next.len() > TRIM_MAX_TRIANGLES {
                break;
            }
            tris = next;
        }
    }
    let tris = tris.into_iter().map(|t| t.map(|i| i as u32)).collect();
    Some((points, tris))
}

/// OURS: refinement passes toward the screen tolerance (each at most halves edges).
pub const TRIM_MAX_PASSES: usize = 12;

/// The name of the thread that built each display mesh, by object (tests).
#[cfg(test)]
pub(crate) static BUILT: std::sync::Mutex<std::collections::BTreeMap<[u8; 16], Vec<String>>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

/// Notes that this thread builds a display mesh for object `id` (tests).
pub(crate) fn count_built(_id: &[u8; 16]) {
    #[cfg(test)]
    {
        let mut built = BUILT.lock().unwrap_or_else(|e| e.into_inner());
        let thread = std::thread::current().name().unwrap_or("").to_string();
        built.entry(*_id).or_default().push(thread);
    }
}

/// Builds the shaded display mesh. NURBS faces are view-independent; exact solids use
/// their OCCT display from `exact` (trimmed faces, holes included).
/// `tol` is the display tolerance in world units (the view's pixel tolerance at the
/// finest visible scale): curved trimmed faces refine until within it.
pub fn shade(doc: &Document, exact: &crate::exact::Cache, tol: f64) -> Shaded {
    shade_parts(parts(doc, exact), tol)
}

/// One drawn geometry ([`flatten`]) as display reads it: an exact solid by its display
/// (None: not displayable yet), anything else by its geometry.
#[derive(Clone, Copy)]
pub enum Part<'a> {
    Exact(Option<&'a crate::exact::Display>),
    Geometry(&'a Geometry),
}

/// A part of the object with this index and id, and its colour.
type Drawn<'a> = (u32, &'a [u8; 16], Part<'a>, Option<[u8; 4]>);

fn parts<'a>(doc: &'a Document, exact: &'a crate::exact::Cache) -> impl Iterator<Item = Drawn<'a>> {
    in_draw_order(doc)
        .into_iter()
        .map(move |(owner, id, g, tint)| {
            let part = match g {
                Geometry::Solid(s) => Part::Exact(exact.get(id).or_else(|| exact.member(s))),
                _ => Part::Geometry(g),
            };
            (owner, id, part, tint)
        })
}

/// One object of a [`Snapshot`].
type SnapItem = (u32, [u8; 16], SnapPart, Option<[u8; 4]>);

/// What a display tessellation ([`shade`], [`wires`]) reads, owned: exact displays are
/// shared, other geometry copied, so the display worker can tessellate while the
/// document changes on the event loop (OURS).
pub struct Snapshot {
    items: Vec<SnapItem>,
}

enum SnapPart {
    Exact(Option<std::sync::Arc<crate::exact::Display>>),
    Geometry(Geometry),
}

impl Snapshot {
    pub fn new(doc: &Document, exact: &crate::exact::Cache) -> Self {
        let items = in_draw_order(doc)
            .into_iter()
            .map(|(owner, id, g, tint)| {
                let part = match g {
                    Geometry::Solid(s) => {
                        SnapPart::Exact(exact.get_shared(id).or_else(|| exact.member_shared(s)))
                    }
                    _ => SnapPart::Geometry(g.clone()),
                };
                (owner, *id, part, tint)
            })
            .collect();
        Self { items }
    }

    fn parts(&self) -> impl Iterator<Item = Drawn<'_>> {
        self.items.iter().map(|(o, id, p, t)| {
            let part = match p {
                SnapPart::Exact(d) => Part::Exact(d.as_deref()),
                SnapPart::Geometry(g) => Part::Geometry(g),
            };
            (*o, id, part, *t)
        })
    }

    /// [`shade`] of the snapshot.
    pub fn shade(&self, tol: f64) -> Shaded {
        shade_parts(self.parts(), tol)
    }

    /// [`wires`] of the snapshot.
    pub fn wires(&self, pixels_per_unit: f64) -> Wires {
        wires_parts(self.parts(), pixels_per_unit)
    }
}

fn shade_parts<'a>(parts: impl Iterator<Item = Drawn<'a>>, tol: f64) -> Shaded {
    let _t = crate::perf::span("rt:shade");
    let mut out = Shaded::default();
    for (owner, id, part, tint) in parts {
        match part {
            Part::Exact(d) => {
                if let Some(d) = d {
                    for (face, f) in d.faces.iter().enumerate() {
                        out.face_spans.push(FaceSpan {
                            owner,
                            face: face as u32,
                            start: out.positions.len() as u32,
                            len: f.vertices.len() as u32,
                        });
                        out.push_mesh(&f.vertices, &f.triangles, owner);
                    }
                }
            }
            Part::Geometry(Geometry::Brep { faces, .. }) => {
                count_built(id);
                for face in faces {
                    shade_face(face, tol, owner, &mut out);
                }
            }
            Part::Geometry(Geometry::Mesh {
                vertices,
                triangles,
            }) => out.push_mesh(vertices, triangles, owner),
            // Its limit normals shade it, not normals averaged from the triangles.
            Part::Geometry(Geometry::SubD(d)) => {
                let base = out.positions.len() as u32;
                out.positions.extend_from_slice(&d.positions);
                out.normals.extend_from_slice(&d.normals);
                for t in &d.triangles {
                    out.triangles.push(t.map(|i| base + i));
                    out.owner.push(owner);
                }
            }
            Part::Geometry(
                Geometry::Curve(_)
                | Geometry::Point(_)
                | Geometry::Points(_)
                | Geometry::Instance(_)
                | Geometry::Annotation { .. }
                | Geometry::Solid(_),
            ) => {}
        }
        out.tint.resize(out.owner.len(), tint);
    }
    out
}

/// Shades one brep face into `out` (owner `owner`): a planar face by its trimmed
/// outline, a trimmed face by its trims, else its untrimmed grid. The same mesh the view
/// draws, so a face picked as a sub-object is highlighted exactly where it is drawn.
pub fn shade_face(face: &crate::document::Face, tol: f64, owner: u32, out: &mut Shaded) {
    if face.planar && !face.outer_loop.is_empty() {
        let holes: Vec<Vec<P3>> = face.inner_loops.iter().map(|l| sample_loop(l)).collect();
        if out.push_polygon(&sample_loop(&face.outer_loop), &holes, owner) {
            return;
        }
    }
    let us = surface_params(&face.surface, 0);
    let vs = surface_params(&face.surface, 1);
    if !face.uv_loops.is_empty() {
        // A rectangle is a grid; cut into triangles from its two halves, a cylinder's side
        // was 8192 of them (#1264).
        if let [outer] = &face.uv_loops[..] {
            if let Some([u, v]) = trim_rectangle(&sample_loop(outer)) {
                let at = [params_within(&us, u), params_within(&vs, v)];
                let grid = grid_within(&face.surface, at, tol);
                let normals = grid.as_ref().and_then(|g| grid_normals(&face.surface, g));
                if let (Some((grid, _)), Some(normals)) = (grid, normals) {
                    let base = out.positions.len() as u32;
                    out.positions.extend(grid.iter().flatten());
                    out.normals.extend(normals);
                    out.push_cells(base, [grid.len(), grid[0].len()], owner);
                    return;
                }
            }
        }
        if let Some((v, t)) = trimmed_face(face, &us, &vs, tol) {
            out.push_mesh(&v, &t, owner);
            return;
        }
    }
    if let Some(grid) = surface_grid(&face.surface, &us, &vs) {
        out.push_grid(&grid, owner);
    }
}

/// Builds the wires at the current view's density: curves, brep edges, and an exact
/// solid's OCCT edges and trimmed isocurves.
pub fn wires(doc: &Document, pixels_per_unit: f64, exact: &crate::exact::Cache) -> Wires {
    wires_parts(parts(doc, exact), pixels_per_unit)
}

fn wires_parts<'a>(parts: impl Iterator<Item = Drawn<'a>>, pixels_per_unit: f64) -> Wires {
    let _t = crate::perf::span("rt:wires");
    let mut out = Wires {
        offsets: vec![0],
        ..Default::default()
    };
    let push = |pts: Vec<P3>, owner: u32, out: &mut Wires| {
        if pts.len() >= 2 {
            out.points.extend(pts);
            out.offsets.push(out.points.len() as u64);
            out.owner.push(owner);
        }
    };
    for (owner, _, part, tint) in parts {
        match part {
            Part::Geometry(Geometry::Curve(c)) => {
                push(sample_curve(c, pixels_per_unit), owner, &mut out)
            }
            Part::Geometry(Geometry::Brep { edges, .. }) => {
                for e in edges {
                    push(sample_curve(e, pixels_per_unit), owner, &mut out);
                }
            }
            Part::Exact(d) => {
                if let Some(d) = d {
                    // MEASURED (parity pair shade/kinds, every mode): today draws a
                    // solid's real edges only -- no isocurves, and no seam (a closed face's
                    // u = 0 / 2 pi edge, as on a sphere or cylinder side).
                    // Seam status is OCCT's (BRep_Tool::IsClosed), never a mesh guess.
                    for (i, line) in d.edges.iter().enumerate() {
                        if !d.edge_seams.get(i).copied().unwrap_or(false) {
                            push(line.clone(), owner, &mut out);
                        }
                    }
                }
            }
            Part::Geometry(Geometry::Annotation { lines, strokes, .. }) => {
                for l in lines.iter().chain(strokes) {
                    push(l.clone(), owner, &mut out);
                }
            }
            // A SubD's wires are the limit curves of its edges: smooth ones lighter
            // (as a solid's edges), creases in full.
            Part::Geometry(Geometry::SubD(d)) => {
                for e in &d.edges {
                    push(e.points.clone(), owner, &mut out);
                    out.solid_edge.resize(out.owner.len(), !e.crease);
                }
            }
            // A mesh's wires are its edges, each once (shared edges are not doubled).
            Part::Geometry(Geometry::Mesh {
                vertices,
                triangles,
            }) => {
                let mut seen = std::collections::BTreeSet::new();
                for t in triangles {
                    for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
                        let key = (a.min(b), a.max(b));
                        let (Some(p), Some(q)) =
                            (vertices.get(a as usize), vertices.get(b as usize))
                        else {
                            continue;
                        };
                        if a != b && seen.insert(key) {
                            push(vec![*p, *q], owner, &mut out);
                        }
                    }
                }
            }
            Part::Geometry(
                Geometry::Point(_)
                | Geometry::Points(_)
                | Geometry::Instance(_)
                | Geometry::Solid(_),
            ) => {}
        }
        out.tint.resize(out.owner.len(), tint);
        out.solid_edge
            .resize(out.owner.len(), matches!(part, Part::Exact(_)));
    }
    out
}

/// [`flatten`] lowest draw order first (creation order among equals), so what is higher
/// is drawn later.
fn in_draw_order(doc: &Document) -> Vec<Flat<'_>> {
    let mut out = flatten(doc);
    if !doc.draw_order.is_empty() {
        out.sort_by_key(|(_, id, ..)| doc.draw_order_of(id));
    }
    out
}

/// Every drawn geometry with its owner (object index) and id: a block instance's
/// members are drawn as parts of the instance.
pub type Flat<'a> = (u32, &'a [u8; 16], &'a Geometry, Option<[u8; 4]>);

/// ... and each instance member's own resolved colour.
pub fn flatten(doc: &Document) -> Vec<Flat<'_>> {
    fn walk<'a>(
        owner: u32,
        id: &'a [u8; 16],
        g: &'a Geometry,
        tint: Option<[u8; 4]>,
        out: &mut Vec<Flat<'a>>,
    ) {
        match g {
            Geometry::Instance(parts) => {
                for (p, c) in parts {
                    walk(owner, id, p, Some(*c), out);
                }
            }
            _ => out.push((owner, id, g, tint)),
        }
    }
    let mut out = Vec::new();
    for (k, o) in doc.objects.iter().enumerate() {
        walk(k as u32, &o.id, &o.geometry, None, &mut out);
    }
    out
}

/// Axis-aligned bounds of everything displayed.
pub fn bounds(shaded: &Shaded, wires: &Wires) -> Option<(P3, P3)> {
    let mut it = shaded.positions.iter().chain(wires.points.iter());
    let first = *it.next()?;
    Some(it.fold((first, first), |(lo, hi), p| {
        (
            [lo[0].min(p[0]), lo[1].min(p[1]), lo[2].min(p[2])],
            [hi[0].max(p[0]), hi[1].max(p[1]), hi[2].max(p[2])],
        )
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A mesh draws its edges as wires, each shared edge once: a quad split into two
    /// triangles is 5 edges (4 sides and the diagonal).
    #[test]
    fn mesh_wires_are_its_edges_once() {
        let mut doc = Document::default();
        doc.objects.push(crate::document::Object {
            id: [7; 16],
            color: [10, 20, 30, 255],
            geometry: Geometry::Mesh {
                vertices: vec![
                    [0.0, 0.0, 0.0],
                    [1.0, 0.0, 0.0],
                    [1.0, 1.0, 0.0],
                    [0.0, 1.0, 0.0],
                ],
                triangles: vec![[0, 1, 2], [0, 2, 3]],
            },
        });
        let w = wires(&doc, 1.0, &crate::exact::Cache::default());
        assert_eq!(w.owner.len(), 5);
        let mut segs: Vec<[P3; 2]> = (0..5)
            .map(|k| {
                let a = w.offsets[k] as usize;
                let (p, q) = (w.points[a], w.points[a + 1]);
                if p < q {
                    [p, q]
                } else {
                    [q, p]
                }
            })
            .collect();
        segs.sort_by(|a, b| a.partial_cmp(b).unwrap());
        segs.dedup();
        assert_eq!(segs.len(), 5, "no edge twice");
        assert!(
            segs.contains(&[[0.0, 0.0, 0.0], [1.0, 1.0, 0.0]]),
            "the diagonal"
        );
    }

    fn circle() -> NurbsCurve {
        // openNURBS' rational degree-2 circle, radius 2: 9 CVs.
        let s = std::f64::consts::FRAC_1_SQRT_2;
        let pts = [
            (2., 0., 1.),
            (2., 2., s),
            (0., 2., 1.),
            (-2., 2., s),
            (-2., 0., 1.),
            (-2., -2., s),
            (0., -2., 1.),
            (2., -2., s),
            (2., 0., 1.),
        ];
        let mut cvs = Vec::new();
        for (x, y, w) in pts {
            cvs.extend_from_slice(&[x * w, y * w, 0.0, w]);
        }
        NurbsCurve {
            order: 3,
            knots: vec![0., 0., 1., 1., 2., 2., 3., 3., 4., 4.],
            cvs,
            rational: true,
        }
    }

    #[test]
    fn circle_samples_lie_on_the_exact_circle_and_are_smooth() {
        let pts = sample_curve(&circle(), 0.0);
        assert!(pts.len() >= 72, "{} samples", pts.len()); // <= 5 degrees per segment
        for p in &pts {
            assert!((norm(*p) - 2.0).abs() < 1e-12, "{p:?}");
        }
    }

    #[test]
    fn each_span_is_sized_by_its_own_control_points() {
        // Degree 2: span 0 (CVs 0..3) is straight, span 1 (CVs 1..4) turns 90 degrees.
        let row = vec![
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [20.0, 0.0, 0.0],
            [20.0, 10.0, 0.0],
        ];
        let ts = params(3, &[0.0, 0.0, 1.0, 2.0, 2.0], &[row], 5.0, None, 256);
        let first = ts.iter().filter(|&&t| t < 1.0).count();
        let second = ts.iter().filter(|&&t| (1.0..2.0).contains(&t)).count();
        assert_eq!(first, 2, "{ts:?}");
        assert!(second >= 18, "{ts:?}");
    }

    #[test]
    fn wire_density_follows_zoom() {
        let far = sample_curve(&circle(), 1.0).len();
        let near = sample_curve(&circle(), 100.0).len();
        assert!(near > 2 * far, "near {near} far {far}");
    }

    #[test]
    fn rational_surface_grid_is_exact() {
        // Cylinder r=2 h=3: circle x line, u = circle, v = height.
        let c = circle();
        let mut cvs = Vec::new();
        for cv in c.cvs.chunks_exact(4) {
            for h in [0.0, 3.0] {
                cvs.extend_from_slice(&[cv[0], cv[1], h * cv[3], cv[3]]);
            }
        }
        let s = NurbsSurface {
            order: [3, 2],
            count: [9, 2],
            knots: [c.knots.clone(), vec![0., 1.]],
            cvs,
            rational: true,
        };
        let us = surface_params(&s, 0);
        let vs = surface_params(&s, 1);
        assert_eq!(vs.len(), 2, "straight direction must stay one segment");
        let grid = surface_grid(&s, &us, &vs).unwrap();
        for row in &grid {
            for p in row {
                assert!(((p[0] * p[0] + p[1] * p[1]).sqrt() - 2.0).abs() < 1e-12);
            }
            assert!((row[1][2] - 3.0).abs() < 1e-12);
        }
    }

    fn square(a: f64, b: f64) -> Vec<NurbsCurve> {
        let c = [[a, a], [b, a], [b, b], [a, b], [a, a]];
        c.windows(2)
            .map(|w| NurbsCurve {
                order: 2,
                knots: vec![0.0, 1.0],
                cvs: vec![w[0][0], w[0][1], 0.0, 1.0, w[1][0], w[1][1], 0.0, 1.0],
                rational: false,
            })
            .collect()
    }

    /// z = x^2 over [0,1]^2 (degree 2 in u, exact), parameters = (x, y).
    fn parabolic() -> NurbsSurface {
        let mut cvs = Vec::new();
        for (x, z) in [(0.0, 0.0), (0.5, 0.0), (1.0, 1.0)] {
            for y in [0.0, 1.0] {
                cvs.extend([x, y, z, 1.0]);
            }
        }
        NurbsSurface {
            order: [3, 2],
            count: [3, 2],
            knots: [vec![0.0, 0.0, 1.0, 1.0], vec![0.0, 1.0]],
            cvs,
            rational: false,
        }
    }

    fn face(surface: NurbsSurface) -> crate::document::Face {
        crate::document::Face {
            surface,
            planar: false,
            outer_loop: Vec::new(),
            inner_loops: Vec::new(),
            uv_loops: vec![square(0.0, 1.0), square(0.3, 0.7)],
        }
    }

    /// A trimmed curved face tessellates in its parameter domain: vertices lie on the
    /// surface, no triangle covers the hole, the hole's own area is missing, and the
    /// refinement reaches the untrimmed grid density.
    #[test]
    fn trimmed_curved_faces_tessellate_around_their_holes() {
        let f = face(parabolic());
        let us = surface_params(&f.surface, 0);
        let vs = surface_params(&f.surface, 1);
        let (v, t) = trimmed_face(&f, &us, &vs, 0.0).expect("a simple trimmed region");
        for p in &v {
            assert!((p[2] - p[0] * p[0]).abs() < 1e-12, "on the surface: {p:?}");
        }
        let mut area_xy = 0.0;
        for tri in &t {
            let [a, b, c] = tri.map(|k| v[k as usize]);
            area_xy += ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])).abs() / 2.0;
            let m = [(a[0] + b[0] + c[0]) / 3.0, (a[1] + b[1] + c[1]) / 3.0];
            assert!(
                !(m[0] > 0.3 && m[0] < 0.7 && m[1] > 0.3 && m[1] < 0.7),
                "a triangle in the hole"
            );
        }
        assert!(
            (area_xy - (1.0 - 0.16)).abs() < 1e-9,
            "projected area {area_xy}"
        );
        assert!(
            t.len() > 2 * (us.len() - 1),
            "refined: {} triangles",
            t.len()
        );
    }

    /// Refined to the screen tolerance: every triangle's flat centroid lies within
    /// (about) `tol` of the surface, and a finer tolerance makes more triangles.
    #[test]
    fn trimmed_faces_refine_to_the_screen_tolerance() {
        let f = face(parabolic());
        let us = surface_params(&f.surface, 0);
        let vs = surface_params(&f.surface, 1);
        let mut counts = Vec::new();
        for tol in [2e-3, 4e-4, 1e-4] {
            let (v, t) = trimmed_face(&f, &us, &vs, tol).unwrap();
            let mut worst: f64 = 0.0;
            for tri in &t {
                let [a, b, c] = tri.map(|k| v[k as usize]);
                let m = [0, 1, 2].map(|k| (a[k] + b[k] + c[k]) / 3.0);
                // z = x^2 is convex: the flat centroid lies above the surface.
                worst = worst.max(m[2] - m[0] * m[0]);
            }
            assert!(worst <= 2.0 * tol, "tol {tol}: deviation {worst}");
            counts.push(t.len());
        }
        assert!(
            counts[0] <= counts[1] && counts[1] < counts[2],
            "{counts:?}"
        );
    }

    fn line(a: [f64; 2], b: [f64; 2]) -> NurbsCurve {
        NurbsCurve {
            order: 2,
            rational: false,
            knots: vec![0.0, 1.0],
            cvs: vec![a[0], a[1], 0.0, 1.0, b[0], b[1], 0.0, 1.0],
        }
    }

    /// A loop through `at`, as straight trim curves.
    fn trims(at: &[[f64; 2]]) -> Vec<NurbsCurve> {
        (0..at.len())
            .map(|k| line(at[k], at[(k + 1) % at.len()]))
            .collect()
    }

    /// A face trimmed to a rectangle is a grid inside the screen tolerance with the
    /// surface's own normals, of far fewer triangles than the same face cut up (#1264).
    #[test]
    fn a_face_trimmed_to_a_rectangle_is_a_grid() {
        let mut f = face(parabolic());
        f.uv_loops = vec![trims(&[[0.1, 0.2], [0.9, 0.2], [0.9, 0.7], [0.1, 0.7]])];
        let us = surface_params(&f.surface, 0);
        let vs = surface_params(&f.surface, 1);
        let corner = |u, v| surface_grid(&f.surface, &[u], &[v]).unwrap()[0][0];
        let (lo, hi) = (corner(0.1, 0.2), corner(0.9, 0.7));
        let mut counts = Vec::new();
        for tol in [2e-3, 1e-4] {
            let mut out = Shaded::default();
            shade_face(&f, tol, 7, &mut out);
            let (_, cut) = trimmed_face(&f, &us, &vs, tol).unwrap();
            assert!(out.triangles.len() * 4 < cut.len(), "{tol}: {}", cut.len());
            assert_eq!(out.owner, vec![7; out.triangles.len()]);
            for t in &out.triangles {
                let [a, b, c] = t.map(|k| out.positions[k as usize]);
                let m = [0, 1, 2].map(|k| (a[k] + b[k] + c[k]) / 3.0);
                assert!(m[2] - m[0] * m[0] <= 2.0 * tol, "{tol}: {m:?}");
            }
            let (mut small, mut large) = ([f64::MAX; 2], [f64::MIN; 2]);
            for (p, n) in out.positions.iter().zip(&out.normals) {
                assert!((p[2] - p[0] * p[0]).abs() < 1e-9, "on the surface: {p:?}");
                let want = unit([-2.0 * p[0], 0.0, 1.0]);
                assert!(dot(*n, want).abs() > 1.0 - 1e-8, "{p:?}: {n:?}");
                for k in 0..2 {
                    small[k] = small[k].min(p[k]);
                    large[k] = large[k].max(p[k]);
                }
            }
            for k in 0..2 {
                assert!((small[k] - lo[k].min(hi[k])).abs() < 1e-9);
                assert!((large[k] - lo[k].max(hi[k])).abs() < 1e-9);
            }
            counts.push(out.triangles.len());
        }
        assert!(counts[0] < counts[1], "finer when nearer: {counts:?}");
    }

    /// Only a loop along all four borders is a rectangle.
    #[test]
    fn other_trims_are_not_taken_for_a_rectangle() {
        let of = |at: &[[f64; 2]]| trim_rectangle(&sample_loop(&trims(at)));
        let square = [[0.0, 0.0], [2.0, 0.0], [2.0, 1.0], [0.0, 1.0]];
        assert_eq!(of(&square), Some([[0.0, 2.0], [0.0, 1.0]]));
        let split = [[0.0, 0.0], [0.5, 0.0], [2.0, 0.0], [2.0, 1.0], [0.0, 1.0]];
        assert_eq!(of(&split), of(&square), "a side in two parts");
        for other in [
            &[[0.0, 0.0], [2.0, 0.0], [2.0, 1.0]][..],
            &[[0.0, 0.0], [2.0, 0.0], [2.0, 0.9], [1.9, 1.0], [0.0, 1.0]],
            &[
                [0.0, 0.0],
                [2.0, 0.0],
                [2.0, 1.0],
                [1.0, 1.0],
                [1.0, 0.5],
                [0.0, 0.5],
            ],
            &[[1.0, 0.0], [2.0, 0.5], [1.0, 1.0], [0.0, 0.5]],
            // Along two borders and back.
            &[[0.0, 0.0], [2.0, 0.0], [2.0, 1.0], [2.0, 0.0]],
        ] {
            assert_eq!(of(other), None, "{other:?}");
        }
    }

    /// The scene passes its view tolerance: zoomed in on a curved trimmed face, the
    /// shaded mesh is finer than zoomed out.
    #[test]
    fn the_scene_refines_trimmed_faces_as_the_view_zooms_in() {
        let doc = Document {
            objects: vec![crate::document::Object {
                id: [7; 16],
                color: [0; 4],
                geometry: Geometry::Brep {
                    faces: vec![face(parabolic())],
                    edges: Vec::new(),
                },
            }],
            ..Default::default()
        };
        let mut scene = crate::Scene::new(doc, 800.0, 600.0);
        scene.maximize(true);
        scene.camera_mut().zoom_extents([-50.0; 3], [50.0; 3]);
        scene.refresh_wires();
        let far = scene.shaded.triangles.len();
        scene
            .camera_mut()
            .zoom_extents([0.0, 0.0, 0.0], [0.05, 0.05, 0.01]);
        assert!(scene.refresh_wires());
        let near = scene.shaded.triangles.len();
        assert!(near > far, "near {near} far {far}");
    }

    /// The shaded display uses the trimmed tessellation for a curved trimmed face (not
    /// the untrimmed grid).
    #[test]
    fn shading_a_curved_trimmed_face_leaves_its_hole_open() {
        let doc = Document {
            objects: vec![crate::document::Object {
                id: [7; 16],
                color: [0; 4],
                geometry: Geometry::Brep {
                    faces: vec![face(parabolic())],
                    edges: Vec::new(),
                },
            }],
            ..Default::default()
        };
        let sh = shade(&doc, &crate::exact::Cache::default(), 0.0);
        assert!(!sh.triangles.is_empty());
        for t in &sh.triangles {
            let [a, b, c] = t.map(|k| sh.positions[k as usize]);
            let m = [(a[0] + b[0] + c[0]) / 3.0, (a[1] + b[1] + c[1]) / 3.0];
            assert!(!(m[0] > 0.3 && m[0] < 0.7 && m[1] > 0.3 && m[1] < 0.7));
        }
    }
}
