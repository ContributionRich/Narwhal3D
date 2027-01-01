// SPDX-License-Identifier: GPL-3.0-or-later
//! XNURBS-style N-sided patch fill: one trimmed surface filling a closed loop
//! of any number of curves / surface edges, G0 or G1 to each neighbouring
//! surface (G2 is deferred, see below).
//!
//! Rust port of the Patch solver in `blender_nurbs/patch.py` from
//! [blender-nurbs](https://github.com/cekuhnen/blender-nurbs) v0.21.1 by
//! cekuhnen, GPL-3.0-or-later (see THIRD_PARTY_NOTICES). The algorithm:
//! sample and chain the loop, split it into four chains at the sharpest
//! corners whose Coons patch bends least, lay each chain out in (u, v) with
//! its turning within the surface, then solve one even CV net past the loop
//! (position on every edge sample, neighbour tangent planes for G1, guides
//! through the interior) with thin-plate + CV-net fairness, reprojecting the
//! samples onto the solved surface once. This module returns the untrimmed
//! net, its knots and the samples' (u, v); trimming to the loop is the
//! caller's kernel step.
//!
//! Deviations from upstream v0.21.1 (Phase 1): no G2 Gauss-Newton and no
//! geometric fairness passes yet — a G2 request is solved as G1 and flagged
//! in [`QuadSolution::g2_as_g1`]; corner tangents come from the sampled
//! cubic fit (upstream's exact-source-tangent path needs its kernel).

use crate::math::{gauss_legendre, Vec3};
use crate::nurbs::{basis_derivs, find_span, uniform_clamped_knots};
use crate::spec::Continuity;

pub type XnurbsResult<T> = Result<T, String>;

/// One side of the loop: boundary samples by arc length, and for a surface
/// edge the neighbour's unit normal `N`, the unit cross direction `B`
/// (tangent to the neighbour, pointing away from it) and the neighbour's
/// normal curvature `K` in direction `B` at every sample. `param` is the
/// source curve's parameter at the samples, normalised to [0, 1].
#[derive(Clone, Debug)]
pub struct Side {
    pub points: Vec<Vec3>,
    pub normals: Option<Vec<Vec3>>,
    pub cross: Option<Vec<Vec3>>,
    pub curvature: Option<Vec<f64>>,
    /// Neighbour face's outward normal (surface orientation), for flipping
    /// the net so its normal agrees with the neighbours. Optional.
    pub outward: Option<Vec<Vec3>>,
    pub param: Vec<f64>,
}

impl Side {
    pub fn curve(points: Vec<Vec3>) -> XnurbsResult<Self> {
        Self::build(points, None, None, None, None)
    }

    pub fn surface(
        points: Vec<Vec3>,
        normals: Vec<Vec3>,
        cross: Vec<Vec3>,
        curvature: Vec<f64>,
    ) -> XnurbsResult<Self> {
        Self::build(points, Some(normals), Some(cross), Some(curvature), None)
    }

    fn build(
        points: Vec<Vec3>,
        normals: Option<Vec<Vec3>>,
        cross: Option<Vec<Vec3>>,
        curvature: Option<Vec<f64>>,
        outward: Option<Vec<Vec3>>,
    ) -> XnurbsResult<Self> {
        let n = points.len();
        if n < 2 {
            return Err("a patch side needs at least 2 samples".into());
        }
        for (name, v) in [
            ("normals", normals.as_ref().map(Vec::len)),
            ("cross", cross.as_ref().map(Vec::len)),
            ("curvature", curvature.as_ref().map(Vec::len)),
            ("outward", outward.as_ref().map(Vec::len)),
        ] {
            if let Some(m) = v {
                if m != n {
                    return Err(format!("side {name} has {m} samples, points have {n}"));
                }
            }
        }
        if !points.iter().all(|p| p.is_finite()) {
            return Err("a patch side has a non-finite point".into());
        }
        let param = (0..n).map(|i| i as f64 / (n - 1) as f64).collect();
        Ok(Self {
            points,
            normals,
            cross,
            curvature,
            outward,
            param,
        })
    }

    pub fn has_surface(&self) -> bool {
        self.normals.is_some()
    }

    pub fn reversed(&self) -> Self {
        let rev = |v: &Option<Vec<Vec3>>| v.as_ref().map(|a| a.iter().rev().copied().collect());
        Self {
            points: self.points.iter().rev().copied().collect(),
            normals: rev(&self.normals),
            cross: rev(&self.cross),
            curvature: self
                .curvature
                .as_ref()
                .map(|a| a.iter().rev().copied().collect()),
            outward: rev(&self.outward),
            param: self.param.iter().rev().map(|t| 1.0 - t).collect(),
        }
    }
}

/// Per-input fit report, outside eased corner zones.
#[derive(Clone, Debug)]
pub struct SideFit {
    /// Largest gap to the side, relative to the side's length.
    pub gap_rel: f64,
    /// Largest angle (degrees) between the patch normal and the neighbour's.
    pub angle_deg: f64,
}

#[derive(Clone, Debug)]
pub struct SolveQuadOptions {
    pub nu: usize,
    pub nv: usize,
    /// Polynomial degree both ways (upstream default 5; 3 is lighter).
    pub degree: usize,
    pub fair: f64,
    /// Net margin past the loop, as a share of the layout box.
    pub margin: f64,
    pub g0w: f64,
    pub g1w: f64,
    /// Thin-plate fairness weight (`fw` upstream).
    pub fairness_weight: f64,
    /// CV-net fairness weight (`cw` upstream).
    pub net_fairness_weight: f64,
    /// Extra G0 weight where a corner ease lets the shape bend (`g0ease`).
    pub g0_ease: f64,
    /// Interior guide curves (sampled points, world space).
    pub guides: Vec<Vec<Vec3>>,
    pub guide_weight: f64,
    /// Fixed base corners: indices into the flat loop (junctions once).
    pub corners: Option<[usize; 4]>,
    pub reproject: bool,
}

impl Default for SolveQuadOptions {
    fn default() -> Self {
        Self {
            nu: 24,
            nv: 24,
            degree: 5,
            fair: 1.0,
            margin: 0.12,
            g0w: 100.0,
            g1w: 30.0,
            fairness_weight: 4.5e-3,
            net_fairness_weight: 0.02,
            g0_ease: 10.0,
            guides: Vec::new(),
            guide_weight: 1.0,
            corners: None,
            reproject: true,
        }
    }
}

#[derive(Clone, Debug)]
pub struct QuadSolution {
    /// CV grid `[i][j]` (u rows x v rows), world space.
    pub cvs: Vec<Vec<Vec3>>,
    pub knots_u: Vec<f64>,
    pub knots_v: Vec<f64>,
    pub degree: usize,
    /// Base corners chosen, indices into the flat loop.
    pub corners: [usize; 4],
    /// Input order of the sides as given: (input index, reversed) chaining.
    pub order: Vec<(usize, bool)>,
    /// (u, v) of every input side's samples on the final surface, in the
    /// input's own direction.
    pub sample_uv: Vec<Vec<[f64; 2]>>,
    /// (u, v) of every guide curve's points on the final surface.
    pub guide_uv: Vec<Vec<[f64; 2]>>,
    /// Largest guide deviation (world units), away from the loop.
    pub guide_dev: f64,
    /// Per-input fit errors.
    pub side_fits: Vec<SideFit>,
    /// Per input: true where G2 was requested and (for now) solved as G1.
    pub g2_as_g1: Vec<bool>,
    /// CV (u) direction was flipped to agree with the neighbours' faces.
    pub flipped: bool,
}

/// The loop as one closed polyline (junctions once) and the arc length at
/// every point (M + 1 values, the last closing the loop).
fn flat_loop(sides: &[Side]) -> (Vec<Vec3>, Vec<f64>) {
    let mut p = Vec::new();
    for sd in sides {
        p.extend_from_slice(&sd.points[..sd.points.len() - 1]);
    }
    let m = p.len();
    let mut cum = vec![0.0; m + 1];
    for i in 0..m {
        cum[i + 1] = cum[i] + p[i].distance(p[(i + 1) % m]);
    }
    (p, cum)
}

/// Greedy head-to-tail chaining of the sides: [(index, reversed)] and the
/// closing gap between the loop's end and its start.
pub fn chain(sides: &[Side]) -> (Vec<(usize, bool)>, f64) {
    let mut order = vec![(0usize, false)];
    let mut rest: Vec<usize> = (1..sides.len()).collect();
    while !rest.is_empty() {
        let (k0, rv) = *order.last().unwrap();
        let end = if rv {
            sides[k0].points[0]
        } else {
            *sides[k0].points.last().unwrap()
        };
        let mut best = 0usize;
        let mut best_d = f64::INFINITY;
        for (ri, &i) in rest.iter().enumerate() {
            for q in [sides[i].points[0], *sides[i].points.last().unwrap()] {
                let d = end.distance(q);
                if d < best_d {
                    best_d = d;
                    best = ri;
                }
            }
        }
        let k = rest.remove(best);
        let rev = end.distance(*sides[k].points.last().unwrap()) < end.distance(sides[k].points[0]);
        order.push((k, rev));
    }
    let (k0, rv) = *order.last().unwrap();
    let end = if rv {
        sides[k0].points[0]
    } else {
        *sides[k0].points.last().unwrap()
    };
    let gap = end.distance(sides[0].points[0]);
    (order, gap)
}

