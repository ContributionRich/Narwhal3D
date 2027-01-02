// SPDX-License-Identifier: GPL-3.0-or-later
//! Square: one untrimmed four-sided surface through exactly four boundary
//! sides (or three, one corner collapsing to a point), holding Free / G0 /
//! G1 / G2 per side to its neighbouring surface.
//!
//! Rust port of the Square solver in `blender_nurbs/square.py` from
//! [blender-nurbs](https://github.com/cekuhnen/blender-nurbs) v0.21.1 by
//! cekuhnen, GPL-3.0-or-later (see THIRD_PARTY_NOTICES). Each side
//! contributes CV rows on the patch's own knots — the boundary, a tangent
//! row along the neighbour's cross direction and (for G2) a curvature row —
//! combined into a boolean-sum Coons net, which is then refined by a
//! weighted least-squares solve over the whole net: G0 position rows, G1 as
//! "cross tangent in the neighbour's tangent plane", G2 as the neighbour's
//! normal curvature across the edge, soft tangential preferences from the
//! boolean-sum net, net fairness (raised until the net is clean) and a weak
//! pull to the boolean-sum net. Sight edges (trim curves) and corner
//! conflicts are eased like upstream.
//!
//! Deviations from upstream v0.21.1: the matched-neighbours exact path
//! (CV rows kept on the neighbours' own knot layouts) and planar re-trim
//! are not ported — nets use uniform knots; the G2 corner-conflict fade
//! needs the neighbour's full second-derivative form, which the sampled
//! sides here do not carry, so only the G1 corner fade is applied.

use crate::math::Vec3;
use crate::nurbs::{basis_derivs, find_span, greville_params, uniform_clamped_knots};
use crate::loopfill::Side;

pub type SquareResult<T> = Result<T, String>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SquareCont {
    /// No condition at all on this side (not even position).
    Free,
    #[default]
    G0,
    G1,
    G2,
}