fn bbox_diag(points: &[Vec3]) -> f64 {
    let mut lo = Vec3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY);
    let mut hi = Vec3::new(f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
    for p in points {
        lo = lo.min(*p);
        hi = hi.max(*p);
    }
    (hi - lo).norm()
}

/// Does the closed 2D polygon `q` cross itself (non-adjacent segments)?
fn self_intersects(q: &[[f64; 2]]) -> bool {
    let n = q.len();
    if n < 4 {
        return false;
    }
    let seg = |i: usize| {
        let a = q[i % n];
        let b = q[(i + 1) % n];
        (a, [b[0] - a[0], b[1] - a[1]])
    };
    for i in 0..n {
        let (p, r) = seg(i);
        let j_end = if i > 0 { n } else { n - 1 };
        for j in (i + 2)..j_end {
            let (qq, s) = seg(j);
            let rxs = r[0] * s[1] - r[1] * s[0];
            if rxs.abs() <= 1e-15 {
                continue;
            }
            let qp = [qq[0] - p[0], qq[1] - p[1]];
            let t = (qp[0] * s[1] - qp[1] * s[0]) / rxs;
            let w = (qp[0] * r[1] - qp[1] * r[0]) / rxs;
            if (1e-9..1.0 - 1e-9).contains(&t) && (1e-9..1.0 - 1e-9).contains(&w) {
                return true;
            }
        }
    }
    false
}

/// Points at the fractions `t` of the loop's arc from point `i0` to `i1`
/// (wrapping).
fn chain_pts(p: &[Vec3], cum: &[f64], i0: usize, i1: usize, t: &[f64]) -> Vec<Vec3> {
    let m = p.len();
    let total = cum[m];
    let s0 = cum[i0];
    let s1 = if i1 > i0 { cum[i1] } else { cum[i1] + total };
    let mut cc: Vec<f64> = cum[..m].to_vec();
    cc.extend(cum[..m].iter().map(|c| c + total));
    cc.push(2.0 * total);
    let mut ext_p: Vec<Vec3> = p.to_vec();
    ext_p.extend_from_slice(p);
    ext_p.push(p[0]);
    let interp = |s: f64, d: usize| -> f64 {
        let k = cc.partition_point(|&c| c < s);
        let k = k.clamp(1, cc.len() - 1);
        let (a, b) = (cc[k - 1], cc[k]);
        let f = if b > a { (s - a) / (b - a) } else { 0.0 };
        ext_p[k - 1].component(d) + f * (ext_p[k].component(d) - ext_p[k - 1].component(d))
    };
    t.iter()
        .map(|&f| {
            let s = s0 + f * (s1 - s0);
            Vec3::new(interp(s, 0), interp(s, 1), interp(s, 2))
        })
        .collect()
}

/// Discrete Coons patch (g x g) of the four chains between corners `idx`.
fn coons(p: &[Vec3], cum: &[f64], idx: &[usize; 4], g: usize) -> Vec<Vec<Vec3>> {
    let t: Vec<f64> = (0..g).map(|i| i as f64 / (g - 1) as f64).collect();
    let c0 = chain_pts(p, cum, idx[0], idx[1], &t);
    let c1 = chain_pts(p, cum, idx[1], idx[2], &t);
    let mut c2 = chain_pts(p, cum, idx[2], idx[3], &t);
    c2.reverse();
    let mut c3 = chain_pts(p, cum, idx[3], idx[0], &t);
    c3.reverse();
    let mut s = vec![vec![Vec3::zero(); g]; g];
    for i in 0..g {
        for j in 0..g {
            let (u, v) = (t[i], t[j]);
            s[i][j] = c0[i] * (1.0 - v) + c2[i] * v + c3[j] * (1.0 - u) + c1[j] * u
                - (c0[0] * ((1.0 - u) * (1.0 - v))
                    + c0[g - 1] * (u * (1.0 - v))
                    + c2[0] * ((1.0 - u) * v)
                    + c2[g - 1] * (u * v));
        }
    }
    s
}

fn coons_energy(s: &[Vec<Vec3>], size: f64) -> f64 {
    let g = s.len();
    let h = 1.0 / (g - 1) as f64;
    let mut e = 0.0;
    for i in 1..g - 1 {
        for j in 0..g {
            let d = (s[i + 1][j] - s[i][j] * 2.0 + s[i - 1][j]) / (h * h);
            e += d.norm_sq();
        }
    }
    for i in 0..g {
        for j in 1..g - 1 {
            let d = (s[i][j + 1] - s[i][j] * 2.0 + s[i][j - 1]) / (h * h);
            e += d.norm_sq();
        }
    }
    for i in 0..g - 1 {
        for j in 0..g - 1 {
            let d = (s[i + 1][j + 1] - s[i + 1][j] - s[i][j + 1] + s[i][j]) / (h * h);
            e += 2.0 * d.norm_sq();
        }
    }
    e * h * h / (size * size)
}

/// Turning (radians) at every loop point within the plane normal to `nrm`:
/// positive toward the loop's inside (convex), negative at a reflex corner.
fn signed_turning(p: &[Vec3], nrm: &[Vec3]) -> Vec<f64> {
    let m = p.len();
    (0..m)
        .map(|i| {
            let mut ti = p[i] - p[(i + m - 1) % m];
            let mut to = p[(i + 1) % m] - p[i];
            ti = ti - nrm[i] * ti.dot(nrm[i]);
            to = to - nrm[i] * to.dot(nrm[i]);
            ti.cross(to).dot(nrm[i]).atan2(ti.dot(to))
        })
        .collect()
}

fn grad_axis(grid: &[Vec<Vec3>], axis: usize, i: usize, j: usize) -> Vec3 {
    let g = grid.len();
    let get = |i: usize, j: usize| grid[i][j];
    if axis == 0 {
        if i == 0 {
            get(1, j) - get(0, j)
        } else if i == g - 1 {
            get(g - 1, j) - get(g - 2, j)
        } else {
            (get(i + 1, j) - get(i - 1, j)) * 0.5
        }
    } else if j == 0 {
        get(i, 1) - get(i, 0)
    } else if j == g - 1 {
        get(i, g - 1) - get(i, g - 2)
    } else {
        (get(i, j + 1) - get(i, j - 1)) * 0.5
    }
}

/// Loop normals made one-sided: walk the loop flipping any normal that
/// turns against its predecessor, then orient so the loop turns positively.
fn consistent(p: &[Vec3], nn_in: &[Vec3]) -> Vec<Vec3> {
    let mut nn: Vec<Vec3> = nn_in.to_vec();
    for i in 1..nn.len() {
        if nn[i].dot(nn[i - 1]) < 0.0 {
            nn[i] = -nn[i];
        }
    }
    if signed_turning(p, &nn).iter().sum::<f64>() < 0.0 {
        for v in &mut nn {
            *v = -*v;
        }
    }
    nn
}

/// Unit normals of the four chains' Coons patch at every loop point,
/// oriented so u x v is CCW.
fn loop_normals(p: &[Vec3], cum: &[f64], idx: &[usize; 4], g: usize) -> Vec<Vec3> {
    let s = coons(p, cum, idx, g);
    let mut normals = vec![vec![Vec3::zero(); g]; g];
    for i in 0..g {
        for j in 0..g {
            let n = grad_axis(&s, 0, i, j).cross(grad_axis(&s, 1, i, j));
            normals[i][j] = n.normalized().unwrap_or(Vec3::new(0.0, 0.0, 1.0));
        }
    }
    let m = p.len();
    let total = cum[m];
    let mut out = vec![Vec3::zero(); m];
    for q in 0..4 {
        let a = idx[q];
        let b = idx[(q + 1) % 4];
        let sa = cum[a];
        let sb = if b > a { cum[b] } else { cum[b] + total };
        let mut k = a;
        loop {
            let i = k % m;
            let s_i = if cum[i] >= sa - 1e-12 {
                cum[i]
            } else {
                cum[i] + total
            };
            let f = ((s_i - sa) / (sb - sa).max(1e-30)).clamp(0.0, 1.0);
            let r = (f * (g - 1) as f64).round() as usize;
            out[i] = match q {
                0 => normals[r][0],
                1 => normals[g - 1][r],
                2 => normals[g - 1 - r][g - 1],
                _ => normals[0][g - 1 - r],
            };
            if i == b % m {
                break;
            }
            k += 1;
            if k > a + 4 * m {
                break;
            }
        }
    }
    consistent(p, &out)
}

/// The loop's area normal (Newell), at every point, oriented so the loop
/// turns positively about it overall.
fn newell_normals(p: &[Vec3]) -> Vec<Vec3> {
    let m = p.len();
    let mut n = Vec3::zero();
    for i in 0..m {
        n += p[i].cross(p[(i + 1) % m]);
    }
    let n = n.normalized().unwrap_or(Vec3::new(0.0, 0.0, 1.0));
    let nn = vec![n; m];
    let nn = if signed_turning(p, &nn).iter().sum::<f64>() < 0.0 {
        vec![-n; m]
    } else {
        nn
    };
    nn
}

/// Loop normals independent of the corner choice: the Coons patch spanned
/// between the quarter-length points.
fn probe_normals(p: &[Vec3], cum: &[f64]) -> Vec<Vec3> {
    let m = p.len();
    let total = cum[m];
    let mut idx: Vec<usize> = (0..4)
        .map(|q| {
            let target = q as f64 * total / 4.0;
            (0..m)
                .min_by(|&a, &b| {
                    (cum[a] - target)
                        .abs()
                        .partial_cmp(&(cum[b] - target).abs())
                        .unwrap()
                })
                .unwrap()
        })
        .collect();
    if idx.iter().collect::<std::collections::HashSet<_>>().len() < 4 {
        idx = (0..4).map(|q| q * m / 4).collect();
    }
    let idx4 = [idx[0], idx[1], idx[2], idx[3]];
    loop_normals(p, cum, &idx4, 48)
}

fn combinations4(cand: &[usize]) -> Vec<[usize; 4]> {
    let mut out = Vec::new();
    let n = cand.len();
    for a in 0..n {
        for b in (a + 1)..n {
            for c in (b + 1)..n {
                for d in (c + 1)..n {
                    out.push([cand[a], cand[b], cand[c], cand[d]]);
                }
            }
        }
    }
    out
}

/// The four loop points (indices into the flat loop) the patch's base is
/// spanned between: among the sharpest corners, the four whose Coons patch
/// bends least; a loop with fewer corners gets the rest where they split
/// the longest stretches between them evenly. `fixed` loop indices must be
/// among them. `sides` must be in loop order.
pub fn corners(sides: &[Side], fixed: &[usize]) -> XnurbsResult<[usize; 4]> {
    let (p, cum) = flat_loop(sides);
    let m = p.len();
    if m < 4 {
        return Err("patch loop has fewer than 4 samples".into());
    }
    let mut fixed_sorted: Vec<usize> = fixed.iter().map(|&i| i % m).collect();
    fixed_sorted.sort_unstable();
    fixed_sorted.dedup();
    if fixed_sorted.len() >= 4 {
        return Ok([
            fixed_sorted[0],
            fixed_sorted[1],
            fixed_sorted[2],
            fixed_sorted[3],
        ]);
    }
    let size = bbox_diag(&p).max(1e-30);
    let mut tr: Vec<f64> = signed_turning(&p, &probe_normals(&p, &cum))
        .iter()
        .map(|t| t.to_degrees())
        .collect();
    let tr_newell: Vec<f64> = signed_turning(&p, &newell_normals(&p))
        .iter()
        .map(|t| t.to_degrees())
        .collect();
    for i in 0..m {
        if tr[i] < 0.0 && tr_newell[i] >= 0.0 {
            tr[i] = -tr[i];
        }
    }
    let total = cum[m];
    let near = 0.03 * total;
    let mut cand: Vec<usize> = fixed_sorted.clone();
    let mut order: Vec<usize> = (0..m).collect();
    order.sort_by(|&a, &b| tr[b].partial_cmp(&tr[a]).unwrap());
    let circ_dist = |a: usize, b: usize| {
        let d = (cum[a] - cum[b]).abs();
        d.min(total - d)
    };
    for &i in &order {
        if tr[i] < 25.0 || cand.len() >= 8 + fixed_sorted.len() {
            break;
        }
        if cand.iter().all(|&j| circ_dist(i, j) > near) {
            cand.push(i);
        }
    }
    if cand.len() < 4 {
        let base: Vec<usize> = if cand.is_empty() {
            vec![0]
        } else {
            cand.clone()
        };
        let base_sorted: Vec<usize> = {
            let mut b = base.clone();
            b.sort_unstable();
            b
        };
        let nb = base_sorted.len();
        let gaps: Vec<f64> = (0..nb)
            .map(|k| {
                let end = if k + 1 < nb {
                    cum[base_sorted[k + 1]]
                } else {
                    cum[base_sorted[0]] + total
                };
                end - cum[base_sorted[k]]
            })
            .collect();
        let mut split = vec![0usize; nb];
        for _ in 0..(4 - nb) {
            let mut best_k = 0usize;
            let mut best_v = f64::NEG_INFINITY;
            for k in 0..nb {
                let v = gaps[k] / (split[k] + 1) as f64;
                if v > best_v {
                    best_v = v;
                    best_k = k;
                }
            }
            split[best_k] += 1;
        }
        for &i in &base {
            if !cand.contains(&i) {
                cand.push(i);
            }
        }
        for k in 0..nb {
            for j in 1..=split[k] {
                let s = (cum[base_sorted[k]] + gaps[k] * j as f64 / (split[k] + 1) as f64) % total;
                let idx = (0..m)
                    .min_by(|&a, &b| (cum[a] - s).abs().partial_cmp(&(cum[b] - s).abs()).unwrap())
                    .unwrap();
                if !cand.contains(&idx) {
                    cand.push(idx);
                }
            }
        }
    }
    cand.sort_unstable();
    cand.dedup();
    let mut best: Option<(f64, [usize; 4])> = None;
    for combo in combinations4(&cand) {
        if !fixed_sorted.iter().all(|f| combo.contains(f)) {
            continue;
        }
        let e = coons_energy(&coons(&p, &cum, &combo, 14), size);
        let lens: Vec<f64> = (0..4)
            .map(|k| {
                let end = if k < 3 {
                    cum[combo[k + 1]]
                } else {
                    cum[combo[0]] + total
                };
                end - cum[combo[k]]
            })
            .collect();
        let bal = lens[0].max(lens[2]) / lens[0].min(lens[2]).max(1e-30)
            + lens[1].max(lens[3]) / lens[1].min(lens[3]).max(1e-30);
        let sc = e * (1.0 + 0.25 * (bal - 2.0));
        if best.as_ref().is_none_or(|(bs, _)| sc < *bs) {
            best = Some((sc, combo));
        }
    }
    best.map(|x| x.1)
        .ok_or_else(|| "no four corners found for the patch loop".into())
}

/// Share of a corner's turning (radians, within the surface) kept in the
/// (u, v) layout of a chain: half for ordinary corners, all of it at inward
/// corners and sharp spikes (over ~95 degrees of turning).
fn corner_kappa(t: f64) -> f64 {
    let d = t.to_degrees();
    if d < -10.0 {
        1.0
    } else if d <= 95.0 {
        0.5
    } else {
        (0.5 + 0.5 * (d - 95.0) / 25.0).min(1.0)
    }
}