impl SquareCont {
    pub fn order(self) -> usize {
        match self {
            SquareCont::Free | SquareCont::G0 => 0,
            SquareCont::G1 => 1,
            SquareCont::G2 => 2,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SquareOptions {
    pub degree_u: Option<usize>,
    pub degree_v: Option<usize>,
    /// 0 = auto (fewest spans whose net holds every side, up to 6).
    pub spans_u: usize,
    pub spans_v: usize,
    /// Tangent weight per input side.
    pub weights: Vec<f64>,
}

impl Default for SquareOptions {
    fn default() -> Self {
        Self {
            degree_u: None,
            degree_v: None,
            spans_u: 0,
            spans_v: 0,
            weights: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct SquareFit {
    pub gap: f64,
    pub angle_deg: f64,
    pub curv_rel: f64,
}

#[derive(Clone, Debug)]
pub struct SquareSolution {
    /// CV grid `[i][j]` (u rows x v rows), world space.
    pub cvs: Vec<Vec<Vec3>>,
    pub knots_u: Vec<f64>,
    pub knots_v: Vec<f64>,
    pub degree: (usize, usize),
    pub spans: (usize, usize),
    /// Positioned sides [bottom, right, top, left] as input indices
    /// (`usize::MAX` for the collapsed side of a 3-sided Square).
    pub order: [usize; 4],
    /// Whether each positioned side was reversed from its input.
    pub reversed: [bool; 4],
    /// Achieved continuity per positioned side.
    pub fits: [SquareFit; 4],
    /// Worst side score (<= 1: every side holds within tolerance).
    pub score: f64,
    /// Crossed CV-net quads (0 = clean).
    pub folds: usize,
}

const W_G0: f64 = 1e3;
const W_G1: f64 = 1e3;
const W_G2: f64 = 1e2;
const W_PREF1: f64 = 0.1;
const W_PREF2: f64 = 0.03;
const W_FILL: f64 = 1e-3;
const FAIR_STEPS: [f64; 8] = [1.0, 10.0, 20.0, 50.0, 100.0, 1e3, 1e4, 1e5];
const NET_EXT_MAX: f64 = 1.5;
const CORNER_FADE: f64 = 0.5;

fn bbox_size(sides: &[Side]) -> f64 {
    let mut lo = Vec3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY);
    let mut hi = Vec3::new(f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
    for sd in sides {
        for p in &sd.points {
            lo = lo.min(*p);
            hi = hi.max(*p);
        }
    }
    let d = hi - lo;
    d.norm().max(1e-300)
}

fn point_at(sd: &Side, t: f64) -> Vec3 {
    let param = &sd.param;
    if t <= param[0] {
        return sd.points[0];
    }
    if t >= *param.last().unwrap() {
        return *sd.points.last().unwrap();
    }
    let k = param.partition_point(|&x| x < t).max(1);
    let (t0, t1) = (param[k - 1], param[k]);
    let f = if t1 > t0 { (t - t0) / (t1 - t0) } else { 0.0 };
    sd.points[k - 1].lerp(sd.points[k], f)
}

/// Least-squares polynomial coefficients (per coordinate) through samples
/// at parameters `s`: returns (coef per power). None if singular.
fn polyfit(s: &[f64], pts: &[Vec3], deg: usize) -> Option<Vec<[f64; 3]>> {
    let d = deg + 1;
    let mut ata = vec![vec![0.0; d]; d];
    let mut atq = vec![vec![0.0; 3]; d];
    for (i, &x) in s.iter().enumerate() {
        let pw: Vec<f64> = (0..d).map(|k| x.powi(k as i32)).collect();
        for a in 0..d {
            for b in 0..d {
                ata[a][b] += pw[a] * pw[b];
            }
            for c in 0..3 {
                atq[a][c] += pw[a] * pts[i].component(c);
            }
        }
    }
    crate::math::solve_dense_multi(&mut ata, &mut atq)?;
    Some((0..d).map(|i| [atq[i][0], atq[i][1], atq[i][2]]).collect())
}

/// First derivative of a side at t=0 (end=false) or t=1 (end=true), from a
/// quartic through its first/last 6 samples (quadratic through 3 on short
/// sides).
fn end_deriv(sd: &Side, at_end: bool) -> Vec3 {
    let (pts, ts): (Vec<Vec3>, Vec<f64>) = if !at_end {
        (sd.points.clone(), sd.param.clone())
    } else {
        (
            sd.points.iter().rev().copied().collect(),
            sd.param.iter().rev().copied().collect(),
        )
    };
    if pts.len() >= 6 {
        let s: Vec<f64> = ts[..6].iter().map(|t| t - ts[0]).collect();
        if s.windows(2).all(|w| (w[1] - w[0]).abs() > 1e-12) {
            if let Some(coef) = polyfit(&s, &pts[..6], 4) {
                return Vec3::new(coef[1][0], coef[1][1], coef[1][2]);
            }
        }
    }
    if pts.len() < 3 {
        return Vec3::zero();
    }
    let (t0, t1, t2) = (ts[0], ts[1], ts[2]);
    let (p0, p1, p2) = (pts[0], pts[1], pts[2]);
    let (a, b) = ((t1 - t0) as f64, (t2 - t0) as f64);
    if (b - a).abs() <= 1e-300 || a == 0.0 {
        return (p1 - p0) / a.max(1e-300);
    }
    (p1 - p0) * (b / (a * (b - a))) - (p2 - p0) * (a / (b * (b - a)))
}

/// Second derivative of a side at an end, from a quartic through its first
/// 6 samples at that end.
fn end_deriv2(sd: &Side, at_end: bool) -> Vec3 {
    let (pts, ts): (Vec<Vec3>, Vec<f64>) = if !at_end {
        (sd.points.clone(), sd.param.clone())
    } else {
        (
            sd.points.iter().rev().copied().collect(),
            sd.param.iter().rev().copied().collect(),
        )
    };
    let k = pts.len().min(6);
    if k < 3 {
        return Vec3::zero();
    }
    let s: Vec<f64> = ts[..k].iter().map(|t| t - ts[0]).collect();
    let deg = 4usize.min(k - 1);
    match polyfit(&s, &pts[..k], deg) {
        Some(coef) if deg >= 2 => Vec3::new(coef[2][0], coef[2][1], coef[2][2]) * 2.0,
        _ => Vec3::zero(),
    }
}

/// Scale a so that a*B[i] matches the adjacent boundary's derivative
/// `target` at this side's end (i = 0or len-1 chosen by caller index).
fn corner_scale(sd: &Side, at_end: bool, target: Vec3, l: f64) -> f64 {
    if target.norm() < 1e-9 * l {
        return 0.0;
    }
    let b = sd.cross.as_ref().unwrap()[if at_end { sd.points.len() - 1 } else { 0 }];
    let a = target.dot(b) / b.dot(b).max(1e-300);
    if a > 1e-9 * l {
        a
    } else {
        l
    }
}

/// (constant scale, corner-exact linear scales) of a side.
fn scales(side: &Side, start_target: Vec3, end_target: Vec3, l: f64) -> (f64, [f64; 2]) {
    if !side.has_surface() {
        return (l, [l, l]);
    }
    let a0 = corner_scale(side, false, start_target, l);
    let a1 = corner_scale(side, true, end_target, l);
    let nz: Vec<f64> = [a0, a1].into_iter().filter(|a| *a > 0.0).collect();
    let mean = if nz.is_empty() {
        l
    } else {
        nz.iter().sum::<f64>() / nz.len() as f64
    };
    (mean, [a0, a1])
}

/// Sample rows (boundary first) of one side for continuity order `k`, on
/// cross knots `uc` of degree `pc`: clamped-start tangent/curvature row
/// formulas. `ll` is the linearly varying corner-exact cross scale.
/// `t2` carries the adjacent boundaries' corner second derivatives for the
/// tangential part of the cross second derivative.
fn side_rows(
    sd: &Side,
    k: usize,
    w: f64,
    ll: [f64; 2],
    uc: &[f64],
    pc: usize,
    t2: Option<(Vec3, Vec3)>,
) -> SquareResult<Vec<Vec<Vec3>>> {
    let mut rows: Vec<Vec<Vec3>> = vec![sd.points.clone()];
    if k == 0 || !sd.has_surface() {
        return Ok(rows);
    }
    if pc == 0 {
        return Err("Square degree must be at least 1".into());
    }
    let u1 = uc[pc + 1] - uc[0];
    let u2 = if pc + 2 < uc.len() {
        uc[pc + 2] - uc[0]
    } else {
        u1
    };
    let normals = sd.normals.as_ref().unwrap();
    let cross = sd.cross.as_ref().unwrap();
    let curv = sd.curvature.as_ref().unwrap();
    let mut row1: Vec<Vec3> = Vec::with_capacity(sd.points.len());
    let mut d1s: Vec<Vec3> = Vec::with_capacity(sd.points.len());
    for i in 0..sd.points.len() {
        let t = sd.param[i];
        let a = w * ((1.0 - t) * ll[0] + t * ll[1]);
        let d1 = cross[if sd.points.is_empty() { 0 } else { i }] * a;
        d1s.push(d1);
        row1.push(sd.points[i] + d1 * (u1 / pc as f64));
    }
    rows.push(row1.clone());
    if k >= 2 {
        if pc < 2 {
            return Err("Square G2 needs degree at least 2 across the side".into());
        }
        let mut row2: Vec<Vec3> = Vec::with_capacity(sd.points.len());
        for i in 0..sd.points.len() {
            let t = sd.param[i];
            let a = w * ((1.0 - t) * ll[0] + t * ll[1]);
            let nn = normals[i].normalized().unwrap_or(normals[i]);
            let mut d2v = nn * (curv[i] * a * a);
            if w == 1.0 {
                if let Some((t0v, t1v)) = t2 {
                    let blend = t0v * (1.0 - t) + t1v * t;
                    d2v += blend - nn * blend.dot(nn);
                }
            }
            row2.push(
                row1[i]
                    + ((d2v * (u1 / (pc as f64 * (pc - 1) as f64)))
                        + (row1[i] - sd.points[i]) / u1)
                        * u2,
            );
        }
        rows.push(row2);
    }
    Ok(rows)
}

/// Least-squares fit of several sample rows on ONE knot vector at the given
/// parameters (ends exact by the clamped knots).
fn fit_rows(
    rows: &[Vec<Vec3>],
    knots: &[f64],
    p: usize,
    n_cvs: usize,
    t: &[f64],
) -> Vec<Vec<Vec3>> {
    let m = t.len();
    // Basis matrix (m x n_cvs) at t.
    let mut amat = vec![vec![0.0; n_cvs]; m];
    for (i, &tt) in t.iter().enumerate() {
        let span = find_span(p, knots, n_cvs, tt);
        let b = basis_derivs(span, tt, p, 0, knots);
        for (j, v) in b[0].iter().enumerate() {
            amat[i][span - p + j] = *v;
        }
    }
    let mut ata = vec![vec![0.0; n_cvs]; n_cvs];
    for i in 0..m {
        for a in 0..n_cvs {
            let va = amat[i][a];
            if va == 0.0 {
                continue;
            }
            for b in a..n_cvs {
                ata[a][b] += va * amat[i][b];
            }
        }
    }
    for a in 0..n_cvs {
        for b in 0..a {
            ata[a][b] = ata[b][a];
        }
    }
    let solve_all = |ata: &[Vec<f64>]| -> Option<Vec<Vec<Vec3>>> {
        let mut ata = ata.to_vec();
        // Tiny ridge for rank safety (constant rows).
        let trace: f64 = (0..n_cvs).map(|i| ata[i][i]).sum();
        let ridge = 1e-12 * (trace / n_cvs as f64).max(1e-300);
        for i in 0..n_cvs {
            ata[i][i] += ridge;
        }
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let mut atq = vec![vec![0.0; 3]; n_cvs];
            for i in 0..m {
                for a in 0..n_cvs {
                    for c in 0..3 {
                        atq[a][c] += amat[i][a] * row[i].component(c);
                    }
                }
            }
            let mut a2 = ata.clone();
            crate::math::solve_dense_multi(&mut a2, &mut atq)?;
            out.push(
                (0..n_cvs)
                    .map(|i| Vec3::new(atq[i][0], atq[i][1], atq[i][2]))
                    .collect(),
            );
        }
        Some(out)
    };
    solve_all(&ata).expect("Square row fit is singular")
}

/// CV rows 0..len(first)-1 from `first`, the last ones from `last`
/// (reversed order: last[0] is the boundary), interior rows linear in
/// Greville abscissae.
fn blend_grid(first: &[Vec<Vec3>], last: &[Vec<Vec3>], n: usize, gre: &[f64]) -> Vec<Vec<Vec3>> {
    let mut g: Vec<Option<Vec<Vec3>>> = vec![None; n];
    for (j, r) in first.iter().enumerate() {
        if j < n {
            g[j] = Some(r.clone());
        }
    }
    for (j, r) in last.iter().enumerate() {
        if j < n {
            g[n - 1 - j] = Some(r.clone());
        }
    }
    let a = first.len().saturating_sub(1);
    let b = n.saturating_sub(last.len());
    if a < b && a < n && b < n {
        if let (Some(ga), Some(gb)) = (&g[a], &g[b]) {
            let (ga, gb) = (ga.clone(), gb.clone());
            for j in (a + 1)..b {
                let s = (gre[j] - gre[a]) / ((gre[b] - gre[a]).abs().max(1e-300)).copysign(1.0);
                let s = ((gre[j] - gre[a]) / (gre[b] - gre[a])).clamp(0.0, 1.0);
                let _ = s;
                let f = ((gre[j] - gre[a]) / (gre[b] - gre[a]));
                let f = if (gre[b] - gre[a]).abs() < 1e-300 {
                    0.0
                } else {
                    f.clamp(0.0, 1.0)
                };
                g[j] = Some(
                    ga.iter()
                        .zip(&gb)
                        .map(|(x, y)| (*x) * (1.0 - f) + (*y) * f)
                        .collect(),
                );
            }
        }
    }
    g.into_iter()
        .map(|r| r.unwrap_or_else(|| vec![Vec3::zero()]))
        .collect()
}

/// Number of crossed quad corners of the CV net.
fn net_folds(x: &[Vec<Vec3>]) -> usize {
    let nu = x.len();
    if nu < 2 {
        return 0;
    }
    let nv = x[0].len();
    if nv < 2 {
        return 0;
    }
    let mut lo = Vec3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY);
    let mut hi = Vec3::new(f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
    for row in x {
        for p in row {
            lo = lo.min(*p);
            hi = hi.max(*p);
        }
    }
    let tiny = 1e-9 * (hi - lo).abs_max().max(1e-300);
    let mut folds = 0usize;
    for i in 0..nu - 1 {
        for j in 0..nv - 1 {
            let (a, b, c, d) = (x[i][j], x[i + 1][j], x[i + 1][j + 1], x[i][j + 1]);
            let shortest = (b - a)
                .norm()
                .min((c - b).norm())
                .min((d - c).norm())
                .min((a - d).norm());
            let cr = [
                (b - a).cross(d - a),
                (c - b).cross(a - b),
                (d - c).cross(b - c),
                (a - d).cross(c - d),
            ];
            let nq = cr[0] + cr[1] + cr[2] + cr[3];
            let ln = nq.norm();
            if shortest < tiny || ln < 1e-14 {
                continue;
            }
            for v in cr {
                if v.dot(nq) / ln < -0.05 * ln / 4.0 {
                    folds += 1;
                }
            }
        }
    }
    folds
}

/// A side's G1 can be impossible at a corner (the two neighbours' tangent
/// planes differ there, or the adjacent edge leaves the plane): ease its
/// rows to zero toward such corners over half the side. Returns
/// (fade1, fade2) per side.
fn corner_fades(sides: &[Side], ks: &[usize], free: &[bool]) -> (Vec<Vec<f64>>, Vec<Vec<f64>>) {
    let mut fade1: Vec<Vec<f64>> = sides.iter().map(|sd| vec![1.0; sd.points.len()]).collect();
    let mut fade2: Vec<Vec<f64>> = sides.iter().map(|sd| vec![1.0; sd.points.len()]).collect();
    // (side a, a_at_start, side b, b_at_start) for the four corners.
    let corners = [
        (0usize, true, 3usize, true),
        (0, false, 1, true),
        (2, true, 3, false),
        (2, false, 1, false),
    ];
    let mut limit: std::collections::HashMap<(usize, bool), usize> = Default::default();
    for &(ia, ea_start, ib, eb_start) in &corners {
        for &(i, e_start, j, f_start) in
            &[(ia, ea_start, ib, eb_start), (ib, eb_start, ia, ea_start)]
        {
            let k = ks[i];
            let s = &sides[i];
            let t = &sides[j];
            if k == 0 || !s.has_surface() || free[j] {
                continue;
            }
            let normals = s.normals.as_ref().unwrap();
            let n_raw = normals[if e_start { 0 } else { normals.len() - 1 }];
            let n = match n_raw.normalized() {
                Some(v) => v,
                None => continue,
            };
            let tp = &t.points;
            if tp.len() < 2 {
                continue;
            }
            let tb_raw = if f_start {
                tp[1] - tp[0]
            } else {
                tp[tp.len() - 2] - tp[tp.len() - 1]
            };
            let tb = match tb_raw.normalized() {
                Some(v) => v,
                None => continue,
            };
            let mut bad = tb.dot(n).abs() > (1.0f64).to_radians().sin();
            if ks[j] >= 1 && t.has_surface() {
                let tn = t.normals.as_ref().unwrap();
                let m_raw = tn[if f_start { 0 } else { tn.len() - 1 }];
                if let Some(m) = m_raw.normalized() {
                    if n.dot(m).abs().clamp(0.0, 1.0).acos().to_degrees() > 1.0 {
                        bad = true;
                    }
                }
            }
            if bad {
                let e = limit.entry((i, e_start)).or_insert(3);
                *e = (*e).min(0);
            }
        }
    }
    for ((i, e_start), c) in &limit {
        let sd = &sides[*i];
        for k in 0..sd.points.len() {
            let t = if *e_start {
                sd.param[k]
            } else {
                1.0 - sd.param[k]
            };
            let x = (t / CORNER_FADE).clamp(0.0, 1.0);
            let ramp = x * x * (3.0 - 2.0 * x);
            if *c < 1 {
                fade1[*i][k] = fade1[*i][k].min(ramp);
                fade2[*i][k] = fade2[*i][k].min(ramp);
            }
        }
    }
    (fade1, fade2)
}

/// Four raw sides in any order/direction -> [bottom, right, top, left] with
/// bottom/top along +u and left/right along +v, plus the index map into
/// `raw` and whether each positioned side was reversed from its input.
fn order_sides(raw: &[Side]) -> (Vec<Side>, Vec<usize>, Vec<bool>) {
    let (order, _) = crate::loopfill::chain(raw);
    let oriented: Vec<Side> = order
        .iter()
        .map(|&(i, rev)| {
            if rev {
                raw[i].reversed()
            } else {
                raw[i].clone()
            }
        })
        .collect();
    let idx: Vec<usize> = order.iter().map(|&(i, _)| i).collect();
    let rev: Vec<bool> = order.iter().map(|&(_, r)| r).collect();
    let positioned = vec![
        oriented[0].clone(),
        oriented[1].clone(),
        oriented[2].reversed(),
        oriented[3].reversed(),
    ];
    let pidx = vec![idx[0], idx[1], idx[2], idx[3]];
    let prev = vec![rev[0], rev[1], !rev[2], !rev[3]];
    (positioned, pidx, prev)
}

fn mean_side_gap(a: &Side, b: &Side) -> f64 {
    if a.points.is_empty() {
        return 1.0;
    }
    let s: f64 = a
        .param
        .iter()
        .map(|&t| a_point(a, t).distance(point_at(b, t)))
        .sum();
    (s / a.points.len() as f64).max(1e-300)
}

fn a_point(sd: &Side, t: f64) -> Vec3 {
    point_at(sd, t)
}

/// The boolean-sum Coons net X0 from the sides' fitted CV rows.
#[allow(clippy::too_many_arguments)]
fn build_x0(
    sides: &[Side],
    ks: &[usize],
    weights: &[f64],
    uu: &[f64],
    p: usize,
    uv: &[f64],
    q: usize,
    t2s: &[Option<(Vec3, Vec3)>; 4],
) -> SquareResult<Vec<Vec<Vec3>>> {
    let (bottom, right, top, left) = (&sides[0], &sides[1], &sides[2], &sides[3]);
    let (kb, kr, kt, kl) = (ks[0], ks[1], ks[2], ks[3]);
    let nu = uu.len() - p - 1;
    let nv = uv.len() - q - 1;
    if nu < kl + kr + 2 || nv < kb + kt + 2 {
        return Err("too few CVs".into());
    }
    let lv = mean_side_gap(bottom, top);
    let lu = mean_side_gap(left, right);
    let lb = scales(bottom, end_deriv(left, false), end_deriv(right, false), lv).1;
    let lt = scales(top, -end_deriv(left, true), -end_deriv(right, true), lv).1;
    let ll = scales(left, end_deriv(bottom, false), end_deriv(top, false), lu).1;
    let lr = scales(right, -end_deriv(bottom, true), -end_deriv(top, true), lu).1;

    let rows_of = |sd: &Side,
                   k: usize,
                   w: f64,
                   l: [f64; 2],
                   uc: &[f64],
                   pc: usize,
                   ua: &[f64],
                   pa: usize,
                   na: usize,
                   t2: Option<(Vec3, Vec3)>|
     -> SquareResult<Vec<Vec<Vec3>>> {
        let rows = side_rows(sd, k, w, l, uc, pc, t2)?;
        Ok(fit_rows(&rows, ua, pa, na, &sd.param))
    };
    let fb = rows_of(bottom, kb, weights[0], lb, uv, q, uu, p, nu, t2s[0])?;
    let ft = rows_of(top, kt, weights[2], lt, uv, q, uu, p, nu, t2s[2])?;
    let fl = rows_of(left, kl, weights[3], ll, uu, p, uv, q, nv, t2s[3])?;
    let fr = rows_of(right, kr, weights[1], lr, uu, p, uv, q, nv, t2s[1])?;

    let gu = greville_params(p, uu, nu);
    let gv = greville_params(q, uv, nv);
    // LV[i][j]: bottom/top rows blended along v, transposed to (nu, nv).
    let lv_grid = blend_grid(&fb, &ft, nv, &gv); // [j][i]
    let mut lv_mat = vec![vec![Vec3::zero(); nv]; nu];
    for j in 0..nv {
        for i in 0..nu {
            lv_mat[i][j] = lv_grid[j][i];
        }
    }
    let lu_mat = blend_grid(&fl, &fr, nu, &gu); // [i][j]
    let t_first: Vec<Vec<Vec3>> = (0..fl.len()).map(|i| lv_mat[i].clone()).collect();
    let t_last: Vec<Vec<Vec3>> = (0..fr.len()).map(|i| lv_mat[nu - 1 - i].clone()).collect();
    let t_mat = blend_grid(&t_first, &t_last, nu, &gu);
    let mut s: Vec<Vec<Vec3>> = (0..nu)
        .map(|i| {
            (0..nv)
                .map(|j| lu_mat[i][j] + lv_mat[i][j] - t_mat[i][j])
                .collect()
        })
        .collect();
    // CVs inside a side's rows belong to that side; ties average.
    let (nl, nr_, nb_, nt) = (fl.len(), fr.len(), fb.len(), ft.len());
    for i in 0..nu {
        for j in 0..nv {
            let di: Option<usize> = if i < nl {
                Some(i)
            } else if i >= nu.saturating_sub(nr_) && nr_ > 0 {
                Some(nu - 1 - i)
            } else {
                None
            };
            let dj: Option<usize> = if j < nb_ {
                Some(j)
            } else if j >= nv.saturating_sub(nt) && nt > 0 {
                Some(nv - 1 - j)
            } else {
                None
            };
            match (di, dj) {
                (None, None) => {}
                (Some(di_), None) => {
                    let _ = di_;
                    s[i][j] = lu_mat[i][j];
                }
                (None, Some(_)) => s[i][j] = lv_mat[i][j],
                (Some(di_), Some(dj_)) => {
                    if di_ < dj_ {
                        s[i][j] = lu_mat[i][j];
                    } else if dj_ < di_ {
                        s[i][j] = lv_mat[i][j];
                    } else {
                        s[i][j] = (lu_mat[i][j] + lv_mat[i][j]) * 0.5;
                    }
                }
            }
        }
    }
    Ok(s)
}

/// End stencil weights for value / first / second cross derivative at a
/// clamped end (mirrored to an inward parameter when `at_end`).
fn end_stencil(uc: &[f64], pc: usize, at_end: bool) -> ([f64; 3], [f64; 3]) {
    let u: Vec<f64> = if at_end {
        let last = *uc.last().unwrap();
        uc.iter().rev().map(|x| last - x).collect()
    } else {
        uc.to_vec()
    };
    let u1 = u[pc + 1] - u[0];
    let u2 = if pc + 2 < u.len() {
        u[pc + 2] - u[0]
    } else {
        u1
    };
    let d1 = [-(pc as f64) / u1, pc as f64 / u1, 0.0];
    let d2 = if pc >= 2 {
        let c = pc as f64 * (pc - 1) as f64 / u1;
        [c / u1, -c * (1.0 / u1 + 1.0 / u2), c / u2]
    } else {
        [0.0; 3]
    };
    (d1, d2)
}

fn eval_sparse_local(row: &[(usize, f64)], x: &[Vec3]) -> Vec3 {
    let mut s = Vec3::zero();
    for &(c, v) in row {
        s += x[c] * v;
    }
    s
}

struct LsSide {
    stencil0: Vec<Vec<(usize, f64)>>,
    stencil1: Vec<Vec<(usize, f64)>>,
    stencil2: Option<Vec<Vec<(usize, f64)>>>,
    d1pref: Vec<Vec3>,
    d2pref: Vec<Vec3>,
    s1: f64,
}

/// Weighted least-squares refinement of the boolean-sum net (see module
/// docs). `prefs` are the per-side linear cross scales.
#[allow(clippy::too_many_arguments)]
fn ls_solve(
    x0: &[Vec<Vec3>],
    sides: &[Side],
    ks: &[usize],
    free: &[bool],
    weights: &[f64],
    prefs: &[[f64; 2]; 4],
    fade1: &[Vec<f64>],
    fade2: &[Vec<f64>],
    uu: &[f64],
    p: usize,
    uv: &[f64],
    q: usize,
    size: f64,
) -> SquareResult<Vec<Vec<Vec3>>> {
    let nu = x0.len();
    let nv = x0[0].len();
    let ncv = nu * nv;
    let x0f: Vec<Vec3> = x0.iter().flatten().copied().collect();
    // (line0, step, along knots/deg, cross knots/deg, at_end, transposed)
    let geo: [(i64, i64, &[f64], usize, &[f64], usize, bool, bool); 4] = [
        (0, 1, uu, p, uv, q, false, false),
        (nu as i64 - 1, -1, uv, q, uu, p, true, true),
        (nv as i64 - 1, -1, uu, p, uv, q, true, false),
        (0, 1, uv, q, uu, p, false, true),
    ];
    let mut eqs: Vec<LsSide> = Vec::with_capacity(4);
    for si in 0..4 {
        let sd = &sides[si];
        let (line0, step, ua, pa, uc, pc, at_end, transp) = geo[si];
        let na = ua.len() - pa - 1;
        let lim = if transp { nu as i64 } else { nv as i64 };
        let mut lines: Vec<i64> = Vec::new();
        for r in 0..3 {
            let l = line0 + step * r;
            if l >= 0 && l < lim {
                lines.push(l);
            }
        }
        // Along-basis matrix (samples x na).
        let mut amat = vec![vec![0.0; na]; sd.points.len()];
        for (i, &tt) in sd.param.iter().enumerate() {
            let span = find_span(pa, ua, na, tt);
            let b = basis_derivs(span, tt, pa, 0, ua);
            for (j, v) in b[0].iter().enumerate() {
                amat[i][span - pa + j] = *v;
            }
        }
        let stencil = |d: &[f64]| -> Vec<Vec<(usize, f64)>> {
            let used = d.len().min(lines.len());
            (0..sd.points.len())
                .map(|s| {
                    let mut row: Vec<(usize, f64)> = Vec::new();
                    for r in 0..used {
                        let line = lines[r] as usize;
                        for a in 0..na {
                            let v = d[r] * amat[s][a];
                            if v != 0.0 {
                                let col = if transp { line * nv + a } else { a * nv + line };
                                row.push((col, v));
                            }
                        }
                    }
                    row
                })
                .collect()
        };
        let (d1, d2) = end_stencil(uc, pc, at_end);
        let stencil0 = stencil(&[1.0]);
        let stencil1 = stencil(&d1[..2]);
        let stencil2 = if lines.len() >= 3 && pc >= 2 {
            Some(stencil(&d2))
        } else {
            None
        };
        // Natural tangential preferences from the boolean-sum net.
        let al = |i: usize| -> f64 {
            weights[si] * ((1.0 - sd.param[i]) * prefs[si][0] + sd.param[i] * prefs[si][1])
        };
        let mut d1pref: Vec<Vec3> = Vec::with_capacity(sd.points.len());
        let mut d2pref: Vec<Vec3> = Vec::with_capacity(sd.points.len());
        if sd.has_surface() {
            let normals = sd.normals.as_ref().unwrap();
            let curv = sd.curvature.as_ref().unwrap();
            for i in 0..sd.points.len() {
                let nn = normals[i].normalized().unwrap_or(normals[i]);
                let v1 = eval_sparse_local(&stencil1[i], &x0f);
                let d1p = v1 - nn * v1.dot(nn);
                d1pref.push(d1p);
                let d2raw = nn * (curv[i] * al(i) * al(i));
                let d2p = match &stencil2 {
                    Some(st) => {
                        let v2 = eval_sparse_local(&st[i], &x0f);
                        v2 - nn * v2.dot(nn) + nn * d2raw.dot(nn)
                    }
                    None => d2raw,
                };
                d2pref.push(d2p);
            }
        }
        let s1 = if d1pref.is_empty() {
            1.0
        } else {
            (d1pref.iter().map(|v| v.norm()).sum::<f64>() / d1pref.len() as f64).max(1e-300)
        };
        eqs.push(LsSide {
            stencil0,
            stencil1,
            stencil2,
            d1pref,
            d2pref,
            s1,
        });
    }

    let ext0 = {
        let mut lo = Vec3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY);
        let mut hi = Vec3::new(f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
        for sd in sides {
            for pt in &sd.points {
                lo = lo.min(*pt);
                hi = hi.max(*pt);
            }
        }
        (hi - lo).abs_max().max(1e-300)
    };

    let solve_at_scale = |scale: f64| -> SquareResult<Vec<Vec<Vec3>>> {
        let dim = 3 * ncv;
        let mut qm = vec![0.0; dim * dim];
        let mut b = vec![0.0; dim];
        let add_plain = |qm: &mut Mat,
                         b: &mut Vec<f64>,
                         rows: &[Vec<(usize, f64)>],
                         targets: &[Vec3],
                         ws: &[f64]| {
            for (s, row) in rows.iter().enumerate() {
                let w = ws[s];
                if w == 0.0 {
                    continue;
                }
                for d in 0..3 {
                    let row3: Vec<(usize, f64)> =
                        row.iter().map(|&(c, v)| (c * 3 + d, w * v)).collect();
                    crate::loopfill::ata_add(qm, dim, std::slice::from_ref(&row3));
                    let rhs = w * targets[s].component(d);
                    for &(c, v) in &row3 {
                        b[c] += v * rhs;
                    }
                }
            }
        };
        let add_joined = |qm: &mut Mat,
                          b: &mut Vec<f64>,
                          rows: &[Vec<(usize, f64)>],
                          normals: &[Vec3],
                          targets: &[f64],
                          ws: &[f64]| {
            for (s, row) in rows.iter().enumerate() {
                let w = ws[s];
                if w == 0.0 {
                    continue;
                }
                let nn = normals[s];
                let mut row3: Vec<(usize, f64)> = Vec::with_capacity(row.len() * 3);
                for &(c, v) in row {
                    for d in 0..3 {
                        row3.push((c * 3 + d, w * v * nn.component(d)));
                    }
                }
                crate::loopfill::ata_add(qm, dim, std::slice::from_ref(&row3));
                let rhs = w * targets[s];
                for &(c, v) in &row3 {
                    b[c] += v * rhs;
                }
            }
        };
        for si in 0..4 {
            if free[si] {
                continue;
            }
            let sd = &sides[si];
            let eq = &eqs[si];
            let m = sd.points.len();
            // G0 position.
            add_plain(&mut qm, &mut b, &eq.stencil0, &sd.points, &vec![W_G0; m]);
            if !sd.has_surface() || ks[si] == 0 {
                continue;
            }
            let normals_raw = sd.normals.as_ref().unwrap();
            let normals: Vec<Vec3> = normals_raw
                .iter()
                .map(|n| n.normalized().unwrap_or(*n))
                .collect();
            let s1 = eq.s1;
            let s2 = s1 * s1 / size;
            let w_g1: Vec<f64> = fade1[si].iter().map(|f| f * W_G1 / s1).collect();
            add_joined(
                &mut qm,
                &mut b,
                &eq.stencil1,
                &normals,
                &vec![0.0; m],
                &w_g1,
            );
            let w_p1: Vec<f64> = fade1[si].iter().map(|f| f * W_PREF1 / s1).collect();
            add_plain(&mut qm, &mut b, &eq.stencil1, &eq.d1pref, &w_p1);
            if ks[si] >= 2 {
                if let Some(st2) = &eq.stencil2 {
                    let w_g2: Vec<f64> = fade2[si].iter().map(|f| f * W_G2 / s2).collect();
                    let targets2: Vec<f64> = eq
                        .d2pref
                        .iter()
                        .zip(&normals)
                        .map(|(d2v, nn)| d2v.dot(*nn))
                        .collect();
                    add_joined(&mut qm, &mut b, st2, &normals, &targets2, &w_g2);
                    let w_p2: Vec<f64> = fade2[si].iter().map(|f| f * W_PREF2 / s2).collect();
                    add_plain(&mut qm, &mut b, st2, &eq.d2pref, &w_p2);
                }
            }
        }
        // Net fairness: second differences toward the boolean-sum net's.
        {
            let wfair = scale * 1.0 / size;
            let mut rows: Vec<Vec<(usize, f64)>> = Vec::new();
            let mut targets: Vec<Vec3> = Vec::new();
            for i in 1..nu.saturating_sub(1) {
                for j in 0..nv {
                    rows.push(vec![
                        ((i - 1) * nv + j, 1.0),
                        (i * nv + j, -2.0),
                        ((i + 1) * nv + j, 1.0),
                    ]);
                    targets.push(x0[i - 1][j] - x0[i][j] * 2.0 + x0[i + 1][j]);
                }
            }
            for i in 0..nu {
                for j in 1..nv.saturating_sub(1) {
                    rows.push(vec![
                        (i * nv + j - 1, 1.0),
                        (i * nv + j, -2.0),
                        (i * nv + j + 1, 1.0),
                    ]);
                    targets.push(x0[i][j - 1] - x0[i][j] * 2.0 + x0[i][j + 1]);
                }
            }
            let ws = vec![wfair; rows.len()];
            add_plain(&mut qm, &mut b, &rows, &targets, &ws);
        }
        // Weak pull to the boolean-sum net.
        {
            let wf = W_FILL / size;
            for cv in 0..ncv {
                for d in 0..3 {
                    let idx = cv * 3 + d;
                    qm[idx * dim + idx] += wf * wf;
                    b[idx] += wf * wf * x0f[cv].component(d);
                }
            }
        }
        let sol = crate::loopfill::solve_net(&qm, &b, ncv, nu, p.max(q))?;
        Ok((0..nu)
            .map(|i| (0..nv).map(|j| sol[i * nv + j]).collect())
            .collect())
    };

    let mut grid = solve_at_scale(FAIR_STEPS[0])?;
    for &scale in &FAIR_STEPS[1..] {
        let ext = {
            let mut lo = Vec3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY);
            let mut hi = Vec3::new(f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
            for row in &grid {
                for pt in row {
                    lo = lo.min(*pt);
                    hi = hi.max(*pt);
                }
            }
            (hi - lo).abs_max()
        };
        if net_folds(&grid) == 0 && ext <= NET_EXT_MAX * ext0 {
            break;
        }
        grid = solve_at_scale(scale)?;
    }
    Ok(grid)
}

type Mat = Vec<f64>;

fn eval6(
    grid: &[Vec<Vec3>],
    uu: &[f64],
    p: usize,
    uv: &[f64],
    q: usize,
    u: f64,
    v: f64,
) -> (Vec3, Vec3, Vec3, Vec3, Vec3, Vec3) {
    let nu = grid.len();
    let nv = grid[0].len();
    let flat: Vec<Vec3> = grid.iter().flatten().copied().collect();
    let su = find_span(p, uu, nu, u);
    let sv = find_span(q, uv, nv, v);
    let du = basis_derivs(su, u, p, 2, uu);
    let dv = basis_derivs(sv, v, q, 2, uv);
    let row = |da: usize, db: usize| -> Vec<(usize, f64)> {
        let mut out = Vec::new();
        for i in 0..=p {
            for j in 0..=q {
                let val = du[da][i] * dv[db][j];
                if val != 0.0 {
                    out.push(((su - p + i) * nv + (sv - q + j), val));
                }
            }
        }
        out
    };
    let ev = |r: &[(usize, f64)]| eval_sparse_local(r, &flat);
    (
        ev(&row(0, 0)),
        ev(&row(1, 0)),
        ev(&row(0, 1)),
        ev(&row(2, 0)),
        ev(&row(1, 1)),
        ev(&row(0, 2)),
    )
}

fn lstsq2_local(su: &[Vec3], sv: &[Vec3], r: &[Vec3]) -> Vec<[f64; 2]> {
    su.iter()
        .zip(sv)
        .zip(r)
        .map(|((x, y), rr)| {
            let (a, b, c) = (x.dot(*x), x.dot(*y), y.dot(*y));
            let det = a * c - b * b;
            if det <= 1e-14 * a.max(c).powi(2) {
                [0.0, 0.0]
            } else {
                [
                    (c * x.dot(*rr) - b * y.dot(*rr)) / det,
                    (a * y.dot(*rr) - b * x.dot(*rr)) / det,
                ]
            }
        })
        .collect()
}

/// Achieved continuity along the 4 sides (interior samples): max gap, max
/// normal angle (G1/G2 sides, fade-weighted) and max curvature mismatch
/// (G2 sides, relative), per positioned side.
#[allow(clippy::too_many_arguments)]
fn measure(
    grid: &[Vec<Vec3>],
    uu: &[f64],
    p: usize,
    uv: &[f64],
    q: usize,
    sides: &[Side],
    ks: &[usize],
    free: &[bool],
    fade1: &[Vec<f64>],
    fade2: &[Vec<f64>],
) -> ([SquareFit; 4], f64) {
    let size = bbox_size(sides);
    let mut kref = 1.0 / size;
    for (sd, &k) in sides.iter().zip(ks) {
        if k >= 2 && sd.has_surface() {
            if let Some(curv) = &sd.curvature {
                kref = kref.max(curv.iter().fold(0.0f64, |a, c| a.max(c.abs())));
            }
        }
    }
    let mut fits = [SquareFit {
        gap: 0.0,
        angle_deg: 0.0,
        curv_rel: 0.0,
    }; 4];
    let mut score = 0.0f64;
    for si in 0..4 {
        if free[si] {
            continue;
        }
        let sd = &sides[si];
        let k = ks[si];
        let n = sd.points.len();
        if n < 3 {
            continue;
        }
        let mut idxs: Vec<usize> = (0..15)
            .map(|i| {
                let f = if i == 0 { 0.0 } else { i as f64 / 14.0 };
                (1.0 + f * (n as f64 - 3.0)).round() as usize
            })
            .collect();
        idxs.dedup();
        let mut gap = 0.0f64;
        let mut ang = 0.0f64;
        let mut curv = 0.0f64;
        for &i in &idxs {
            let t = sd.param[i];
            let (u, v) = match si {
                0 => (t, 0.0),
                1 => (1.0, t),
                2 => (t, 1.0),
                _ => (0.0, t),
            };
            let (s, su, sv, suu, suv, svv) = eval6(grid, uu, p, uv, q, u, v);
            gap = gap.max(s.distance(sd.points[i]));
            if k == 0 || !sd.has_surface() {
                continue;
            }
            let Some(nrm) = su.cross(sv).normalized() else {
                continue;
            };
            let normals = sd.normals.as_ref().unwrap();
            ang = ang.max(
                fade1[si][i]
                    * nrm
                        .dot(normals[i])
                        .abs()
                        .clamp(0.0, 1.0)
                        .acos()
                        .to_degrees(),
            );
            if k >= 2 {
                let braw = sd.cross.as_ref().unwrap()[i];
                let Some(b) = braw.normalized() else { continue };
                let ac = lstsq2_local(&[su], &[sv], &[b])[0];
                let (a_, c_) = (ac[0], ac[1]);
                let kp = (a_ * a_ * suu.dot(nrm)
                    + 2.0 * a_ * c_ * suv.dot(nrm)
                    + c_ * c_ * svv.dot(nrm))
                    * nrm.dot(normals[i]).signum();
                let kt = sd.curvature.as_ref().unwrap()[i];
                curv = curv.max(fade2[si][i] * (kp - kt).abs() / kref);
            }
        }
        fits[si] = SquareFit {
            gap,
            angle_deg: ang,
            curv_rel: curv,
        };
    }
    let trim_side = sides
        .iter()
        .zip(ks)
        .any(|(sd, &k)| k > 0 && sd.has_surface());
    let gap_rel = if trim_side { 1e-3 } else { 1e-4 };
    for f in &fits {
        score = score
            .max(f.gap / (gap_rel * size))
            .max(f.angle_deg / 0.1)
            .max(f.curv_rel / 0.10);
    }
    (fits, score)
}

/// One Square through 3 or 4 sampled sides (any order and direction).
/// `sides_in`/`conts_in` are in the caller's pick order.
pub fn square_surface(
    sides_in: &[Side],
    conts_in: &[SquareCont],
    opts: &SquareOptions,
) -> SquareResult<SquareSolution> {
    if sides_in.len() != 3 && sides_in.len() != 4 {
        return Err("Square needs 4 boundaries (or 3: one corner collapses to a point)".into());
    }
    if !conts_in.is_empty() && conts_in.len() != sides_in.len() {
        return Err("Square continuity count does not match the picked sides".into());
    }
    let conts: Vec<SquareCont> = if conts_in.is_empty() {
        vec![SquareCont::G0; sides_in.len()]
    } else {
        conts_in.to_vec()
    };
    let weights_in: Vec<f64> = if opts.weights.is_empty() {
        vec![1.0; sides_in.len()]
    } else if opts.weights.len() == sides_in.len() {
        opts.weights.clone()
    } else {
        return Err("Square weights count does not match the picked sides".into());
    };

    // Raw 4 sides + per-raw conts/weights/input-index (MAX = collapsed).
    let (raw, raw_conts, raw_weights, raw_input): (
        Vec<Side>,
        Vec<SquareCont>,
        Vec<f64>,
        Vec<usize>,
    ) = if sides_in.len() == 3 {
        let (order3, _) = crate::loopfill::chain(sides_in);
        let mut raw: Vec<Side> = order3
            .iter()
            .map(|&(i, rev)| {
                if rev {
                    sides_in[i].reversed()
                } else {
                    sides_in[i].clone()
                }
            })
            .collect();
        let pt = raw[0].points[0];
        let m = raw[0].points.len();
        raw.push(Side::curve(vec![pt; m])?);
        let mut rc: Vec<SquareCont> = order3.iter().map(|&(i, _)| conts[i]).collect();
        rc.push(SquareCont::G0);
        let mut rw: Vec<f64> = order3.iter().map(|&(i, _)| weights_in[i]).collect();
        rw.push(1.0);
        let mut ri: Vec<usize> = order3.iter().map(|&(i, _)| i).collect();
        ri.push(usize::MAX);
        (raw, rc, rw, ri)
    } else {
        (
            sides_in.to_vec(),
            conts.clone(),
            weights_in.clone(),
            vec![0, 1, 2, 3],
        )
    };

    let (sides, pidx, prev) = order_sides(&raw);
    let pconts: Vec<SquareCont> = pidx.iter().map(|&i| raw_conts[i]).collect();
    let pweights: Vec<f64> = pidx.iter().map(|&i| raw_weights[i]).collect();
    let porder: [usize; 4] = [
        raw_input[pidx[0]],
        raw_input[pidx[1]],
        raw_input[pidx[2]],
        raw_input[pidx[3]],
    ];
    let free: Vec<bool> = pconts.iter().map(|c| *c == SquareCont::Free).collect();
    let ks: Vec<usize> = pconts
        .iter()
        .zip(&sides)
        .map(|(c, sd)| if sd.has_surface() { c.order() } else { 0 })
        .collect();
    let size = bbox_size(&sides);
    let (fade1, fade2) = corner_fades(&sides, &ks, &free);

    let (kb, kr, kt, kl) = (ks[0], ks[1], ks[2], ks[3]);
    let du_auto = (1 + kl + kr).max(3);
    let dv_auto = (1 + kb + kt).max(3);
    let (p, q) = match (opts.degree_u, opts.degree_v) {
        (None, None) => {
            let d = du_auto.max(dv_auto);
            (d, d)
        }
        (Some(a), None) => (a, dv_auto),
        (None, Some(b)) => (du_auto, b),
        (Some(a), Some(b)) => (a, b),
    };
    if p == 0 || q == 0 {
        return Err("Square degree must be at least 1".into());
    }

    // Tangential corner second derivatives per side (adjacent boundaries).
    let t2s: [Option<(Vec3, Vec3)>; 4] = [
        if kb >= 2 && sides[0].has_surface() {
            Some((end_deriv2(&sides[3], false), end_deriv2(&sides[1], false)))
        } else {
            None
        },
        if kr >= 2 && sides[1].has_surface() {
            Some((end_deriv2(&sides[0], true), end_deriv2(&sides[2], true)))
        } else {
            None
        },
        if kt >= 2 && sides[2].has_surface() {
            Some((end_deriv2(&sides[3], true), end_deriv2(&sides[1], true)))
        } else {
            None
        },
        if kl >= 2 && sides[3].has_surface() {
            Some((end_deriv2(&sides[0], false), end_deriv2(&sides[2], false)))
        } else {
            None
        },
    ];
    // Soft-preference cross scales (corner-exact linear).
    let lv = mean_side_gap(&sides[0], &sides[2]);
    let lu = mean_side_gap(&sides[3], &sides[1]);
    let prefs: [[f64; 2]; 4] = [
        scales(
            &sides[0],
            end_deriv(&sides[3], false),
            end_deriv(&sides[1], false),
            lv,
        )
        .1,
        scales(
            &sides[1],
            -end_deriv(&sides[0], true),
            -end_deriv(&sides[2], true),
            lu,
        )
        .1,
        scales(
            &sides[2],
            -end_deriv(&sides[3], true),
            -end_deriv(&sides[1], true),
            lv,
        )
        .1,
        scales(
            &sides[3],
            end_deriv(&sides[0], false),
            end_deriv(&sides[2], false),
            lu,
        )
        .1,
    ];

    struct Built {
        grid: Vec<Vec<Vec3>>,
        uu: Vec<f64>,
        uv: Vec<f64>,
        spans: (usize, usize),
        fits: [SquareFit; 4],
        score: f64,
        folds: usize,
    }
    let build_one = |spans_u: usize, spans_v: usize| -> SquareResult<Built> {
        let nu = p + spans_u;
        let nv = q + spans_v;
        let uu = uniform_clamped_knots(p, spans_u);
        let uv = uniform_clamped_knots(q, spans_v);
        let x0 = build_x0(&sides, &ks, &pweights, &uu, p, &uv, q, &t2s)?;
        let grid = ls_solve(
            &x0, &sides, &ks, &free, &pweights, &prefs, &fade1, &fade2, &uu, p, &uv, q, size,
        )?;
        let folds = net_folds(&grid);
        let (fits, mut score) = measure(&grid, &uu, p, &uv, q, &sides, &ks, &free, &fade1, &fade2);
        if folds > 0 {
            score += 100.0 * folds as f64;
        }
        let _ = (nu, nv);
        Ok(Built {
            grid,
            uu,
            uv,
            spans: (spans_u, spans_v),
            fits,
            score,
            folds,
        })
    };

    let best: Built = if opts.spans_u > 0 && opts.spans_v > 0 {
        build_one(opts.spans_u, opts.spans_v)?
    } else {
        let mut best: Option<Built> = None;
        for s in 1..=6usize {
            let su = if opts.spans_u > 0 { opts.spans_u } else { s };
            let sv = if opts.spans_v > 0 { opts.spans_v } else { s };
            let cand = match build_one(su, sv) {
                Ok(c) => c,
                Err(_) => continue,
            };
            let done = cand.score <= 1.0;
            match &best {
                None => best = Some(cand),
                Some(b) if cand.score < b.score => best = Some(cand),
                _ => {}
            }
            if done {
                break;
            }
        }
        match best {
            Some(b) => b,
            None => {
                return Err(format!(
                    "degree {p} x {q}: too few CVs for the chosen continuity"
                ))
            }
        }
    };

    Ok(SquareSolution {
        cvs: best.grid,
        knots_u: best.uu,
        knots_v: best.uv,
        degree: (p, q),
        spans: best.spans,
        order: porder,
        reversed: [prev[0], prev[1], prev[2], prev[3]],
        fits: best.fits,
        score: best.score,
        folds: best.folds,
    })
}

/// A loft through section sides: CV grid, knots and degrees. U runs across
/// the sections, V along them.
#[derive(Clone, Debug)]
pub struct LoftSolution {
    pub cvs: Vec<Vec<Vec3>>,
    pub knots_u: Vec<f64>,
    pub knots_v: Vec<f64>,
    pub degree_u: usize,
    pub degree_v: usize,
    /// Largest deviation from the resampled section points, in model units.
    pub max_section_dev: f64,
    /// Blend fits (blend_loft only): max boundary gap, max tangency angle
    /// (deg), max curvature mismatch (relative) at the two sides.
    pub gap: f64,
    pub angle_deg: f64,
    pub curv_rel: f64,
}

fn resample_open(sd: &Side, m: usize) -> Vec<Vec3> {
    (0..m)
        .map(|i| point_at(sd, i as f64 / (m - 1) as f64))
        .collect()
}

/// Resample a (possibly closed) section to `m` arc-length points; a closed
/// section (first ~ last sample) resamples cyclically without the duplicate
/// end point.
fn resample_section(sd: &Side, m: usize) -> (Vec<Vec3>, bool) {
    let size = bbox_size(std::slice::from_ref(sd));
    let closed = sd.points.len() > 3
        && sd.points[0].distance(*sd.points.last().unwrap()) < 1e-6 * size;
    if !closed {
        return (resample_open(sd, m), false);
    }
    // Cumulative over the cycle (including the closing segment).
    let pts = &sd.points[..sd.points.len() - 1];
    let n = pts.len();
    let mut cum = vec![0.0];
    for i in 1..=n {
        cum.push(cum[i - 1] + pts[i - 1].distance(pts[i % n]));
    }
    let total = *cum.last().unwrap();
    let at = |s: f64| -> Vec3 {
        let k = cum.partition_point(|&c| c < s).clamp(1, n);
        let seg = (cum[k] - cum[k - 1]).max(1e-300);
        let f = ((s - cum[k - 1]) / seg).clamp(0.0, 1.0);
        pts[k - 1].lerp(pts[k % n], f)
    };
    (
        (0..m).map(|i| at(total * i as f64 / m as f64)).collect(),
        true,
    )
}

/// Loft through section sides (2+), in the given order: sections are
/// resampled evenly, aligned (flipped / rotated to match the previous
/// section), fitted along each section (degree 3), then interpolated
/// exactly across the sections (one CV row per section, knots at the
/// section parameters). This is the user-visible behaviour of the upstream
/// Loft for 3+ sections (kernel skinning), at sampled-section fidelity.
pub fn loft_sections(sides: &[Side]) -> SquareResult<LoftSolution> {
    if sides.len() < 2 {
        return Err("a loft needs at least 2 sections".into());
    }
    let max_len = sides.iter().map(|s| s.points.len()).max().unwrap_or(0);
    let m = max_len.clamp(9, 33);
    let mut grid_pts: Vec<Vec<Vec3>> = Vec::with_capacity(sides.len());
    let mut prev: Option<Vec<Vec3>> = None;
    for sd in sides {
        let (mut pts, closed) = resample_section(sd, m);
        if let Some(pv) = &prev {
            if closed {
                // Rotate (and optionally reverse) to match the previous section.
                let score = |cand: &[Vec3]| -> f64 {
                    cand.iter()
                        .zip(pv.iter())
                        .map(|(a, b)| a.distance(*b))
                        .sum()
                };
                let mut best = pts.clone();
                let mut best_s = score(&pts);
                let rev: Vec<Vec3> = pts.iter().rev().copied().collect();
                for base in [pts.clone(), rev] {
                    for rot in 0..base.len() {
                        let cand: Vec<Vec3> = (0..base.len())
                            .map(|i| base[(i + rot) % base.len()])
                            .collect();
                        let sc = score(&cand);
                        if sc < best_s {
                            best_s = sc;
                            best = cand;
                        }
                    }
                }
                pts = best;
            } else {
                let direct: f64 = pts[0].distance(pv[0])
                    + pts[pts.len() - 1].distance(pv[pv.len() - 1]);
                let flipped: f64 = pts[pts.len() - 1].distance(pv[0])
                    + pts[0].distance(pv[pv.len() - 1]);
                if flipped < direct {
                    pts.reverse();
                }
            }
        }
        prev = Some(pts.clone());
        grid_pts.push(pts);
    }
    let s_count = grid_pts.len();
    // Along-section fit: degree 3, nv CVs (fewest that keep the samples).
    let degree_v = 3usize.min(m - 1).max(1);
    let nv = m;
    let knots_v = uniform_clamped_knots(degree_v, nv - degree_v);
    let t_along: Vec<f64> = (0..m).map(|i| i as f64 / (m - 1) as f64).collect();
    let mut fitted: Vec<Vec<Vec3>> = Vec::with_capacity(s_count); // [section][j CV]
    for sec in &grid_pts {
        let rows = fit_rows(&[sec.clone()], &knots_v, degree_v, nv, &t_along);
        fitted.push(rows[0].clone());
    }
    // Across-section interpolation at the section parameters (cumulative
    // centroid chord length, normalised).
    let centroids: Vec<Vec3> = grid_pts
        .iter()
        .map(|sec| sec.iter().fold(Vec3::zero(), |a, p| a + *p) / sec.len() as f64)
        .collect();
    let mut uparams = vec![0.0];
    for i in 1..s_count {
        uparams.push(uparams[i - 1] + centroids[i - 1].distance(centroids[i]));
    }
    let total = *uparams.last().unwrap();
    if !(total > 0.0) {
        return Err("loft sections coincide".into());
    }
    for x in &mut uparams {
        *x /= total;
    }
    let degree_u = 3usize.min(s_count - 1).max(1);
    let nu = s_count;
    // Clamped knots with de Boor averaged interior knots (interpolation at
    // the section parameters): U[du+j] = mean(t_j..t_{j+du-1}).
    let mut knots_u: Vec<f64> = Vec::new();
    for _ in 0..=degree_u {
        knots_u.push(0.0);
    }
    let spans = nu - degree_u;
    for j in 1..spans {
        let avg: f64 = (0..degree_u).map(|k| uparams[j + k]).sum::<f64>() / degree_u as f64;
        knots_u.push(avg);
    }
    for _ in 0..=degree_u {
        knots_u.push(1.0);
    }
    // Collocation across: A (S x S) at the section parameters, all CV columns.
    let mut amat = vec![vec![0.0; nu]; nu];
    for (i, &uu) in uparams.iter().enumerate() {
        let u = uu.clamp(0.0, 1.0);
        let span = find_span(degree_u, &knots_u, nu, u);
        let b = basis_derivs(span, u, degree_u, 0, &knots_u);
        for (j, v) in b[0].iter().enumerate() {
            amat[i][span - degree_u + j] = *v;
        }
    }
    let mut cvs = vec![vec![Vec3::zero(); nv]; nu];
    for j in 0..nv {
        let mut b: Vec<Vec<f64>> = (0..nu)
            .map(|i| {
                vec![
                    fitted[i][j].x,
                    fitted[i][j].y,
                    fitted[i][j].z,
                ]
            })
            .collect();
        let mut a2 = amat.clone();
        crate::math::solve_dense_multi(&mut a2, &mut b)
            .ok_or("loft section interpolation is singular")?;
        for i in 0..nu {
            cvs[i][j] = Vec3::new(b[i][0], b[i][1], b[i][2]);
        }
    }
    // Largest deviation at the section parameters, against the resamples.
    let mut max_section_dev = 0.0f64;
    for (si, sec) in grid_pts.iter().enumerate() {
        for (j, p) in sec.iter().enumerate() {
            let t = j as f64 / (sec.len() - 1) as f64;
            let on = eval6(&cvs, &knots_u, degree_u, &knots_v, degree_v, uparams[si], t).0;
            max_section_dev = max_section_dev.max(on.distance(*p));
        }
    }
    Ok(LoftSolution {
        cvs,
        knots_u,
        knots_v,
        degree_u,
        degree_v,
        max_section_dev,
        gap: 0.0,
        angle_deg: 0.0,
        curv_rel: 0.0,
    })
}

/// Duration between the rails (Rhino BlendSrf): at each end, fit circles
/// to the neighbours' cross-sections (tangent = cross direction, curvature
/// vector `K*N`), intersect them in the end's profile plane, and sum the
/// arc lengths from the rails to the intersection. Averaged over the two
/// ends; `None` when no usable intersection exists (caller falls back to
/// the straight rail distance).
#[allow(clippy::too_many_arguments)]
fn blend_duration(
    pa: &[Vec3],
    na: &[Vec3],
    ba: &[Vec3],
    ka: &[f64],
    pb: &[Vec3],
    nb: &[Vec3],
    bb: &[Vec3],
    kb: &[f64],
) -> Option<f64> {
    let m = pa.len();
    if m < 2 || pb.len() != m {
        return None;
    }
    let mut estimates: Vec<f64> = Vec::new();
    for &(ia, ib) in &[(0usize, 0usize), (m - 1, m - 1)] {
        let (a, b) = (pa[ia], pb[ib]);
        let chord_vec = b - a;
        let chord_len = chord_vec.norm();
        if !(chord_len > 0.0) || na.is_empty() || nb.is_empty() {
            continue;
        }
        let e1 = chord_vec / chord_len;
        let ba_v = ba[ia];
        let perp = ba_v - e1 * ba_v.dot(e1);
        let pn = perp.norm();
        if pn < 1e-12 {
            continue;
        }
        let e2 = perp / pn;
        let to2 = |p: Vec3| -> [f64; 2] {
            let d = p - a;
            [d.dot(e1), d.dot(e2)]
        };
        let proj2 = |v: Vec3| -> [f64; 2] { [v.dot(e1), v.dot(e2)] };
        let a2 = [0.0, 0.0];
        let b2 = to2(b);
        let na2 = proj2(na[ia]);
        let nb2 = proj2(nb[ib]);
        let dda = [ka[ia] * na2[0], ka[ia] * na2[1]];
        let ddb = [kb[ib] * nb2[0], kb[ib] * nb2[1]];
        let ka2 = dda[0].hypot(dda[1]);
        let kb2 = ddb[0].hypot(ddb[1]);
        if ka2 < 1e-300 || kb2 < 1e-300 {
            continue;
        }
        let ca = [a2[0] + dda[0] / (ka2 * ka2), a2[1] + dda[1] / (ka2 * ka2)];
        let cb = [b2[0] + ddb[0] / (kb2 * kb2), b2[1] + ddb[1] / (kb2 * kb2)];
        let ra = 1.0 / ka2;
        let rb = 1.0 / kb2;
        let dv = [cb[0] - ca[0], cb[1] - ca[1]];
        let d = dv[0].hypot(dv[1]);
        if d < 1e-300 || d > ra + rb || d < (ra - rb).abs() {
            continue;
        }
        let along = (ra * ra - rb * rb + d * d) / (2.0 * d);
        let h = (ra * ra - along * along).max(0.0).sqrt();
        let (ux, uy) = (dv[0] / d, dv[1] / d);
        let base = [ca[0] + along * ux, ca[1] + along * uy];
        let mut best: Option<(f64, [f64; 2])> = None;
        for sgn in [1.0f64, -1.0] {
            let cand = [base[0] + sgn * h * (-uy), base[1] + sgn * h * ux];
            let cost = ((cand[0] - a2[0]).powi(2) + (cand[1] - a2[1]).powi(2)).sqrt()
                + ((cand[0] - b2[0]).powi(2) + (cand[1] - b2[1]).powi(2)).sqrt();
            if best.as_ref().is_none_or(|(bc, _)| cost < *bc) {
                best = Some((cost, cand));
            }
        }
        let (_, inter) = best.unwrap();
        let ang = |c: [f64; 2], p: [f64; 2], q: [f64; 2]| -> f64 {
            let (vx, vy) = (p[0] - c[0], p[1] - c[1]);
            let (wx, wy) = (q[0] - c[0], q[1] - c[1]);
            let lv = vx.hypot(vy).max(1e-300);
            let lw = wx.hypot(wy).max(1e-300);
            ((vx / lv) * (wx / lw) + (vy / lv) * (wy / lw)).clamp(-1.0, 1.0).acos()
        };
        estimates.push(ra * ang(ca, a2, inter) + rb * ang(cb, b2, inter));
    }
    if estimates.is_empty() {
        None
    } else {
        Some(estimates.iter().sum::<f64>() / estimates.len() as f64)
    }
}

/// Blend loft between two sides (upstream Loft's two-edge case,
/// `geom.blend_loft`): CV rows stacked across — boundary, tangent row at
/// `lam/n_deg` along the neighbour's cross direction, curvature row from
/// the neighbour's normal curvature — single span across (degree
/// `1 + ka + kb`), fitted along the edges. `cont_a`/`cont_b` are 0 (G0),
/// 1 (G1) or 2 (G2) per side (ignored without a neighbour surface).
/// The tangent length `lam` per side is `bulge * duration`, where the
/// duration is the arc length from one rail to the other along the two
/// neighbours' cross-section circles through their intersection (Rhino's
/// BlendSrf construction, whose default bulge is 1); when the circles do
/// not intersect it falls back to the straight rail distance.
pub fn blend_loft(
    a_in: &Side,
    b_in: &Side,
    cont_a: usize,
    cont_b: usize,
) -> SquareResult<LoftSolution> {
    blend_loft_bulge(a_in, b_in, cont_a, cont_b, 1.0, 1.0)
}

/// Rhino BlendSrf's curvature factor, MEASURED against
/// `Brep.CreateBlendSurface` (Curvature) on two cylinder-rail geometries at
/// two surface resolutions: the blend cross-curve's curvature at each rail
/// is exactly 0.2500x the neighbour's, at both ends, both geometries. This
/// is Rhino's algorithm constant, not true Hermite G2 (Protonurbs/STEP uses
/// factor 1.0 and reproduces true curvature continuity). Narwhal's two-edge
/// blend follows Rhino (its main reference); the four-edge Square/loop-fill
/// solvers keep the true factor.
const RHINO_G2_CURVATURE_FACTOR: f64 = 0.25;

/// `blend_loft` with per-side bulge (tangent-length) factors.
pub fn blend_loft_bulge(
    a_in: &Side,
    b_in: &Side,
    cont_a: usize,
    cont_b: usize,
    bulge_a: f64,
    bulge_b: f64,
) -> SquareResult<LoftSolution> {
    // Resample both sides to a common count by arc length, aligned.
    let m = a_in.points.len().max(b_in.points.len()).clamp(9, 97);
    let resample = |sd: &Side| -> (Vec<Vec3>, Vec<Vec3>, Vec<Vec3>, Vec<f64>) {
        let (pts, closed) = resample_section(sd, if sd.points.len() > 3 && sd.points[0].distance(*sd.points.last().unwrap()) < 1e-9 * bbox_size(std::slice::from_ref(sd)) { m } else { m });
        let _ = closed;
        let at = |t: f64| point_at(sd, t);
        let lerp_v = |v: &[Vec3], t: f64| -> Vec3 {
            if v.is_empty() {
                return Vec3::zero();
            }
            let param = &sd.param;
            let k = param.partition_point(|&x| x < t).clamp(1, param.len() - 1);
            let f = if param[k] > param[k - 1] {
                ((t - param[k - 1]) / (param[k] - param[k - 1])).clamp(0.0, 1.0)
            } else {
                0.0
            };
            v[k - 1].lerp(v[k], f)
        };
        let ts: Vec<f64> = (0..m).map(|i| i as f64 / (m - 1) as f64).collect();
        let points: Vec<Vec3> = ts.iter().map(|&t| at(t)).collect();
        let _ = pts;
        let normals: Vec<Vec3> = sd
            .normals
            .as_ref()
            .map(|v| {
                ts.iter()
                    .map(|&t| lerp_v(v, t).normalized().unwrap_or(Vec3::zero()))
                    .collect()
            })
            .unwrap_or_default();
        let cross: Vec<Vec3> = sd
            .cross
            .as_ref()
            .map(|v| {
                ts.iter()
                    .map(|&t| lerp_v(v, t).normalized().unwrap_or(Vec3::zero()))
                    .collect()
            })
            .unwrap_or_default();
        let curv: Vec<f64> = sd
            .curvature
            .as_ref()
            .map(|v| {
                ts.iter()
                    .map(|&t| {
                        let k = sd.param.partition_point(|&x| x < t).clamp(1, sd.param.len() - 1);
                        let f = if sd.param[k] > sd.param[k - 1] {
                            ((t - sd.param[k - 1]) / (sd.param[k] - sd.param[k - 1])).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        v[k - 1] + (v[k] - v[k - 1]) * f
                    })
                    .collect()
            })
            .unwrap_or_default();
        (points, normals, cross, curv)
    };
    let (mut pa, na, ba, ka_curv) = resample(a_in);
    let (mut pb, nb, bb, kb_curv) = resample(b_in);
    // Align b to a (flip when crossed ends are nearer).
    let direct = pa[0].distance(pb[0]) + pa[m - 1].distance(pb[m - 1]);
    let crossed = pa[0].distance(pb[m - 1]) + pa[m - 1].distance(pb[0]);
    let (mut nb, mut bb, mut kb_curv) = (nb, bb, kb_curv);
    if crossed < direct {
        pb.reverse();
        nb.reverse();
        bb.reverse();
        kb_curv.reverse();
    }
    let ka = if a_in.has_surface() { cont_a.min(2) } else { 0 };
    let kb = if b_in.has_surface() { cont_b.min(2) } else { 0 };
    let n_deg = 1 + ka + kb;
    // Tangent length per side: bulge * duration (Rhino's BlendSrf
    // "duration" — the arc length between the rails along the neighbours'
    // cross-section circles through their intersection; see
    // blend_duration). Falls back to the mean rail distance.
    let chord: f64 = pa
        .iter()
        .zip(&pb)
        .map(|(x, y)| x.distance(*y))
        .sum::<f64>()
        / m as f64;
    let duration = blend_duration(&pa, &na, &ba, &ka_curv, &pb, &nb, &bb, &kb_curv)
        .unwrap_or(chord)
        .max(1e-300);
    let lam_a = bulge_a * duration;
    let lam_b = bulge_b * duration;

    let side_rows = |pts: &[Vec3],
                     normals: &[Vec3],
                     cross: &[Vec3],
                     curv: &[f64],
                     k: usize,
                     lam: f64|
     -> Vec<Vec<Vec3>> {
        let mut rows: Vec<Vec<Vec3>> = vec![pts.to_vec()];
        if k == 0 {
            return rows;
        }
        let th: Vec<Vec3> = cross.to_vec();
        let p1: Vec<Vec3> = pts
            .iter()
            .zip(&th)
            .map(|(p, t)| *p + *t * (lam / n_deg as f64))
            .collect();
        rows.push(p1.clone());
        if k >= 2 {
            // S''(0) = lam^2 * (K * N) (normal part; arc-length cross curve),
            // scaled by RHINO_G2_CURVATURE_FACTOR (see below).
            let p2: Vec<Vec3> = pts
                .iter()
                .zip(&p1)
                .zip(normals)
                .zip(curv)
                .map(|(((p, p1), nn), kv)| {
                    let s2 = *nn * (kv * lam * lam * RHINO_G2_CURVATURE_FACTOR);
                    *p1 * 2.0 - *p + (s2 / (n_deg as f64 * (n_deg - 1) as f64))
                })
                .collect();
            rows.push(p2);
        }
        rows
    };
    let rows_a = side_rows(&pa, &na, &ba, &ka_curv, ka, lam_a);
    let mut rows_b = side_rows(&pb, &nb, &bb, &kb_curv, kb, lam_b);
    rows_b.reverse();
    let rows: Vec<Vec<Vec3>> = rows_a.into_iter().chain(rows_b).collect();
    debug_assert_eq!(rows.len(), n_deg + 1);

    // Fit along the edges: degree 1 when both rails are straight, else 3;
    // fewest spans whose boundary rows stay within 1e-5 of the size.
    let straight = |pts: &[Vec3]| -> bool {
        if pts.len() < 3 {
            return true;
        }
        let first = pts[0];
        let last = pts[pts.len() - 1];
        let len = first.distance(last).max(1e-300);
        pts.iter().all(|p| {
            // Distance from the chord line.
            let d = *p - first;
            let along = d.dot(last - first) / (len * len);
            (d - (last - first) * along.clamp(0.0, 1.0)).norm() < 1e-9 * len
        })
    };
    let t_along: Vec<f64> = (0..m).map(|i| i as f64 / (m - 1) as f64).collect();
    let size = bbox_size(std::slice::from_ref(a_in)).max(bbox_size(std::slice::from_ref(b_in)));
    let (degree_v, knots_v, fitted) = if straight(&pa) && straight(&pb) {
        let knots = vec![0.0, 0.0, 1.0, 1.0];
        let fitted = fit_rows(&rows, &knots, 1, 2, &t_along);
        (1usize, knots, fitted)
    } else {
        let mut chosen: Option<(Vec<f64>, Vec<Vec<Vec3>>)> = None;
        for spans in 1..=12usize {
            let nv = spans + 3;
            let knots = uniform_clamped_knots(3, spans);
            let f = fit_rows(&rows, &knots, 3, nv, &t_along);
            // Boundary-row deviation (rows 0 and last).
            let mut worst = 0.0f64;
            for (ri, row) in [&rows[0], &rows[rows.len() - 1]].iter().enumerate() {
                let fr = if ri == 0 { &f[0] } else { &f[f.len() - 1] };
                for (j, p) in row.iter().enumerate() {
                    // Evaluate the fitted row curve at t_along[j].
                    let span = find_span(3, &knots, nv, t_along[j]);
                    let b = basis_derivs(span, t_along[j], 3, 0, &knots);
                    let mut on = Vec3::zero();
                    for (jj, v) in b[0].iter().enumerate() {
                        on += fr[span - 3 + jj] * *v;
                    }
                    worst = worst.max(on.distance(*p));
                }
            }
            chosen = Some((knots, f));
            if worst <= 1e-5 * size {
                break;
            }
        }
        let (knots, f) = chosen.unwrap();
        (3usize, knots, f)
    };
    let nv = fitted[0].len();
    let cvs: Vec<Vec<Vec3>> = fitted.clone();
    let knots_u: Vec<f64> = {
        let mut k = vec![0.0; n_deg + 1];
        k.extend(vec![1.0; n_deg + 1]);
        k
    };
    // Achieved fits at the rails (boundary gap / angle / curvature).
    let mut gap = 0.0f64;
    let mut angle_deg = 0.0f64;
    let mut curv_rel = 0.0f64;
    let eval_at = |u: f64, v: f64| eval6(&cvs, &knots_u, n_deg, &knots_v, degree_v, u, v);
    for (side_pts, normals, cross, curv, k, reverse_u) in [
        (&pa, &na, &ba, &ka_curv, ka, false),
        (&pb, &nb, &bb, &kb_curv, kb, true),
    ] {
        for j in 0..m {
            let v = t_along[j];
            let u = if reverse_u { 1.0 } else { 0.0 };
            let (s, su, sv, suu, suv, svv) = eval_at(u, v);
            gap = gap.max(s.distance(side_pts[j]));
            if k >= 1 && !normals.is_empty() {
                if let Some(nrm) = su.cross(sv).normalized() {
                    angle_deg = angle_deg.max(
                        nrm.dot(normals[j])
                            .abs()
                            .clamp(0.0, 1.0)
                            .acos()
                            .to_degrees(),
                    );
                    if k >= 2 {
                        let bdir = cross[j];
                        let ac = lstsq2_local(&[su], &[sv], &[bdir])[0];
                        let (aa, cc) = (ac[0], ac[1]);
                        let sw = su * aa + sv * cc;
                        let q = sw.norm_sq().max(1e-300);
                        let sww = suu * (aa * aa) + suv * (2.0 * aa * cc) + svv * (cc * cc);
                        let kp = nrm.dot(sww) / q * nrm.dot(normals[j]).signum();
                        let refer = curv.iter().fold(0.0f64, |x, c| x.max(c.abs())).max(1e-300);
                        curv_rel = curv_rel.max((kp - curv[j]).abs() / refer);
                    }
                }
            }
        }
    }
    // Silence unused warnings for the aligned clones.
    let _ = (&mut pa, &mut pb, &mut nb, &mut bb, &mut kb_curv);
    Ok(LoftSolution {
        cvs,
        knots_u,
        knots_v,
        degree_u: n_deg,
        degree_v,
        max_section_dev: gap,
        gap,
        angle_deg,
        curv_rel,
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

    fn square_sides(with_surface: bool) -> Vec<Side> {
        let c = [
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [10.0, 10.0, 0.0],
            [0.0, 10.0, 0.0],
        ];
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

    fn eval_pt(sol: &SquareSolution, u: f64, v: f64) -> Vec3 {
        eval6(
            &sol.cvs,
            &sol.knots_u,
            sol.degree.0,
            &sol.knots_v,
            sol.degree.1,
            u,
            v,
        )
        .0
    }

    #[test]
    fn square_g0_is_the_plane() {
        let sides = square_sides(false);
        let sol = square_surface(&sides, &[SquareCont::G0; 4], &SquareOptions::default()).unwrap();
        for (si, f) in sol.fits.iter().enumerate() {
            assert!(f.gap < 1e-6, "side {si} gap {}", f.gap);
        }
        let mid = eval_pt(&sol, 0.5, 0.5);
        assert!(mid.z.abs() < 1e-6, "centre {mid:?}");
        assert_eq!(sol.folds, 0);
    }

    #[test]
    fn square_g1_coplanar_neighbours() {
        let sides = square_sides(true);
        let sol = square_surface(&sides, &[SquareCont::G1; 4], &SquareOptions::default()).unwrap();
        for (si, f) in sol.fits.iter().enumerate() {
            assert!(f.gap < 1e-4, "side {si} gap {}", f.gap);
            assert!(f.angle_deg < 0.1, "side {si} angle {}", f.angle_deg);
        }
    }

    /// Paraboloid neighbours (see loopfill tests): a degree-2 polynomial the
    /// net can follow to G2.
    fn paraboloid_sides() -> Vec<Side> {
        let surf = |x: f64, y: f64| Vec3::new(x, y, (x * x + y * y) / 20.0);
        let su = |x: f64, y: f64| Vec3::new(1.0, 0.0, x / 10.0);
        let sv = |x: f64, y: f64| Vec3::new(0.0, 1.0, y / 10.0);
        let triples: [([f64; 2], [f64; 2], [f64; 2]); 4] = [
            ([0.0, 0.0], [10.0, 0.0], [0.0, 1.0]),
            ([10.0, 0.0], [10.0, 10.0], [-1.0, 0.0]),
            ([10.0, 10.0], [0.0, 10.0], [0.0, -1.0]),
            ([0.0, 10.0], [0.0, 0.0], [1.0, 0.0]),
        ];
        triples
            .iter()
            .map(|(a, b, d)| {
                let n = 17;
                let mut pts = Vec::new();
                let mut normals = Vec::new();
                let mut cross = Vec::new();
                let mut curv = Vec::new();
                for i in 0..n {
                    let t = i as f64 / (n - 1) as f64;
                    let (x, y) = (a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t);
                    pts.push(surf(x, y));
                    let nn = su(x, y).cross(sv(x, y)).normalized().unwrap();
                    normals.push(nn);
                    let bdir = (su(x, y) * d[0] + sv(x, y) * d[1]).normalized().unwrap();
                    cross.push(bdir);
                    let (e, f, g) = (
                        su(x, y).dot(su(x, y)),
                        su(x, y).dot(sv(x, y)),
                        sv(x, y).dot(sv(x, y)),
                    );
                    let (pp, qq) = (bdir.dot(su(x, y)), bdir.dot(sv(x, y)));
                    let det = e * g - f * f;
                    let (ca, cb) = ((pp * g - qq * f) / det, (qq * e - pp * f) / det);
                    curv.push(0.1 * nn.z * (ca * ca + cb * cb));
                }
                Side::surface(pts, normals, cross, curv).unwrap()
            })
            .collect()
    }

    #[test]
    fn square_g2_holds_to_a_paraboloid_neighbour() {
        let sides = paraboloid_sides();
        let sol = square_surface(&sides, &[SquareCont::G2; 4], &SquareOptions::default()).unwrap();
        for (si, f) in sol.fits.iter().enumerate() {
            assert!(f.gap < 1e-3, "side {si} gap {}", f.gap);
            assert!(f.angle_deg < 0.1, "side {si} angle {}", f.angle_deg);
            assert!(f.curv_rel < 0.1, "side {si} curv_rel {}", f.curv_rel);
        }
        let mid = eval_pt(&sol, 0.5, 0.5);
        let expect = (mid.x * mid.x + mid.y * mid.y) / 20.0;
        assert!((mid.z - expect).abs() < 0.05, "mid {mid:?}");
    }

    #[test]
    fn square_shuffled_picks_order() {
        let mut sides = square_sides(false);
        sides = vec![
            sides.remove(2),
            sides.remove(0),
            sides.remove(1),
            sides.remove(0),
        ];
        let sol = square_surface(&sides, &[SquareCont::G0; 4], &SquareOptions::default()).unwrap();
        for f in &sol.fits {
            assert!(f.gap < 1e-4, "gap {}", f.gap);
        }
    }

    #[test]
    fn square_three_sided_collapses_a_corner() {
        let tri = [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 10.0, 0.0]];
        let sides: Vec<Side> = (0..3)
            .map(|i| Side::curve(line(tri[i], tri[(i + 1) % 3], 17)).unwrap())
            .collect();
        let sol = square_surface(&sides, &[SquareCont::G0; 3], &SquareOptions::default()).unwrap();
        // The collapsed side's two corners are the same apex point.
        let bl = eval_pt(&sol, 0.0, 0.0);
        let tl = eval_pt(&sol, 0.0, 1.0);
        assert!(bl.distance(tl) < 1e-6, "collapsed corners {bl:?} {tl:?}");
    }

    #[test]
    fn loft_through_three_sections_passes_through_them() {
        // Three half-circle sections (radius 5) at x = 0, 5, 10.
        let sides: Vec<Side> = [0.0, 5.0, 10.0]
            .iter()
            .map(|&x| {
                let pts: Vec<Vec3> = (0..17)
                    .map(|i| {
                        let t = i as f64 / 16.0 * std::f64::consts::PI;
                        Vec3::new(x, 5.0 * t.cos(), 5.0 * t.sin())
                    })
                    .collect();
                Side::curve(pts).unwrap()
            })
            .collect();
        let sol = loft_sections(&sides).unwrap();
        let flat: Vec<[f64; 2]> = vec![];
        let _ = flat;
        // At the middle section's parameter the surface is on its points.
        let mid = eval6(
            &sol.cvs,
            &sol.knots_u,
            sol.degree_u,
            &sol.knots_v,
            sol.degree_v,
            0.5,
            0.5,
        )
        .0;
        assert!((mid.x - 5.0).abs() < 0.05, "mid {mid:?}");
        assert!((mid.y * mid.y + mid.z * mid.z - 25.0).abs() < 0.5, "mid {mid:?}");
        // Every section's midpoint is on the loft.
        for (si, &x) in [0.0f64, 5.0, 10.0].iter().enumerate() {
            let u = si as f64 / 2.0;
            let p = eval6(
                &sol.cvs,
                &sol.knots_u,
                sol.degree_u,
                &sol.knots_v,
                sol.degree_v,
                u,
                0.5,
            )
            .0;
            assert!((p.x - x).abs() < 0.05, "section {si}: {p:?}");
        }
    }

    /// A rail on a cylinder (axis X): points, outward normals, the
    /// circumferential direction toward `toward`, and K = -1/R.
    fn cylinder_rail(
        center_yz: [f64; 2],
        r: f64,
        ang_deg: f64,
        toward: Vec3,
        x0: f64,
        x1: f64,
    ) -> Side {
        let a = ang_deg.to_radians();
        let radial = Vec3::new(0.0, a.cos(), a.sin());
        let circ = Vec3::new(0.0, -a.sin(), a.cos());
        let bdir = if circ.dot(toward) < 0.0 { -circ } else { circ };
        let n = 17;
        let mk = |i: usize| {
            let x = x0 + (x1 - x0) * i as f64 / (n - 1) as f64;
            Vec3::new(x, center_yz[0] + r * a.cos(), center_yz[1] + r * a.sin())
        };
        Side::surface(
            (0..n).map(mk).collect(),
            vec![radial; n],
            vec![bdir; n],
            vec![-1.0 / r; n],
        )
        .unwrap()
    }

    #[test]
    fn blend_loft_g0_g1_g2_between_cylinder_rails() {
        let a = cylinder_rail([0.0, 0.0], 20.0, 80.0, Vec3::new(0.0, 1.0, -1.0), -10.0, 10.0);
        let b = cylinder_rail([5.0, 2.0], 10.0, -40.0, Vec3::new(0.0, -1.0, 1.0), -10.0, 10.0);
        let g0 = blend_loft(&a, &b, 0, 0).unwrap();
        assert_eq!(g0.degree_u, 1);
        assert!(g0.gap < 1e-6, "G0 gap {}", g0.gap);
        let g1 = blend_loft(&a, &b, 1, 1).unwrap();
        assert_eq!(g1.degree_u, 3);
        assert!(g1.gap < 1e-6, "G1 gap {}", g1.gap);
        assert!(g1.angle_deg < 0.05, "G1 angle {}", g1.angle_deg);
        let g2 = blend_loft(&a, &b, 2, 2).unwrap();
        assert_eq!(g2.degree_u, 5);
        assert!(g2.gap < 1e-6, "G2 gap {}", g2.gap);
        assert!(g2.angle_deg < 0.05, "G2 angle {}", g2.angle_deg);
        // Rhino factor: cross-curve curvature is 0.25x the neighbour's, i.e.
        // a 0.75 relative mismatch measured against the neighbour itself.
        assert!(
            (g2.curv_rel - 0.75).abs() < 0.05,
            "G2 curv_rel {} (Rhino 0.25 factor)",
            g2.curv_rel
        );
        // Per-edge settings: G2 on A, G0 on B (degree across = 1 + 2 + 0).
        let mixed = blend_loft(&a, &b, 2, 0).unwrap();
        assert_eq!(mixed.degree_u, 3);
        assert!(mixed.gap < 1e-6, "mixed gap {}", mixed.gap);
        assert!(mixed.angle_deg < 0.05, "mixed angle {}", mixed.angle_deg);
        assert!(
            (mixed.curv_rel - 0.75).abs() < 0.05,
            "mixed curv_rel {} (Rhino 0.25 factor)",
            mixed.curv_rel
        );
    }

    /// Harness for tuning against reference blends (STEP files from
    /// NURBS Proto's Loft): reads NW_BLEND_JSON {sides:[{points,normals,
    /// cross,curv} x2], cont_a, cont_b}, runs blend_loft, writes
    /// NW_BLEND_OUT {cvs,knots_u,knots_v,degree_u,degree_v,gap,angle_deg,
    /// curv_rel}. Skipped unless NW_BLEND_JSON is set.
    #[test]
    fn blend_loft_harness() {
        let Ok(path) = std::env::var("NW_BLEND_JSON") else {
            return;
        };
        let text = std::fs::read_to_string(&path).expect("read NW_BLEND_JSON");
        let v: serde_json::Value = serde_json::from_str(&text).expect("parse NW_BLEND_JSON");
        let side = |s: &serde_json::Value| -> Side {
            let get = |k: &str| -> Vec<Vec3> {
                s[k].as_array()
                    .unwrap()
                    .iter()
                    .map(|p| {
                        let a = p.as_array().unwrap();
                        Vec3::new(a[0].as_f64().unwrap(), a[1].as_f64().unwrap(), a[2].as_f64().unwrap())
                    })
                    .collect()
            };
            let curv: Vec<f64> = s["curv"]
                .as_array()
                .unwrap()
                .iter()
                .map(|x| x.as_f64().unwrap())
                .collect();
            Side::surface(get("points"), get("normals"), get("cross"), curv).unwrap()
        };
        let a = side(&v["sides"][0]);
        let b = side(&v["sides"][1]);
        let sol = blend_loft(
            &a,
            &b,
            v["cont_a"].as_u64().unwrap() as usize,
            v["cont_b"].as_u64().unwrap() as usize,
        )
        .expect("blend_loft");
        let out = serde_json::json!({
            "cvs": sol
                .cvs
                .iter()
                .map(|row| row.iter().map(|p| [p.x, p.y, p.z]).collect::<Vec<_>>())
                .collect::<Vec<_>>(),
            "knots_u": sol.knots_u,
            "knots_v": sol.knots_v,
            "degree_u": sol.degree_u,
            "degree_v": sol.degree_v,
            "gap": sol.gap,
            "angle_deg": sol.angle_deg,
            "curv_rel": sol.curv_rel,
        });
        let out_path = std::env::var("NW_BLEND_OUT").expect("NW_BLEND_OUT");
        std::fs::write(&out_path, serde_json::to_string(&out).unwrap()).expect("write NW_BLEND_OUT");
    }

    #[test]
    fn square_free_side_carries_no_condition() {
        let sides = square_sides(true);
        let conts = [
            SquareCont::G2,
            SquareCont::G2,
            SquareCont::Free,
            SquareCont::G2,
        ];
        let sol = square_surface(&sides, &conts, &SquareOptions::default()).unwrap();
        // Top is free: its fit entry stays zeroed (skipped by measure).
        let top = sol.fits[2];
        assert_eq!(top.gap, 0.0);
        assert_eq!(top.angle_deg, 0.0);
    }
}