/// (u, v) of every side sample: the four corners at the unit square's
/// corners, each chain laid out with its own lengths and its turning WITHIN
/// the surface (geodesic: a corner where a floor edge meets a wall edge
/// turns, an arch around a tube does not), scaled onto its chord. A chain
/// with a corner inside thus bulges past the square instead of being forced
/// straight. `sides` must be in loop order.
pub fn layout_quad(sides: &[Side], idx: &[usize; 4]) -> XnurbsResult<Vec<Vec<[f64; 2]>>> {
    let (p, cum) = flat_loop(sides);
    let m = p.len();
    let nrm = loop_normals(&p, &cum, idx, 48);
    let mut turn = vec![0.0; m];
    let mut seg = vec![0.0; m];
    for i in 0..m {
        let mut ti = p[i] - p[(i + m - 1) % m];
        let mut to = p[(i + 1) % m] - p[i];
        ti = ti - nrm[i] * ti.dot(nrm[i]);
        to = to - nrm[i] * to.dot(nrm[i]);
        turn[i] = ti.cross(to).dot(nrm[i]).atan2(ti.dot(to));
        seg[i] = p[i].distance(p[(i + 1) % m]);
    }
    let kmul: Vec<f64> = turn.iter().map(|&t| corner_kappa(t) / 0.5).collect();
    let corners2: [[f64; 2]; 4] = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
    // Per chain: loop indices, and the start/end bend weights.
    let mut chains: Vec<(Vec<usize>, Vec<f64>, Vec<f64>)> = Vec::with_capacity(4);
    for q in 0..4 {
        let a = idx[q];
        let b = idx[(q + 1) % 4];
        let end = if b > a { b } else { b + m };
        let ks: Vec<usize> = (a..=end).map(|k| k % m).collect();
        let mut f = vec![0.0];
        let mut acc = 0.0;
        for w in ks.windows(2) {
            acc += seg[w[0]];
            f.push(acc);
        }
        let tot = acc.max(1e-300);
        for x in &mut f {
            *x /= tot;
        }
        let mk = |g: &[f64], start: bool| -> Vec<f64> {
            let mut w: Vec<f64> = f
                .iter()
                .map(|&x| {
                    if start {
                        ((0.4 - x) / 0.4).clamp(0.0, 1.0)
                    } else {
                        ((x - 0.6) / 0.4).clamp(0.0, 1.0)
                    }
                })
                .collect();
            if w.len() >= 2 {
                let last = w.len() - 1;
                w[0] = 0.0;
                w[last] = 0.0;
            }
            let s: f64 = w.iter().sum();
            if s > 0.0 {
                for x in &mut w {
                    *x /= s;
                }
            }
            let _ = g;
            w
        };
        let w_s = mk(&f, true);
        let w_e = mk(&f, false);
        chains.push((ks, w_s, w_e));
    }

    let build = |kap: f64, bs: &[f64; 4], be: &[f64; 4]| -> Option<Vec<[f64; 2]>> {
        let mut uvc = vec![[0.0, 0.0]; m];
        for q in 0..4 {
            let (ks, w_s, w_e) = &chains[q];
            let (mut z, mut h) = ([0.0, 0.0], 0.0f64);
            let mut pts: Vec<[f64; 2]> = vec![z];
            for (n_, &k) in ks[..ks.len() - 1].iter().enumerate() {
                if n_ > 0 {
                    h += kap * kmul[k] * turn[k] + bs[q] * w_s[n_] + be[q] * w_e[n_];
                }
                z = [z[0] + seg[k] * h.cos(), z[1] + seg[k] * h.sin()];
                pts.push(z);
            }
            let chord = [
                pts[pts.len() - 1][0] - pts[0][0],
                pts[pts.len() - 1][1] - pts[0][1],
            ];
            let chord_len = (chord[0] * chord[0] + chord[1] * chord[1]).sqrt();
            let path: f64 = pts
                .windows(2)
                .map(|w| {
                    let dx = w[1][0] - w[0][0];
                    let dy = w[1][1] - w[0][1];
                    (dx * dx + dy * dy).sqrt()
                })
                .sum();
            if chord_len < 0.25 * path {
                return None;
            }
            let from = corners2[q];
            let to = corners2[(q + 1) % 4];
            let d = [to[0] - from[0], to[1] - from[1]];
            // mapped = from + (pt - pt0) * d / chord  (complex division per point)
            let den = chord_len * chord_len;
            for (kk, pt) in ks[..ks.len() - 1].iter().zip(pts.iter()) {
                let rel = [pt[0] - pts[0][0], pt[1] - pts[0][1]];
                // rel * d / chord in complex arithmetic
                let re = rel[0] * d[0] - rel[1] * d[1];
                let im = rel[0] * d[1] + rel[1] * d[0];
                let mx = (re * chord[0] + im * chord[1]) / den;
                let my = (im * chord[0] - re * chord[1]) / den;
                uvc[*kk] = [from[0] + mx, from[1] + my];
            }
        }
        Some(uvc)
    };

    let corner_turn = |uvc: &[[f64; 2]], c: usize| -> f64 {
        let din = [
            uvc[c][0] - uvc[(c + m - 1) % m][0],
            uvc[c][1] - uvc[(c + m - 1) % m][1],
        ];
        let dout = [
            uvc[(c + 1) % m][0] - uvc[c][0],
            uvc[(c + 1) % m][1] - uvc[c][1],
        ];
        if (din[0] * din[0] + din[1] * din[1]).sqrt() == 0.0
            || (dout[0] * dout[0] + dout[1] * dout[1]).sqrt() == 0.0
        {
            0.0
        } else {
            (din[0] * dout[1] - din[1] * dout[0]).atan2(din[0] * dout[0] + din[1] * dout[1])
        }
    };

    let mut chosen: Option<Vec<[f64; 2]>> = None;
    for kap in [0.5, 0.25, 0.125, 0.0] {
        let mut bs = [0.0; 4];
        let mut be = [0.0; 4];
        let mut uvc = build(kap, &bs, &be);
        for _ in 0..6 {
            let Some(u) = &uvc else { break };
            let mut done = true;
            for q in 0..4 {
                let d = corner_turn(u, idx[q]) - turn[idx[q]].max(0.0);
                if d > 15f64.to_radians() {
                    be[(q + 3) % 4] += 0.35 * d;
                    bs[q] += 0.35 * d;
                    done = false;
                }
            }
            if done {
                break;
            }
            uvc = build(kap, &bs, &be);
        }
        let Some(u) = uvc else { continue };
        let step = (m / 200).max(1);
        let sub: Vec<[f64; 2]> = u.iter().step_by(step).copied().collect();
        if kap == 0.0 || !self_intersects(&sub) {
            chosen = Some(u);
            break;
        }
    }
    let loop2d = chosen.ok_or("the patch loop layout folds over itself")?;
    let mut out = Vec::with_capacity(sides.len());
    let mut k = 0usize;
    for sd in sides {
        out.push((0..sd.points.len()).map(|j| loop2d[(k + j) % m]).collect());
        k += sd.points.len() - 1;
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Dense helpers (flat row-major) and the block-banded solve.
// ---------------------------------------------------------------------------

type Mat = Vec<f64>;

fn zeros(n: usize) -> Mat {
    vec![0.0; n * n]
}

fn kron(a: &[f64], na: usize, b: &[f64], nb: usize) -> Mat {
    let n = na * nb;
    let mut out = zeros(n);
    for i in 0..na {
        for j in 0..na {
            let v = a[i * na + j];
            if v == 0.0 {
                continue;
            }
            for x in 0..nb {
                for y in 0..nb {
                    out[(i * nb + x) * n + (j * nb + y)] = v * b[x * nb + y];
                }
            }
        }
    }
    out
}

fn mat_add_scaled(dst: &mut [f64], src: &[f64], s: f64) {
    for (d, &v) in dst.iter_mut().zip(src) {
        *d += s * v;
    }
}

/// Solve `A X = B` for flat A (n x n) and B as rows (n x m). None if singular.
fn solve_multi(a: &[f64], n: usize, b: &[Vec<f64>]) -> Option<Vec<Vec<f64>>> {
    let mut am: Vec<Vec<f64>> = (0..n).map(|i| a[i * n..(i + 1) * n].to_vec()).collect();
    let mut bm: Vec<Vec<f64>> = b.to_vec();
    crate::math::solve_dense_multi(&mut am, &mut bm)?;
    Some(bm)
}

/// Q x = b for a symmetric positive definite Q whose unknowns come in
/// `rows` equal groups in order with nothing between groups more than
/// `band` apart: block elimination, about (band/rows)^2 of the dense work.
fn band_solve(q: &[f64], n: usize, b: &[f64], rows: usize, band: usize) -> Option<Vec<f64>> {
    let dense = |q: &[f64], b: &[f64]| -> Option<Vec<f64>> {
        let rhs: Vec<Vec<f64>> = b.iter().map(|&v| vec![v]).collect();
        solve_multi(q, n, &rhs).map(|x| x.iter().map(|r| r[0]).collect())
    };
    if rows == 0 || n % rows != 0 {
        return dense(q, b);
    }
    let bs = band * (n / rows);
    if bs == 0 || 3 * bs > n {
        return dense(q, b);
    }
    let mut edges: Vec<usize> = (0..n).step_by(bs).collect();
    edges.push(n);
    let nb = edges.len() - 1;
    let sub = |r0: usize, r1: usize, c0: usize, c1: usize| -> Vec<Vec<f64>> {
        (r0..r1)
            .map(|i| q[i * n + c0..i * n + c1].to_vec())
            .collect()
    };
    let mut w_mats: Vec<Vec<Vec<f64>>> = Vec::with_capacity(nb);
    let mut z_vecs: Vec<Vec<f64>> = Vec::with_capacity(nb);
    for k in 0..nb {
        let (r0, r1) = (edges[k], edges[k + 1]);
        let mut s = sub(r0, r1, r0, r1);
        let mut y: Vec<f64> = b[r0..r1].to_vec();
        if k > 0 {
            let l = sub(r0, r1, edges[k - 1], edges[k]);
            let wprev = &w_mats[k - 1];
            let zprev = &z_vecs[k - 1];
            for i in 0..l.len() {
                for j in 0..s[i].len() {
                    let mut acc = 0.0;
                    for t in 0..l[i].len() {
                        acc += l[i][t] * wprev[t][j];
                    }
                    s[i][j] -= acc;
                }
                let mut acc = 0.0;
                for t in 0..l[i].len() {
                    acc += l[i][t] * zprev[t];
                }
                y[i] -= acc;
            }
        }
        let sflat: Vec<f64> = s.iter().flatten().copied().collect();
        if k + 1 < nb {
            let (c0, c1) = (edges[k + 1], edges[k + 2]);
            let right = sub(r0, r1, c0, c1);
            let mut rhs: Vec<Vec<f64>> = (0..(r1 - r0))
                .map(|i| {
                    let mut row = right[i].clone();
                    row.push(y[i]);
                    row
                })
                .collect();
            let mut sm = s.clone();
            crate::math::solve_dense_multi(&mut sm, &mut rhs)?;
            let _ = sflat;
            let (wk, zk): (Vec<Vec<f64>>, Vec<f64>) = rhs
                .iter()
                .map(|row| (row[..row.len() - 1].to_vec(), *row.last().unwrap()))
                .unzip();
            w_mats.push(wk);
            z_vecs.push(zk);
        } else {
            let rhs: Vec<Vec<f64>> = y.iter().map(|&v| vec![v]).collect();
            let sol = solve_multi(&sflat, r1 - r0, &rhs)?;
            w_mats.push(Vec::new());
            z_vecs.push(sol.iter().map(|r| r[0]).collect());
        }
    }
    let mut x = vec![0.0; n];
    let last = nb - 1;
    x[edges[last]..edges[last + 1]].copy_from_slice(&z_vecs[last]);
    for k in (0..last).rev() {
        let (r0, r1) = (edges[k], edges[k + 1]);
        let (nr0, nr1) = (edges[k + 1], edges[k + 2]);
        for i in 0..(r1 - r0) {
            let mut acc = z_vecs[k][i];
            for t in 0..(nr1 - nr0) {
                acc -= w_mats[k][i][t] * x[nr0 + t];
            }
            x[r0 + i] = acc;
        }
    }
    Some(x)
}

/// Q += A^T A over the columns A uses (sparse rows of (col, value)).
fn ata_add(q: &mut [f64], n: usize, rows: &[Vec<(usize, f64)>]) {
    for row in rows {
        if row.is_empty() {
            continue;
        }
        let mut cols: Vec<usize> = row.iter().map(|e| e.0).collect();
        cols.sort_unstable();
        cols.dedup();
        for &a in &cols {
            let va: f64 = row.iter().filter(|e| e.0 == a).map(|e| e.1).sum();
            if va == 0.0 {
                continue;
            }
            for &bb in &cols {
                let vb: f64 = row.iter().filter(|e| e.0 == bb).map(|e| e.1).sum();
                q[a * n + bb] += va * vb;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Basis rows, Gram matrices, net fairness.
// ---------------------------------------------------------------------------

/// Sparse basis rows (S, S_u, S_v): (col = i*nv + j, value) entries.
fn surf_rows(
    u: f64,
    v: f64,
    nu: usize,
    nv: usize,
    p: usize,
    uu: &[f64],
    uv: &[f64],
) -> [Vec<(usize, f64)>; 3] {
    let su = find_span(p, uu, nu, u);
    let sv = find_span(p, uv, nv, v);
    let du = basis_derivs(su, u, p, 2, uu);
    let dv = basis_derivs(sv, v, p, 2, uv);
    let mut out: [Vec<(usize, f64)>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    // S: du0 x dv0, S_u: du1 x dv0, S_v: du0 x dv1.
    for (slot, (da, db)) in [(0, 0), (1, 0), (0, 1)].iter().enumerate() {
        for i in 0..=p {
            for j in 0..=p {
                let val = du[*da][i] * dv[*db][j];
                if val != 0.0 {
                    out[slot].push(((su - p + i) * nv + (sv - p + j), val));
                }
            }
        }
    }
    out
}

fn eval_sparse(row: &[(usize, f64)], x: &[Vec3]) -> Vec3 {
    let mut s = Vec3::zero();
    for &(c, v) in row {
        s += x[c] * v;
    }
    s
}

/// 1D Gram matrices (4, n, n) of the clamped uniform basis and its first
/// three derivatives over [0, 1] (rows past the degree are zero).
fn gram1(n: usize, p: usize) -> Vec<Mat> {
    let u = uniform_clamped_knots(p, n - p);
    let nd = 3.min(p);
    let mut m: Vec<Mat> = (0..4).map(|_| zeros(n)).collect();
    let gq = gauss_legendre(p + 1);
    let mut knots: Vec<f64> = u.clone();
    knots.sort_by(|a, b| a.partial_cmp(b).unwrap());
    knots.dedup();
    for w in knots.windows(2) {
        let (a0, a1) = (w[0], w[1]);
        for &(gx, gw) in &gq {
            let t = a0 + (gx + 1.0) * (a1 - a0) / 2.0;
            let span = find_span(p, &u, n, t);
            let d = basis_derivs(span, t, p, nd, &u);
            let wt = gw * (a1 - a0) / 2.0;
            for k in 0..=nd {
                for i in 0..=p {
                    for j in 0..=p {
                        m[k][(span - p + i) * n + (span - p + j)] += wt * d[k][i] * d[k][j];
                    }
                }
            }
        }
    }
    m
}

/// Second divided differences of every CV row and column against the
/// Greville abscissae (zero for a net linear in its parameters), as D^T D.
fn net_fairness(nu: usize, nv: usize, p: usize, uu: &[f64], uv: &[f64]) -> Mat {
    let n = nu * nv;
    let mut dtd = zeros(n);
    let add_row = |dtd: &mut Mat, entries: &[(usize, f64)]| {
        for &(a, va) in entries {
            if va == 0.0 {
                continue;
            }
            for &(b, vb) in entries {
                dtd[a * n + b] += va * vb;
            }
        }
    };
    for (axis, (cnt, knots, other)) in [(nu, uu, nv), (nv, uv, nu)].iter().enumerate() {
        let g = crate::nurbs::greville_params(p, knots, *cnt);
        let h: Vec<f64> = g.windows(2).map(|w| w[1] - w[0]).collect();
        for i in 1..cnt.saturating_sub(1) {
            let c0 = 1.0 / h[i - 1];
            let c2 = 1.0 / h[i];
            let sc = 1.0 / (0.5 * (h[i - 1] + h[i])) / ((*cnt - 1) as f64).powi(2);
            let coef = [c0 * sc, -(c0 + c2) * sc, c2 * sc];
            for j in 0..*other {
                let mut entries = Vec::with_capacity(3);
                for (d_, cf) in [(-1isize, coef[0]), (0, coef[1]), (1, coef[2])] {
                    let b = if axis == 0 {
                        ((i as isize + d_) as usize) * other + j
                    } else {
                        j * other + (i as isize + d_) as usize
                    };
                    entries.push((b, cf));
                }
                add_row(&mut dtd, &entries);
            }
        }
    }
    dtd
}

/// (F2 thin plate, D net fairness) for an nu x nv net, clamped uniform knots.
fn gram(nu: usize, nv: usize, p: usize) -> (Mat, Mat) {
    let a = gram1(nu, p);
    let b = gram1(nv, p);
    let mut f2 = kron(&a[2], nu, &b[0], nv);
    let t1 = kron(&a[1], nu, &b[1], nv);
    mat_add_scaled(&mut f2, &t1, 2.0);
    let t2 = kron(&a[0], nu, &b[2], nv);
    mat_add_scaled(&mut f2, &t2, 1.0);
    let uu = uniform_clamped_knots(p, nu - p);
    let uv = uniform_clamped_knots(p, nv - p);
    let dg = net_fairness(nu, nv, p, &uu, &uv);
    (f2, dg)
}

// ---------------------------------------------------------------------------
// Corner eases.
// ---------------------------------------------------------------------------

fn end_tangent(q: &[Vec3], tq: &[f64]) -> Option<Vec3> {
    let m = q.len().min(8);
    if m < 2 {
        return None;
    }
    let t0 = tq[0];
    let mut t: Vec<f64> = tq[..m].iter().map(|x| x - t0).collect();
    if t.iter().all(|x| x.abs() < 1e-300) {
        let mut acc = 0.0;
        for i in 1..m {
            acc += q[i - 1].distance(q[i]);
            t[i] = acc;
        }
    }
    let sc = t.iter().fold(0.0f64, |a, &x| a.max(x.abs())).max(1e-300);
    let deg = 3usize.min(m - 1);
    // Least-squares polynomial fit: normal equations (deg+1) x (deg+1).
    let d = deg + 1;
    let mut ata = vec![vec![0.0; d]; d];
    let mut atq = vec![vec![0.0; 3]; d];
    for i in 0..m {
        let x = t[i] / sc;
        let powers: Vec<f64> = (0..d).map(|k| x.powi(k as i32)).collect();
        for a in 0..d {
            for b in 0..d {
                ata[a][b] += powers[a] * powers[b];
            }
            for c in 0..3 {
                atq[a][c] += powers[a] * q[i].component(c);
            }
        }
    }
    crate::math::solve_dense_multi(&mut ata, &mut atq)?;
    let mut dv = Vec3::new(atq[1][0], atq[1][1], atq[1][2]);
    if dv.dot(q[1] - q[0]) < 0.0 {
        dv = -dv;
    }
    dv.normalized()
}

/// Per side: weights (0..1) of its G1 rows. At a corner the patch's tangent
/// plane is fixed by the two boundary edges meeting there; a G1 side whose
/// neighbour's plane does not contain the other edge (or whose neighbour
/// disagrees where the edges run on) is eased to zero toward that corner
/// over half the side. Returns (weights, notes (side, other, degrees,
/// at_start)).
fn corner_eases(
    sides: &[Side],
    conts: &[usize],
) -> (Vec<Vec<f64>>, Vec<(usize, usize, f64, bool)>) {
    const REACH: f64 = 0.5;
    let nb = sides.len();
    let mut w: Vec<Vec<f64>> = sides.iter().map(|sd| vec![1.0; sd.points.len()]).collect();
    let mut notes = Vec::new();
    let smooth = |t: f64| {
        let t = t.clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    };
    for si in 0..nb {
        if conts[si] < 1 || !sides[si].has_surface() {
            continue;
        }
        let p_pts = &sides[si].points;
        let mut s_arc = vec![0.0];
        for i in 1..p_pts.len() {
            s_arc.push(s_arc[i - 1] + p_pts[i - 1].distance(p_pts[i]));
        }
        let total_len = *s_arc.last().unwrap();
        for end in [0usize, 1usize] {
            // end 0 = start (index 0), end 1 = last sample.
            let j = if end == 0 {
                (si + nb - 1) % nb
            } else {
                (si + 1) % nb
            };
            if !sides[j].has_surface() && conts[j] < 1 {
                // still need the other edge's tangent below
            }
            let n_end =
                sides[si].normals.as_ref().unwrap()[if end == 0 { 0 } else { p_pts.len() - 1 }];
            let n = match n_end.normalized() {
                Some(v) => v,
                None => continue,
            };
            // Other side oriented so its [0] is at the shared corner.
            let (q_pts, q_t): (Vec<Vec3>, Vec<f64>) = if end == 0 {
                let mut qp = sides[j].points.clone();
                qp.reverse();
                let mut qt = sides[j].param.clone();
                qt.reverse();
                (qp, qt)
            } else {
                (sides[j].points.clone(), sides[j].param.clone())
            };
            // Own side oriented so its [0] is at the corner.
            let (own_pts, own_t): (Vec<Vec3>, Vec<f64>) = if end == 0 {
                (p_pts.clone(), sides[si].param.clone())
            } else {
                let mut op = p_pts.clone();
                op.reverse();
                let mut ot = sides[si].param.clone();
                ot.reverse();
                (op, ot)
            };
            if q_pts.len() < 3 || own_pts.len() < 3 {
                continue;
            }
            let t_adj = end_tangent(&q_pts, &q_t);
            let t_own = end_tangent(&own_pts, &own_t);
            let (Some(t_adj), Some(t_own)) = (t_adj, t_own) else {
                continue;
            };
            let miss = if t_adj.dot(t_own).abs() < 0.9 {
                t_adj.dot(n).abs().clamp(0.0, 1.0).asin().to_degrees()
            } else if conts[j] >= 1 && sides[j].has_surface() {
                let mvec = sides[j].normals.as_ref().unwrap()[if end == 1 {
                    0
                } else {
                    sides[j].points.len() - 1
                }];
                let mvec = match mvec.normalized() {
                    Some(v) => v,
                    None => continue,
                };
                n.dot(mvec).abs().clamp(0.0, 1.0).acos().to_degrees()
            } else {
                continue;
            };
            if miss <= 1.0 {
                continue;
            }
            for k in 0..p_pts.len() {
                let dist = if end == 0 {
                    s_arc[k]
                } else {
                    total_len - s_arc[k]
                };
                let f = smooth(dist / (REACH * total_len.max(1e-300)));
                w[si][k] = w[si][k].min(f);
            }
            notes.push((si, j, miss, end == 0));
        }
    }
    (w, notes)
}

// ---------------------------------------------------------------------------
// Projection of points onto a solved net.
// ---------------------------------------------------------------------------

/// Closest (u, v) on the net `x` for the points `pts` (Newton steps from the
/// given `uv`, all at once in spirit, per point here).
fn project_points(
    x: &[Vec3],
    nu: usize,
    nv: usize,
    p: usize,
    uu: &[f64],
    uv_knots: &[f64],
    uv: &mut [[f64; 2]],
    pts: &[Vec3],
    it: usize,
) {
    for _ in 0..it {
        for (k, pt) in pts.iter().enumerate() {
            let rows = surf_rows(uv[k][0], uv[k][1], nu, nv, p, uu, uv_knots);
            let s = eval_sparse(&rows[0], x);
            let su = eval_sparse(&rows[1], x);
            let sv = eval_sparse(&rows[2], x);
            let r = *pt - s;
            let (a, b, c) = (su.dot(su), su.dot(sv), sv.dot(sv));
            let det = a * c - b * b;
            if det <= 1e-14 * a.max(c).powi(2) {
                continue;
            }
            let du = (c * su.dot(r) - b * sv.dot(r)) / det;
            let dv = (a * sv.dot(r) - b * su.dot(r)) / det;
            uv[k][0] = (uv[k][0] + du.clamp(-0.1, 0.1)).clamp(0.0, 1.0);
            uv[k][1] = (uv[k][1] + dv.clamp(-0.1, 0.1)).clamp(0.0, 1.0);
        }
    }
}

/// (u, v) of the nearest point of a g x g grid on the net for every point
/// (start values for [`project_points`]).
fn grid_uv(
    x: &[Vec3],
    nu: usize,
    nv: usize,
    p: usize,
    uu: &[f64],
    uv_knots: &[f64],
    pts: &[Vec3],
    g: usize,
) -> Vec<[f64; 2]> {
    let t: Vec<f64> = (0..g).map(|i| i as f64 / (g - 1) as f64).collect();
    let mut grid: Vec<Vec3> = Vec::with_capacity(g * g);
    for &a in &t {
        for &b in &t {
            let rows = surf_rows(a, b, nu, nv, p, uu, uv_knots);
            grid.push(eval_sparse(&rows[0], x));
        }
    }
    pts.iter()
        .map(|pt| {
            let mut best = 0usize;
            let mut bd = f64::INFINITY;
            for (i, q) in grid.iter().enumerate() {
                let d = (*pt - *q).norm_sq();
                if d < bd {
                    bd = d;
                    best = i;
                }
            }
            [t[best / g], t[best % g]]
        })
        .collect()
}

fn smooth01(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

type GuidePlacement = (Vec<[f64; 2]>, Vec<Vec3>);

#[allow(clippy::too_many_arguments)]
fn assemble(
    sides: &[Side],
    sc: &[usize],
    nu: usize,
    nv: usize,
    p: usize,
    uu: &[f64],
    uv_knots: &[f64],
    centre: Vec3,
    size: f64,
    w1: &[Vec<f64>],
    uv_all: &[[f64; 2]],
    guides: Option<&[GuidePlacement]>,
    gfades: &[Vec<f64>],
    opts: &SolveQuadOptions,
    n_g0: usize,
    n_g1: usize,
    side_start: &[usize],
) -> (Mat, Vec<f64>) {
    let n = nu * nv;
    let mut ata = zeros(3 * n);
    let mut m0 = zeros(n);
    let mut r0r: Vec<Vec3> = vec![Vec3::zero(); n];

    let add_position = |m0: &mut Mat, r0r: &mut [Vec3], row: &[(usize, f64)], w: f64, pt: Vec3| {
        for &(a, va) in row {
            r0r[a] += pt * (w * w * va);
            for &(b, vb) in row {
                m0[a * n + b] += (w * va) * (w * vb);
            }
        }
    };

    for (si, sd) in sides.iter().enumerate() {
        let start = side_start[si];
        for k in 0..sd.points.len() {
            let uv = uv_all[start + k];
            let rows = surf_rows(uv[0], uv[1], nu, nv, p, uu, uv_knots);
            let pn = (sd.points[k] - centre) / size;
            let w = opts.g0w / (n_g0 as f64).sqrt() * (1.0 + opts.g0_ease * (1.0 - w1[si][k]));
            add_position(&mut m0, &mut r0r, &rows[0], w, pn);
            if sc[si] >= 1 {
                if let Some(normals) = &sd.normals {
                    let nn = normals[k].normalized().unwrap_or(normals[k]);
                    let wt = opts.g1w / (n_g1 as f64).sqrt() * w1[si][k];
                    for deriv in [&rows[1], &rows[2]] {
                        let mut row3: Vec<(usize, f64)> = Vec::with_capacity(deriv.len() * 3);
                        for &(col, val) in deriv.iter() {
                            for d in 0..3 {
                                row3.push((col * 3 + d, wt * val * nn.component(d)));
                            }
                        }
                        ata_add(&mut ata, 3 * n, std::slice::from_ref(&row3));
                    }
                }
            }
        }
    }
    if let Some(gs) = guides {
        for (gi, (guv, gpts)) in gs.iter().enumerate() {
            for k in 0..gpts.len() {
                let rows = surf_rows(guv[k][0], guv[k][1], nu, nv, p, uu, uv_knots);
                let w = opts.guide_weight * opts.g0w / (n_g0 as f64).sqrt() * gfades[gi][k];
                add_position(&mut m0, &mut r0r, &rows[0], w, gpts[k]);
            }
        }
    }
    // Position form acts on each coordinate alike.
    for i in 0..n {
        for j in 0..n {
            let v = m0[i * n + j];
            if v == 0.0 {
                continue;
            }
            for d in 0..3 {
                ata[(i * 3 + d) * 3 * n + (j * 3 + d)] += v;
            }
        }
    }
    let b: Vec<f64> = r0r.iter().flat_map(|v| [v.x, v.y, v.z]).collect();
    (ata, b)
}

/// Solve the patch: chained loop, four-chain layout, one even net with
/// G0/G1 rows (+guides), reprojected once. `sides`/`conts` are in the
/// caller's pick order; the loop is chained internally.
pub fn solve_quad(
    sides_in: &[Side],
    conts_in: &[Continuity],
    opts: &SolveQuadOptions,
) -> XnurbsResult<QuadSolution> {
    if sides_in.len() < 2 {
        return Err("Patch needs at least 2 edges or curves".into());
    }
    if !conts_in.is_empty() && conts_in.len() != sides_in.len() {
        return Err("Patch continuity count does not match the picked sides".into());
    }
    let conts: Vec<Continuity> = if conts_in.is_empty() {
        vec![Continuity::G1; sides_in.len()]
    } else {
        conts_in.to_vec()
    };
    if opts.degree == 0 || opts.nu <= opts.degree || opts.nv <= opts.degree {
        return Err("Patch CV counts must exceed the degree".into());
    }
    for g in &opts.guides {
        if g.len() < 2 {
            return Err("a Patch guide curve needs at least 2 points".into());
        }
    }
    let (order, gap) = chain(sides_in);
    let all_points: Vec<Vec3> = sides_in
        .iter()
        .flat_map(|s| s.points.iter().copied())
        .collect();
    let size = bbox_diag(&all_points);
    if size <= 0.0 {
        return Err("Patch loop has no extent".into());
    }
    if gap > 1e-3 * size {
        return Err(format!(
            "the picked edges don't form a closed loop (gap {gap})"
        ));
    }
    let sides: Vec<Side> = order
        .iter()
        .map(|&(i, rev)| {
            if rev {
                sides_in[i].reversed()
            } else {
                sides_in[i].clone()
            }
        })
        .collect();
    let g2_as_g1_in: Vec<bool> = conts.iter().map(|c| *c == Continuity::G2).collect();
    let sc: Vec<usize> = order
        .iter()
        .map(|&(i, _)| match conts[i] {
            Continuity::G0 => 0,
            Continuity::G1 | Continuity::G2 => 1,
            Continuity::G3 => 1,
        })
        .collect();

    let idx = match opts.corners {
        Some(c) => c,
        None => corners(&sides, &[])?,
    };
    let lay = layout_quad(&sides, &idx)?;
    let allq: Vec<[f64; 2]> = lay.iter().flatten().copied().collect();
    let mut lo = [f64::INFINITY; 2];
    let mut hi = [f64::NEG_INFINITY; 2];
    for q in &allq {
        for d in 0..2 {
            lo[d] = lo[d].min(q[d]);
            hi[d] = hi[d].max(q[d]);
        }
    }
    let margin = opts.margin / (1.0 + 2.0 * opts.margin);
    let mut uv_all: Vec<[f64; 2]> = Vec::new();
    for q in &allq {
        let mut uv = [0.0; 2];
        for d in 0..2 {
            uv[d] = margin + (1.0 - 2.0 * margin) * (q[d] - lo[d]) / (hi[d] - lo[d]).max(1e-12);
        }
        uv_all.push(uv);
    }

    let (flat_p, _) = flat_loop(&sides);
    let centre = flat_p.iter().fold(Vec3::zero(), |a, p| a + *p) / flat_p.len() as f64;
    let p = opts.degree;
    let (nu, nv) = (opts.nu, opts.nv);
    let nn = nu * nv;
    let knots_u = uniform_clamped_knots(p, nu - p);
    let knots_v = uniform_clamped_knots(p, nv - p);

    let loop_p: Vec<Vec3> = sides
        .iter()
        .flat_map(|sd| sd.points.iter().map(|q| (*q - centre) / size))
        .collect();
    let n_g0 = loop_p.len();
    let n_g1 = sides
        .iter()
        .zip(&sc)
        .filter(|(sd, &c)| c >= 1 && sd.has_surface())
        .map(|(sd, _)| sd.points.len())
        .sum::<usize>()
        .max(1);

    let (w1, _eases) = corner_eases(&sides, &sc);

    // Fairness: thin plate + net fairness + tiny ridge, per coordinate.
    let (f2, dg) = gram(nu, nv, p);
    let fw = opts.fairness_weight * opts.fair;
    let cw = opts.net_fairness_weight * opts.fair;
    let mut base = zeros(nn);
    mat_add_scaled(&mut base, &f2, fw * fw);
    mat_add_scaled(&mut base, &dg, cw * cw);
    for i in 0..nn {
        base[i * nn + i] += 1e-12;
    }
    let mut q_fair = zeros(3 * nn);
    for i in 0..nn {
        for j in 0..nn {
            let v = base[i * nn + j];
            if v == 0.0 {
                continue;
            }
            for d in 0..3 {
                q_fair[(i * 3 + d) * 3 * nn + (j * 3 + d)] = v;
            }
        }
    }

    let side_start: Vec<usize> = {
        let mut starts = Vec::with_capacity(sides.len());
        let mut acc = 0usize;
        for sd in &sides {
            starts.push(acc);
            acc += sd.points.len();
        }
        starts
    };

    let solve_system = |ata: &[f64], b: &[f64]| -> XnurbsResult<Vec<Vec3>> {
        let mut q = ata.to_vec();
        mat_add_scaled(&mut q, &q_fair, 1.0);
        let sol = band_solve(&q, 3 * nn, b, nu, p.max(2)).or_else(|| {
            let rhs: Vec<Vec<f64>> = b.iter().map(|&v| vec![v]).collect();
            solve_multi(&q, 3 * nn, &rhs).map(|x| x.iter().map(|r| r[0]).collect())
        });
        match sol {
            Some(x) => Ok((0..nn)
                .map(|i| Vec3::new(x[i * 3], x[i * 3 + 1], x[i * 3 + 2]))
                .collect()),
            None => Err("the Patch solve is singular".into()),
        }
    };

    // Guides normalised, with the loop fade (guides give way at the loop).
    let gpts: Vec<Vec<Vec3>> = opts
        .guides
        .iter()
        .map(|g| g.iter().map(|q| (*q - centre) / size).collect())
        .collect();
    let gfades: Vec<Vec<f64>> = gpts
        .iter()
        .map(|g| {
            g.iter()
                .map(|q| {
                    let dmin = loop_p
                        .iter()
                        .step_by(2)
                        .map(|lp| q.distance(*lp))
                        .fold(f64::INFINITY, f64::min);
                    smooth01(dmin / 0.12) * 0.98 + 0.02
                })
                .collect()
        })
        .collect();

    let build = |uv: &[[f64; 2]], guides: Option<&[GuidePlacement]>| {
        assemble(
            &sides,
            &sc,
            nu,
            nv,
            p,
            &knots_u,
            &knots_v,
            centre,
            size,
            &w1,
            uv,
            guides,
            &gfades,
            opts,
            n_g0,
            n_g1,
            &side_start,
        )
    };

    // Plain solve, reproject samples to closest points, place guides, solve
    // again (upstream's `run`, without the G2 / geometric-fairness passes).
    let (ata0, b0) = build(&uv_all.clone(), None);
    let mut x = solve_system(&ata0, &b0)?;
    let mut guide_place: Vec<GuidePlacement> = Vec::new();
    if opts.reproject || !gpts.is_empty() {
        if opts.reproject {
            let mut uv_now = uv_all.clone();
            project_points(&x, nu, nv, p, &knots_u, &knots_v, &mut uv_now, &loop_p, 3);
            for q in &mut uv_now {
                q[0] = q[0].clamp(0.02, 0.98);
                q[1] = q[1].clamp(0.02, 0.98);
            }
            uv_all = uv_now;
        }
        if !gpts.is_empty() {
            for g in &gpts {
                let mut guv = grid_uv(&x, nu, nv, p, &knots_u, &knots_v, g, 41);
                project_points(&x, nu, nv, p, &knots_u, &knots_v, &mut guv, g, 4);
                for q in &mut guv {
                    q[0] = q[0].clamp(0.0, 1.0);
                    q[1] = q[1].clamp(0.0, 1.0);
                }
                guide_place.push((guv, g.clone()));
            }
            // One pass with the guides in (GUIDE_PASSES upstream), samples
            // reprojected again.
            let (ata_g, b_g) = build(&uv_all.clone(), Some(&guide_place));
            x = solve_system(&ata_g, &b_g)?;
            let mut uv_now = uv_all.clone();
            project_points(&x, nu, nv, p, &knots_u, &knots_v, &mut uv_now, &loop_p, 3);
            for q in &mut uv_now {
                q[0] = q[0].clamp(0.02, 0.98);
                q[1] = q[1].clamp(0.02, 0.98);
            }
            uv_all = uv_now;
            for (guv, gpt) in &mut guide_place {
                project_points(&x, nu, nv, p, &knots_u, &knots_v, guv, gpt, 3);
                for q in guv.iter_mut() {
                    q[0] = q[0].clamp(0.0, 1.0);
                    q[1] = q[1].clamp(0.0, 1.0);
                }
            }
        }
        let (ata1, b1) = build(
            &uv_all.clone(),
            if guide_place.is_empty() {
                None
            } else {
                Some(&guide_place)
            },
        );
        x = solve_system(&ata1, &b1)?;
    }

    // Final sample (u, v) on the solved surface, and per-side fit errors.
    let mut final_uv = uv_all.clone();
    project_points(&x, nu, nv, p, &knots_u, &knots_v, &mut final_uv, &loop_p, 3);
    for q in &mut final_uv {
        q[0] = q[0].clamp(0.02, 0.98);
        q[1] = q[1].clamp(0.02, 0.98);
    }
    let mut side_fits_loop: Vec<SideFit> = Vec::with_capacity(sides.len());
    for (si, sd) in sides.iter().enumerate() {
        let start = side_start[si];
        let len_side: f64 = sd
            .points
            .windows(2)
            .map(|w| w[0].distance(w[1]))
            .sum::<f64>()
            .max(1e-300);
        let mut gap = 0.0f64;
        let mut ang = 0.0f64;
        for k in 0..sd.points.len() {
            let uv = final_uv[start + k];
            let rows = surf_rows(uv[0], uv[1], nu, nv, p, &knots_u, &knots_v);
            let s = eval_sparse(&rows[0], &x) * size + centre;
            gap = gap.max(s.distance(sd.points[k]) / len_side);
            if sc[si] >= 1
                && sd.has_surface()
                && k > 0
                && k + 1 < sd.points.len()
                && w1[si][k] >= 0.999
            {
                let su = eval_sparse(&rows[1], &x);
                let sv = eval_sparse(&rows[2], &x);
                if let Some(nrm) = su.cross(sv).normalized() {
                    let nnrm = sd.normals.as_ref().unwrap()[k];
                    let a = nrm.dot(nnrm).abs().clamp(0.0, 1.0).acos().to_degrees();
                    ang = ang.max(a);
                }
            }
        }
        side_fits_loop.push(SideFit {
            gap_rel: gap,
            angle_deg: ang,
        });
    }

    // Guide deviation away from the loop.
    let mut guide_dev = 0.0f64;
    let mut guide_uv_out: Vec<Vec<[f64; 2]>> = Vec::new();
    for (gi, g) in gpts.iter().enumerate() {
        let mut guv = if guide_place.len() > gi {
            guide_place[gi].0.clone()
        } else {
            grid_uv(&x, nu, nv, p, &knots_u, &knots_v, g, 41)
        };
        project_points(&x, nu, nv, p, &knots_u, &knots_v, &mut guv, g, 3);
        for q in &mut guv {
            q[0] = q[0].clamp(0.0, 1.0);
            q[1] = q[1].clamp(0.0, 1.0);
        }
        let mut dev = 0.0f64;
        let mut dev_far = 0.0f64;
        let mut any_far = false;
        for k in 0..g.len() {
            let rows = surf_rows(guv[k][0], guv[k][1], nu, nv, p, &knots_u, &knots_v);
            let d = eval_sparse(&rows[0], &x).distance(g[k]) * size;
            dev = dev.max(d);
            if gfades[gi][k] >= 0.999 {
                any_far = true;
                dev_far = dev_far.max(d);
            }
        }
        guide_dev = guide_dev.max(if any_far { dev_far } else { dev });
        guide_uv_out.push(guv);
    }

    // Orient: flip the net when its normal disagrees with the neighbours'
    // face normals at the G1 samples.
    let mut flipped = false;
    {
        let mut votes = 0.0f64;
        for (si, sd) in sides.iter().enumerate() {
            let Some(outward) = &sd.outward else { continue };
            let start = side_start[si];
            let stride = (sd.points.len() / 6).max(1);
            let mut k = 1usize;
            while k + 1 < sd.points.len() {
                let uv = final_uv[start + k];
                let rows = surf_rows(uv[0], uv[1], nu, nv, p, &knots_u, &knots_v);
                let su = eval_sparse(&rows[1], &x);
                let sv = eval_sparse(&rows[2], &x);
                votes += su.cross(sv).dot(outward[k]);
                k += stride;
            }
        }
        if votes < 0.0 {
            flipped = true;
            let mut nx = vec![Vec3::zero(); nn];
            for i in 0..nu {
                for j in 0..nv {
                    nx[(nu - 1 - i) * nv + j] = x[i * nv + j];
                }
            }
            x = nx;
            for q in &mut final_uv {
                q[0] = 1.0 - q[0];
            }
            for guv in &mut guide_uv_out {
                for q in guv.iter_mut() {
                    q[0] = 1.0 - q[0];
                }
            }
        }
    }

    let cvs: Vec<Vec<Vec3>> = (0..nu)
        .map(|i| (0..nv).map(|j| x[i * nv + j] * size + centre).collect())
        .collect();

    // Map loop-order results back to input (pick) order.
    let mut sample_uv: Vec<Vec<[f64; 2]>> = vec![Vec::new(); sides_in.len()];
    let mut side_fits: Vec<SideFit> = vec![
        SideFit {
            gap_rel: 0.0,
            angle_deg: 0.0
        };
        sides_in.len()
    ];
    for (li, &(inp, rev)) in order.iter().enumerate() {
        let mut uvs: Vec<[f64; 2]> =
            final_uv[side_start[li]..side_start[li] + sides[li].points.len()].to_vec();
        if rev {
            uvs.reverse();
        }
        sample_uv[inp] = uvs;
        side_fits[inp] = side_fits_loop[li].clone();
    }
    let mut g2_as_g1 = vec![false; sides_in.len()];
    for (inp, &f) in g2_as_g1_in.iter().enumerate() {
        g2_as_g1[inp] = f;
    }

    Ok(QuadSolution {
        cvs,
        knots_u,
        knots_v,
        degree: p,
        corners: idx,
        order,
        sample_uv,
        guide_uv: guide_uv_out,
        guide_dev,
        side_fits,
        g2_as_g1,
        flipped,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(a: [f64; 3], b: [f64; 3], n: usize) -> Vec<Vec3> {
        (0..n)
            .map(|i| {
                let t = i as f64 / (n - 1) as f64;
                Vec3::new(
                    a[0] + (b[0] - a[0]) * t,
                    a[1] + (b[1] - a[1]) * t,
                    a[2] + (b[2] - a[2]) * t,
                )
            })
            .collect()
    }

    fn square_corners() -> [[f64; 3]; 4] {
        [
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [10.0, 10.0, 0.0],
            [0.0, 10.0, 0.0],
        ]
    }

    fn square_sides(with_surface: bool) -> Vec<Side> {
        let c = square_corners();
        let nrm = Vec3::new(0.0, 0.0, 1.0);
        (0..4)
            .map(|i| {
                let pts = line(c[i], c[(i + 1) % 4], 17);
                if with_surface {
                    let t = (pts[1] - pts[0]).normalized().unwrap();
                    let b = t.cross(nrm);
                    let m = pts.len();
                    Side::surface(pts, vec![nrm; m], vec![b; m], vec![0.0; m]).unwrap()
                } else {
                    Side::curve(pts).unwrap()
                }
            })
            .collect()
    }

    fn small_opts() -> SolveQuadOptions {
        SolveQuadOptions {
            nu: 12,
            nv: 12,
            degree: 3,
            ..Default::default()
        }
    }

    fn eval_uv(sol: &QuadSolution, u: f64, v: f64) -> Vec3 {
        let nu = sol.cvs.len();
        let nv = sol.cvs[0].len();
        let flat: Vec<Vec3> = sol.cvs.iter().flatten().copied().collect();
        let rows = surf_rows(u, v, nu, nv, sol.degree, &sol.knots_u, &sol.knots_v);
        eval_sparse(&rows[0], &flat)
    }

    #[test]
    fn square_g0_is_the_plane() {
        let sides = square_sides(false);
        let sol = solve_quad(&sides, &[Continuity::G0; 4], &small_opts()).unwrap();
        assert_eq!(sol.sample_uv.len(), 4);
        for (si, fit) in sol.side_fits.iter().enumerate() {
            assert!(fit.gap_rel < 1e-4, "side {si} gap_rel {}", fit.gap_rel);
        }
        let mid = eval_uv(&sol, 0.5, 0.5);
        assert!(mid.z.abs() < 1e-6, "centre {mid:?}");
    }

    #[test]
    fn square_g1_coplanar_neighbours() {
        let sides = square_sides(true);
        let sol = solve_quad(&sides, &[Continuity::G1; 4], &small_opts()).unwrap();
        for (si, fit) in sol.side_fits.iter().enumerate() {
            assert!(fit.gap_rel < 1e-4, "side {si} gap_rel {}", fit.gap_rel);
            assert!(fit.angle_deg < 0.05, "side {si} angle {}", fit.angle_deg);
        }
    }

    #[test]
    fn g2_is_flagged_and_solved_as_g1() {
        let sides = square_sides(true);
        let sol = solve_quad(&sides, &[Continuity::G2; 4], &small_opts()).unwrap();
        assert!(sol.g2_as_g1.iter().all(|&b| b));
        for fit in &sol.side_fits {
            assert!(fit.angle_deg < 0.05, "angle {}", fit.angle_deg);
        }
    }

    #[test]
    fn shuffled_picks_chain_and_map_back() {
        let mut sides = square_sides(false);
        sides = vec![
            sides.remove(2),
            sides.remove(0),
            sides.remove(1),
            sides.remove(0),
        ];
        let sol = solve_quad(&sides, &[Continuity::G0; 4], &small_opts()).unwrap();
        assert_eq!(sol.side_fits.len(), 4);
        for (si, fit) in sol.side_fits.iter().enumerate() {
            assert!(fit.gap_rel < 1e-3, "input {si} gap_rel {}", fit.gap_rel);
            assert_eq!(sol.sample_uv[si].len(), 17);
        }
    }

    #[test]
    fn open_loop_is_refused() {
        let mut sides = square_sides(false);
        let last = sides[3].points.len() - 1;
        sides[3].points[last] = Vec3::new(0.0, 3.0, 0.0);
        let err = solve_quad(&sides, &[Continuity::G0; 4], &small_opts()).unwrap_err();
        assert!(err.contains("closed loop"), "{err}");
    }

    #[test]
    fn l_shape_corners_exclude_the_reflex_corner() {
        let lp = [
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [10.0, 5.0, 0.0],
            [5.0, 5.0, 0.0],
            [5.0, 10.0, 0.0],
            [0.0, 10.0, 0.0],
        ];
        let sides: Vec<Side> = (0..6)
            .map(|i| Side::curve(line(lp[i], lp[(i + 1) % 6], 13)).unwrap())
            .collect();
        let (p, _) = flat_loop(&sides);
        let idx = corners(&sides, &[]).unwrap();
        for &i in &idx {
            assert_ne!(p[i], Vec3::new(5.0, 5.0, 0.0), "reflex corner chosen");
        }
        let lay = layout_quad(&sides, &idx).unwrap();
        let flat_uv: Vec<[f64; 2]> = lay
            .iter()
            .flat_map(|s| s[..s.len() - 1].iter().copied())
            .collect();
        assert!(!self_intersects(&flat_uv));
    }

    #[test]
    fn guide_curve_is_passed_through() {
        let sides = square_sides(false);
        let guide: Vec<Vec3> = (0..=20)
            .map(|i| {
                let t = i as f64 / 20.0;
                Vec3::new(10.0 * t, 10.0 * t, 1.5 * (std::f64::consts::PI * t).sin())
            })
            .collect();
        let opts = SolveQuadOptions {
            guides: vec![guide.clone()],
            ..small_opts()
        };
        let sol = solve_quad(&sides, &[Continuity::G0; 4], &opts).unwrap();
        assert!(sol.guide_dev < 0.35, "guide_dev {}", sol.guide_dev);
        let mid_uv = sol.guide_uv[0][10];
        let on = eval_uv(&sol, mid_uv[0], mid_uv[1]);
        assert!(
            on.distance(guide[10]) < 0.35,
            "mid guide {} vs {on:?}",
            guide[10].z
        );
        assert!(on.z > 1.0, "guide bump missing: {on:?}");
    }
}
