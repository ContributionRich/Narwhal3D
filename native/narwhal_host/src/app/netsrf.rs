// SPDX-License-Identifier: GPL-3.0-or-later
//! NetworkSrf (#1419): one exact NURBS surface through a network of curves running in two
//! directions, run by the host (`shape_cmds`) with the OCCT face build on an exact worker.
//!
//! The curves are sorted automatically: every curve of one direction must cross every
//! curve of the other direction, and none of its own, within the document tolerance.
//! The surface is the Gordon boolean sum
//!
//! ```text
//! S(u, v) = sum_i U_i(u) L_i(v) + sum_j V_j(v) M_j(u) - sum_ij Q_ij L_i(v) M_j(u)
//! ```
//!
//! where `U_i` are the curves of the first direction (at `v = v_i`), `V_j` those of the
//! second (at `u = u_j`), `Q_ij` their crossings and `L_i`, `M_j` interpolating B-spline
//! bases on the crossing parameters (DERIVED: `S(u, v_k) = U_k(u)` because
//! `V_j(v_k) = Q_kj`, and likewise `S(u_k, v) = V_k(v)`). Every term is converted into one
//! common B-spline space exactly (degree elevation / knot insertion by collocation at the
//! target space's Greville points -- the term already lies in that space). The result is
//! ONE non-rational NURBS face built by the `brep_data` recipe: never facets.
//!
//! OURS (flagged) V1 limits, refused by name and nothing changed: at least 2 curves in
//! each direction; non-rational, open, clamped, unkinked curves (a full-multiplicity
//! interior knot, i.e. a polyline corner, is refused); each curve ends on the outer
//! curves of the other direction; crossings at consistent parameters (an exact affine
//! reparameterization to `[0, 1]` is applied, anything else would be approximate). Edge
//! matching is Position only; NoAutoSort, Loose / Tangency / Curvature and the tolerance
//! options say "not implemented yet".
use super::{App, Changed};
use crate::document::{Geometry, NurbsCurve};
use crate::tess::P3;
use serde_json::{json, Value};

fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: P3, b: P3) -> P3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn mul(a: P3, s: f64) -> P3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn dist(a: P3, b: P3) -> f64 {
    dot(sub(a, b), sub(a, b)).sqrt()
}

/// A B-spline space on `[0, 1]`: degree and the full clamped knot vector.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Space {
    pub p: usize,
    pub k: Vec<f64>,
}

impl Space {
    fn n(&self) -> usize {
        self.k.len() - self.p - 1
    }

    fn span(&self, t: f64) -> usize {
        let n = self.n();
        if t >= self.k[n] {
            return n - 1;
        }
        let mut i = self.p;
        while i + 1 < n && self.k[i + 1] <= t {
            i += 1;
        }
        i
    }

    /// The `p + 1` basis functions non-zero at `t` and the first one's index.
    fn basis(&self, t: f64) -> (usize, Vec<f64>) {
        let (p, k) = (self.p, &self.k);
        let i = self.span(t);
        let mut n = vec![0.0; p + 1];
        let (mut left, mut right) = (vec![0.0; p + 1], vec![0.0; p + 1]);
        n[0] = 1.0;
        for j in 1..=p {
            left[j] = t - k[i + 1 - j];
            right[j] = k[i + j] - t;
            let mut saved = 0.0;
            for r in 0..j {
                let tmp = n[r] / (right[r + 1] + left[j - r]);
                n[r] = saved + right[r + 1] * tmp;
                saved = left[j - r] * tmp;
            }
            n[j] = saved;
        }
        (i - p, n)
    }

    fn eval(&self, c: &[P3], t: f64) -> P3 {
        let (s, n) = self.basis(t);
        n.iter()
            .enumerate()
            .fold([0.0; 3], |acc, (r, b)| add(acc, mul(c[s + r], *b)))
    }

    /// Distinct interior knots with their multiplicities.
    fn interior(&self) -> Vec<(f64, usize)> {
        let mut out: Vec<(f64, usize)> = Vec::new();
        for &x in &self.k[self.p + 1..self.n()] {
            match out.last_mut() {
                Some((y, m)) if (x - *y).abs() <= 1e-12 => *m += 1,
                _ => out.push((x, 1)),
            }
        }
        out
    }

    fn greville(&self) -> Vec<f64> {
        (0..self.n())
            .map(|i| self.k[i + 1..=i + self.p].iter().sum::<f64>() / self.p.max(1) as f64)
            .collect()
    }

    /// The smallest space containing every one of `spaces` (elevated to the highest degree).
    fn union(spaces: &[&Space]) -> Space {
        let q = spaces.iter().map(|s| s.p).max().unwrap_or(1);
        let mut knots: Vec<(f64, usize)> = Vec::new();
        for s in spaces {
            for (x, m) in s.interior() {
                let m = m + q - s.p;
                match knots.iter_mut().find(|(y, _)| (x - *y).abs() <= 1e-12) {
                    Some((_, n)) => *n = (*n).max(m),
                    None => knots.push((x, m)),
                }
            }
        }
        knots.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut k = vec![0.0; q + 1];
        for (x, m) in knots {
            k.extend(std::iter::repeat_n(x, m));
        }
        k.extend(std::iter::repeat_n(1.0, q + 1));
        Space { p: q, k }
    }

    /// The interpolating space on the parameters `ts` (`ts[0] = 0`, last `1`): degree
    /// `min(3, count - 1)`, interior knots by averaging.
    fn interpolating(ts: &[f64]) -> Space {
        let m = ts.len();
        let p = (m - 1).min(3);
        let mut k = vec![0.0; p + 1];
        for j in 1..m - p {
            k.push(ts[j..j + p].iter().sum::<f64>() / p as f64);
        }
        k.extend(std::iter::repeat_n(1.0, p + 1));
        Space { p, k }
    }

    /// The coefficients in this space of the function taking `values[r]` at `ts[r]`
    /// (`ts.len() == self.n()`).
    fn fit(&self, ts: &[f64], values: &[P3]) -> Result<Vec<P3>, String> {
        let n = self.n();
        let mut a = vec![vec![0.0; n]; n];
        for (r, t) in ts.iter().enumerate() {
            let (s, b) = self.basis(*t);
            for (c, x) in b.iter().enumerate() {
                a[r][s + c] = *x;
            }
        }
        solve(a, values.to_vec())
    }

    /// `c` (coefficients in `from`) in this space, which contains `from`.
    fn convert(&self, from: &Space, c: &[P3]) -> Result<Vec<P3>, String> {
        if self == from {
            return Ok(c.to_vec());
        }
        let g = self.greville();
        let v: Vec<P3> = g.iter().map(|t| from.eval(c, *t)).collect();
        self.fit(&g, &v)
    }
}

/// Gaussian elimination with partial pivoting, three right-hand sides.
fn solve(mut a: Vec<Vec<f64>>, mut b: Vec<P3>) -> Result<Vec<P3>, String> {
    let n = a.len();
    for c in 0..n {
        let piv = (c..n)
            .max_by(|&i, &j| a[i][c].abs().total_cmp(&a[j][c].abs()))
            .unwrap();
        if a[piv][c].abs() <= 1e-14 {
            return Err("the curve parameters give a singular interpolation".into());
        }
        a.swap(c, piv);
        b.swap(c, piv);
        for r in c + 1..n {
            let f = a[r][c] / a[c][c];
            if f == 0.0 {
                continue;
            }
            let (top, rest) = a.split_at_mut(r);
            for (x, y) in rest[0][c..n].iter_mut().zip(&top[c][c..n]) {
                *x -= f * y;
            }
            b[r] = sub(b[r], mul(b[c], f));
        }
    }
    let mut x = vec![[0.0; 3]; n];
    for r in (0..n).rev() {
        let mut s = b[r];
        for k in r + 1..n {
            s = sub(s, mul(x[k], a[r][k]));
        }
        x[r] = mul(s, 1.0 / a[r][r]);
    }
    Ok(x)
}

/// A non-rational B-spline curve on `[0, 1]`.
#[derive(Clone, Debug)]
pub(super) struct Bs {
    pub s: Space,
    pub c: Vec<P3>,
}

impl Bs {
    pub fn at(&self, t: f64) -> P3 {
        self.s.eval(&self.c, t)
    }

    fn deriv(&self) -> Bs {
        let p = self.s.p;
        if p == 0 || self.c.len() < 2 {
            return Bs {
                s: Space {
                    p: 0,
                    k: vec![0.0, 1.0],
                },
                c: vec![[0.0; 3]],
            };
        }
        let k = &self.s.k;
        let c = (0..self.c.len() - 1)
            .map(|i| {
                let d = k[i + p + 1] - k[i + 1];
                if d <= 0.0 {
                    [0.0; 3]
                } else {
                    mul(sub(self.c[i + 1], self.c[i]), p as f64 / d)
                }
            })
            .collect();
        Bs {
            s: Space {
                p: p - 1,
                k: k[1..k.len() - 1].to_vec(),
            },
            c,
        }
    }

    fn reversed(&self) -> Bs {
        let k: Vec<f64> = self.s.k.iter().rev().map(|x| 1.0 - x).collect();
        Bs {
            s: Space { p: self.s.p, k },
            c: self.c.iter().rev().copied().collect(),
        }
    }

    fn size(&self) -> f64 {
        self.c
            .iter()
            .map(|p| dist(*p, self.c[0]))
            .fold(1.0, f64::max)
    }
}

/// A document curve as a [`Bs`] on `[0, 1]`; refused by name.
pub(super) fn bs_of(name: &str, c: &NurbsCurve) -> Result<Bs, String> {
    let p = c.order - 1;
    let n = c.cvs.len() / 4;
    let w: Vec<f64> = c.cvs.chunks(4).map(|q| q[3]).collect();
    if c.rational && w.iter().any(|x| (x - w[0]).abs() > 1e-12 * w[0].abs()) {
        return Err(format!(
            "{name}: rational curves (arcs, circles) are not implemented yet"
        ));
    }
    let mut k = Vec::with_capacity(c.knots.len() + 2);
    k.push(c.knots[0]);
    k.extend_from_slice(&c.knots);
    k.push(c.knots[c.knots.len() - 1]);
    let (a, b) = (k[0], k[k.len() - 1]);
    let clamped = (0..=p).all(|i| k[i] == a && k[k.len() - 1 - i] == b);
    if !clamped || b <= a {
        return Err(format!(
            "{name}: unclamped (periodic) curves are not implemented yet"
        ));
    }
    let k: Vec<f64> = k.iter().map(|x| (x - a) / (b - a)).collect();
    let c: Vec<P3> = c
        .cvs
        .chunks(4)
        .map(|q| [q[0] / q[3], q[1] / q[3], q[2] / q[3]])
        .collect();
    let s = Space { p, k };
    if s.n() != n {
        return Err(format!("{name}: the curve's knots do not match its points"));
    }
    if s.interior().iter().any(|(_, m)| *m >= p) {
        return Err(format!(
            "{name}: kinked curves (polyline corners) are not implemented yet"
        ));
    }
    let bs = Bs { s, c };
    if dist(bs.at(0.0), bs.at(1.0)) <= 1e-9 * bs.size() {
        return Err(format!("{name}: closed curves are not implemented yet"));
    }
    Ok(bs)
}

/// The closest pair of points of `a` and `b`: `(s, t, distance)`.
fn meet(a: &Bs, b: &Bs) -> (f64, f64, f64) {
    let samples = |c: &Bs| 16 * c.c.len().max(4);
    let (na, nb) = (samples(a), samples(b));
    let pa: Vec<P3> = (0..=na).map(|i| a.at(i as f64 / na as f64)).collect();
    let pb: Vec<P3> = (0..=nb).map(|i| b.at(i as f64 / nb as f64)).collect();
    let (mut s, mut t, mut best) = (0.0, 0.0, f64::INFINITY);
    for (i, p) in pa.iter().enumerate() {
        for (j, q) in pb.iter().enumerate() {
            let d = dist(*p, *q);
            if d < best {
                (s, t, best) = (i as f64 / na as f64, j as f64 / nb as f64, d);
            }
        }
    }
    let (da, db) = (a.deriv(), b.deriv());
    for _ in 0..50 {
        let r = sub(a.at(s), b.at(t));
        let (x, y) = (da.at(s), mul(db.at(t), -1.0));
        // Gauss-Newton on r(s, t) = a(s) - b(t).
        let (xx, xy, yy) = (dot(x, x), dot(x, y), dot(y, y));
        let det = xx * yy - xy * xy;
        if det.abs() <= 1e-30 {
            break;
        }
        let (gx, gy) = (dot(x, r), dot(y, r));
        let ds = -(yy * gx - xy * gy) / det;
        let dt = -(xx * gy - xy * gx) / det;
        let (ns, nt) = ((s + ds).clamp(0.0, 1.0), (t + dt).clamp(0.0, 1.0));
        let done = (ns - s).abs() < 1e-16 && (nt - t).abs() < 1e-16;
        (s, t) = (ns, nt);
        if done {
            break;
        }
    }
    (s, t, dist(a.at(s), b.at(t)))
}

/// The surface: the spaces in `u` and `v` and the control net `[u][v]`.
#[derive(Clone, Debug)]
pub(super) struct Surface {
    pub su: Space,
    pub sv: Space,
    pub net: Vec<Vec<P3>>,
}

impl Surface {
    pub fn at(&self, u: f64, v: f64) -> P3 {
        let col: Vec<P3> = self.net.iter().map(|row| self.sv.eval(row, v)).collect();
        self.su.eval(&col, u)
    }

    fn to(&self, su: &Space, sv: &Space) -> Result<Vec<Vec<P3>>, String> {
        let rows: Vec<Vec<P3>> = self
            .net
            .iter()
            .map(|r| sv.convert(&self.sv, r))
            .collect::<Result<_, _>>()?;
        let nv = sv.n();
        let mut out = vec![vec![[0.0; 3]; nv]; su.n()];
        for b in 0..nv {
            let col: Vec<P3> = rows.iter().map(|r| r[b]).collect();
            for (a, p) in su.convert(&self.su, &col)?.into_iter().enumerate() {
                out[a][b] = p;
            }
        }
        Ok(out)
    }
}

/// The Gordon surface of compatible-parameter curves: `us[i]` at `v = vi[i]`, `vs[j]` at
/// `u = uj[j]`, crossings `q[i][j]`.
pub(super) fn gordon(
    us: &[Bs],
    vs: &[Bs],
    uj: &[f64],
    vi: &[f64],
    q: &[Vec<P3>],
) -> Result<Surface, String> {
    let ku = Space::union(&us.iter().map(|c| &c.s).collect::<Vec<_>>());
    let kv = Space::union(&vs.iter().map(|c| &c.s).collect::<Vec<_>>());
    let ucv: Vec<Vec<P3>> = us
        .iter()
        .map(|c| ku.convert(&c.s, &c.c))
        .collect::<Result<_, _>>()?;
    let vcv: Vec<Vec<P3>> = vs
        .iter()
        .map(|c| kv.convert(&c.s, &c.c))
        .collect::<Result<_, _>>()?;
    let l = Space::interpolating(vi);
    let m = Space::interpolating(uj);
    // Skin of the u-curves along v: (ku x l).
    let mut su = vec![Vec::new(); ku.n()];
    for (a, row) in su.iter_mut().enumerate() {
        *row = l.fit(vi, &ucv.iter().map(|c| c[a]).collect::<Vec<_>>())?;
    }
    // Skin of the v-curves along u: (m x kv).
    let mut sv = vec![vec![[0.0; 3]; kv.n()]; m.n()];
    for b in 0..kv.n() {
        let col = m.fit(uj, &vcv.iter().map(|c| c[b]).collect::<Vec<_>>())?;
        for (a, p) in col.into_iter().enumerate() {
            sv[a][b] = p;
        }
    }
    // The tensor grid of the crossings: (m x l).
    let qv: Vec<Vec<P3>> = (0..uj.len())
        .map(|j| l.fit(vi, &q.iter().map(|r| r[j]).collect::<Vec<_>>()))
        .collect::<Result<_, _>>()?;
    let mut t = vec![vec![[0.0; 3]; l.n()]; m.n()];
    for b in 0..l.n() {
        let col = m.fit(uj, &qv.iter().map(|r| r[b]).collect::<Vec<_>>())?;
        for (a, p) in col.into_iter().enumerate() {
            t[a][b] = p;
        }
    }
    let fu = Space::union(&[&ku, &m]);
    let fv = Space::union(&[&l, &kv]);
    let su = Surface {
        su: ku,
        sv: l.clone(),
        net: su,
    }
    .to(&fu, &fv)?;
    let sv = Surface {
        su: m.clone(),
        sv: kv,
        net: sv,
    }
    .to(&fu, &fv)?;
    let t = Surface {
        su: m,
        sv: l,
        net: t,
    }
    .to(&fu, &fv)?;
    let net = (0..fu.n())
        .map(|a| {
            (0..fv.n())
                .map(|b| sub(add(su[a][b], sv[a][b]), t[a][b]))
                .collect()
        })
        .collect();
    Ok(Surface {
        su: fu,
        sv: fv,
        net,
    })
}

/// The built network: the surface, its curve counts and the largest distance from any
/// input curve to it (measured at 50 samples per curve).
#[derive(Debug)]
pub(super) struct Network {
    pub surface: Surface,
    pub counts: (usize, usize),
    pub deviation: f64,
}

/// Sorts `curves` into the two directions, orders and orients them, and builds the
/// Gordon surface; `tol` is the crossing tolerance. Refused by name.
pub(super) fn network(curves: &[(String, Bs)], tol: f64) -> Result<Network, String> {
    let n = curves.len();
    if n < 4 {
        return Err("select at least 2 curves in each direction".into());
    }
    let mut cross = vec![vec![None; n]; n];
    for i in 0..n {
        for j in i + 1..n {
            let (s, t, d) = meet(&curves[i].1, &curves[j].1);
            if d <= tol {
                cross[i][j] = Some((s, t));
                cross[j][i] = Some((t, s));
            }
        }
    }
    // Two-colour the crossing graph from the first curve.
    let mut side = vec![None; n];
    side[0] = Some(0usize);
    let mut todo = vec![0];
    while let Some(i) = todo.pop() {
        for j in 0..n {
            if cross[i][j].is_some() {
                match side[j] {
                    None => {
                        side[j] = Some(1 - side[i].unwrap());
                        todo.push(j);
                    }
                    Some(s) if s == side[i].unwrap() => {
                        return Err(format!(
                            "{} and {} cross, but so do curves of the other direction with \
                             both -- every curve must cross only the curves of the other \
                             direction",
                            curves[i].0, curves[j].0
                        ))
                    }
                    _ => {}
                }
            }
        }
    }
    if let Some(k) = side.iter().position(Option::is_none) {
        return Err(format!(
            "{} crosses no curve of the network (within the tolerance {})",
            curves[k].0,
            narwhal_pure_core::coords_message::py_format_g(tol)
        ));
    }
    let a: Vec<usize> = (0..n).filter(|&i| side[i] == Some(0)).collect();
    let b: Vec<usize> = (0..n).filter(|&i| side[i] == Some(1)).collect();
    if a.len() < 2 || b.len() < 2 {
        return Err("select at least 2 curves in each direction".into());
    }
    for &i in &a {
        for &j in &b {
            if cross[i][j].is_none() {
                return Err(format!(
                    "{} does not cross {} (within the tolerance {}) -- every curve must \
                     cross every curve of the other direction",
                    curves[i].0,
                    curves[j].0,
                    narwhal_pure_core::coords_message::py_format_g(tol)
                ));
            }
        }
    }
    // Order the first direction along b[0], then the second along the first of those.
    let mut a = a;
    a.sort_by(|&x, &y| {
        cross[b[0]][x]
            .unwrap()
            .0
            .total_cmp(&cross[b[0]][y].unwrap().0)
    });
    let mut b = b;
    b.sort_by(|&x, &y| {
        cross[a[0]][x]
            .unwrap()
            .0
            .total_cmp(&cross[a[0]][y].unwrap().0)
    });
    // Orient each curve from the first crossing curve to the last; s[i][j] = the
    // parameter of a[i] at b[j], t[i][j] that of b[j] at a[i].
    let orient = |me: usize, others: &[usize]| -> (Bs, Vec<f64>) {
        let c = &curves[me].1;
        let ps: Vec<f64> = others.iter().map(|&o| cross[me][o].unwrap().0).collect();
        if ps[0] > ps[ps.len() - 1] {
            (c.reversed(), ps.iter().map(|x| 1.0 - x).collect())
        } else {
            (c.clone(), ps)
        }
    };
    let (us, s): (Vec<Bs>, Vec<Vec<f64>>) = a.iter().map(|&i| orient(i, &b)).unzip();
    let (vs, t): (Vec<Bs>, Vec<Vec<f64>>) = b.iter().map(|&j| orient(j, &a)).unzip();
    let ends = "the curves must end on the outer curves of the other direction -- curves \
                extending past them are not implemented yet";
    for (c, ps) in us.iter().zip(&s).chain(vs.iter().zip(&t)) {
        if dist(c.at(0.0), c.at(ps[0])) > tol || dist(c.at(1.0), c.at(ps[ps.len() - 1])) > tol {
            return Err(ends.into());
        }
    }
    let mean = |m: usize, f: &dyn Fn(usize) -> f64| (0..m).map(f).sum::<f64>() / m as f64;
    let (na, nb) = (a.len(), b.len());
    let mut uj: Vec<f64> = (0..nb).map(|j| mean(na, &|i| s[i][j])).collect();
    let mut vi: Vec<f64> = (0..na).map(|i| mean(nb, &|j| t[j][i])).collect();
    (uj[0], uj[nb - 1], vi[0], vi[na - 1]) = (0.0, 1.0, 0.0, 1.0);
    let inconsistent = "the curves cross each other at inconsistent parameters -- \
                        reparameterizing them is not implemented yet";
    if uj.windows(2).any(|w| w[1] - w[0] <= 1e-9) || vi.windows(2).any(|w| w[1] - w[0] <= 1e-9) {
        return Err(inconsistent.into());
    }
    let mut q = vec![vec![[0.0; 3]; nb]; na];
    for i in 0..na {
        for j in 0..nb {
            let (p, r) = (us[i].at(uj[j]), vs[j].at(vi[i]));
            if dist(p, r) > tol {
                return Err(inconsistent.into());
            }
            q[i][j] = mul(add(p, r), 0.5);
        }
    }
    let surface = gordon(&us, &vs, &uj, &vi, &q)?;
    let mut deviation: f64 = 0.0;
    for k in 0..=49 {
        let x = k as f64 / 49.0;
        for (i, c) in us.iter().enumerate() {
            deviation = deviation.max(dist(c.at(x), surface.at(x, vi[i])));
        }
        for (j, c) in vs.iter().enumerate() {
            deviation = deviation.max(dist(c.at(x), surface.at(uj[j], x)));
        }
    }
    if deviation > tol {
        return Err(format!(
            "the surface misses the curves by {} -- more than the tolerance",
            narwhal_pure_core::coords_message::py_format_g(deviation)
        ));
    }
    Ok(Network {
        surface,
        counts: (na, nb),
        deviation,
    })
}

/// The `brep_data` recipe of the one face: the surface and its four boundary edges.
pub(super) fn recipe(s: &Surface) -> Value {
    let inner = |sp: &Space| sp.k[1..sp.k.len() - 1].to_vec();
    let (ku, kv) = (inner(&s.su), inner(&s.sv));
    let edge = |poles: Vec<P3>, p: usize, k: &Vec<f64>| {
        let w = vec![1.0; poles.len()];
        json!({"degree": p, "poles": poles, "weights": w, "knots": k, "periodic": false})
    };
    let last_u = s.net.len() - 1;
    let edges = vec![
        edge(s.net.iter().map(|r| r[0]).collect(), s.su.p, &ku),
        edge(s.net[last_u].clone(), s.sv.p, &kv),
        edge(s.net.iter().map(|r| r[r.len() - 1]).collect(), s.su.p, &ku),
        edge(s.net[0].clone(), s.sv.p, &kv),
    ];
    let weights: Vec<Vec<f64>> = s.net.iter().map(|r| vec![1.0; r.len()]).collect();
    json!({"kind": "brep_data", "data": {"edges": edges, "faces": [{
        "surface": {"degree_u": s.su.p, "degree_v": s.sv.p, "poles": s.net,
            "weights": weights, "knots_u": ku, "knots_v": kv},
        "reversed": false,
        "loops": [{"outer": true,
            "trims": [[0, false], [1, false], [2, true], [3, true]]}]}]}})
}

/// One option word at the curve prompt; `Err` = the message to show.
pub(super) fn option(word: &str) -> Result<(), String> {
    let (k, v) = match word.split_once('=') {
        Some((k, v)) => (k.trim(), Some(v.trim())),
        None => (word, None),
    };
    let key = k.to_ascii_lowercase();
    match (key.as_str(), v.map(str::to_ascii_lowercase).as_deref()) {
        ("edgematching", Some("position") | None) => Ok(()),
        ("edgematching", Some(o)) => Err(format!(
            "NetworkSrf: EdgeMatching={o} is not implemented yet (Position only)"
        )),
        _ => Err(format!("NetworkSrf: {word} is not implemented yet")),
    }
}

pub(super) const PROMPT_PICK: &str =
    "Select curves in network ( EdgeMatching=Position ). Press Enter when done";
pub(super) const PROMPT_GO: &str =
    "Press Enter to build the network surface ( EdgeMatching=Position )";

impl App {
    /// Builds the network of `names` (pure maths here; the OCCT face on the worker).
    pub(super) fn netsrf_run(&mut self, names: Vec<String>) -> Changed {
        let what = "NetworkSrf";
        let mut curves = Vec::new();
        let mut color = None;
        for n in &names {
            let Some(o) = self.scene.doc.objects.iter().find(|o| o.id_string() == *n) else {
                return self.shapec_hole_end(format!("{what}: {n}: no longer in the document"));
            };
            let Geometry::Curve(c) = &o.geometry else {
                return self.shapec_hole_end(format!(
                    "{what}: only curves can be in the network ({n}). Nothing was changed."
                ));
            };
            color.get_or_insert(o.color);
            match bs_of(n, c) {
                Ok(b) => curves.push((n.clone(), b)),
                Err(e) => {
                    return self.shapec_hole_end(format!("{what}: {e}. Nothing was changed."))
                }
            }
        }
        let tol = super::effects_sweeps::refit_tolerance(self.history.authority.as_ref());
        let net = match network(&curves, tol) {
            Ok(n) => n,
            Err(e) => return self.shapec_hole_end(format!("{what}: {e}. Nothing was changed.")),
        };
        self.shapec_set_target(names[0].clone());
        let face = recipe(&net.surface);
        let msg = format!(
            "{what}: 1 surface created from {} x {} curves (it meets every curve within {})",
            net.counts.0,
            net.counts.1,
            narwhal_pure_core::coords_message::py_format_g(net.deviation.max(1e-12))
        );
        let color = color.unwrap_or(crate::edit::DEFAULT_COLOR);
        let build: super::boolean_bg::Build = Box::new(move || {
            Ok(super::boolean_bg::Built {
                made: vec![super::exact_solid(what, face)?],
                remove: Vec::new(),
                color,
                extra: None,
                suffix: Some(msg),
            })
        });
        self.shapec_spawn_or_publish(what, build)
    }
}

#[cfg(test)]
pub(super) mod pure_tests {
    use super::*;

    pub(crate) fn bez(p: &[P3]) -> Bs {
        let d = p.len() - 1;
        let mut k = vec![0.0; d + 1];
        k.extend(std::iter::repeat_n(1.0, d + 1));
        Bs {
            s: Space { p: d, k },
            c: p.to_vec(),
        }
    }
    fn z(x: f64, y: f64) -> f64 {
        (x * x + y * y) / 10.0
    }
    /// A parabola of z = (x^2 + y^2) / 10 at x = c (along y) or y = c (along x).
    fn parabola(c: f64, along_y: bool) -> Bs {
        let (e, m) = (z(c, 5.0), (c * c - 25.0) / 10.0);
        if along_y {
            bez(&[[c, -5.0, e], [c, 0.0, m], [c, 5.0, e]])
        } else {
            bez(&[[-5.0, c, e], [0.0, c, m], [5.0, c, e]])
        }
    }
    fn paraboloid_network() -> Vec<(String, Bs)> {
        let mut v = Vec::new();
        for (k, c) in [-5.0, 0.0, 5.0].iter().enumerate() {
            v.push((format!("x{k}"), parabola(*c, true)));
            v.push((format!("y{k}"), parabola(*c, false)));
        }
        v
    }
    fn on_paraboloid(s: &Surface) -> f64 {
        let mut worst: f64 = 0.0;
        for i in 0..=13 {
            for j in 0..=11 {
                let p = s.at(i as f64 / 13.0, j as f64 / 11.0);
                worst = worst.max((p[2] - z(p[0], p[1])).abs());
            }
        }
        worst
    }

    /// The 3 x 3 parabolas of z = (x^2 + y^2) / 10: the surface is that paraboloid off
    /// the network too (1e-9), and every curve lies on it.
    #[test]
    fn a_parabola_network_is_the_paraboloid() {
        let n = network(&paraboloid_network(), 1e-6).unwrap();
        assert_eq!(n.counts, (3, 3));
        assert!(n.deviation < 1e-9, "{}", n.deviation);
        assert!(
            on_paraboloid(&n.surface) < 1e-9,
            "{}",
            on_paraboloid(&n.surface)
        );
        // Off-network point (x = 2.5, y = 1.7): somewhere on the surface.
        let p = n.surface.at(0.37, 0.81);
        assert!((p[2] - z(p[0], p[1])).abs() < 1e-9);
    }

    /// Shuffled and reversed picks: the same point set (the same surface, up to the
    /// parameter directions).
    #[test]
    fn pick_order_does_not_change_the_surface() {
        let a = network(&paraboloid_network(), 1e-6).unwrap().surface;
        let mut net = paraboloid_network();
        net.reverse();
        net.swap(0, 3);
        net[2].1 = net[2].1.reversed();
        net[5].1 = net[5].1.reversed();
        let b = network(&net, 1e-6).unwrap().surface;
        type UvMap = fn(f64, f64) -> (f64, f64);
        let maps: [UvMap; 8] = [
            |u, v| (u, v),
            |u, v| (1.0 - u, v),
            |u, v| (u, 1.0 - v),
            |u, v| (1.0 - u, 1.0 - v),
            |u, v| (v, u),
            |u, v| (1.0 - v, u),
            |u, v| (v, 1.0 - u),
            |u, v| (1.0 - v, 1.0 - u),
        ];
        let same = maps.iter().any(|m| {
            (0..=7).all(|i| {
                (0..=7).all(|j| {
                    let (u, v) = (i as f64 / 7.0, j as f64 / 7.0);
                    let (x, y) = m(u, v);
                    dist(a.at(u, v), b.at(x, y)) < 1e-9
                })
            })
        });
        assert!(same);
    }

    /// A planar line grid: every control point stays in the plane.
    #[test]
    fn a_grid_of_lines_is_the_plane() {
        let mut net = Vec::new();
        for x in [0.0, 4.0, 10.0] {
            net.push((format!("x{x}"), bez(&[[x, 0.0, 0.0], [x, 8.0, 0.0]])));
        }
        for y in [0.0, 2.0, 5.0, 8.0] {
            net.push((format!("y{y}"), bez(&[[0.0, y, 0.0], [10.0, y, 0.0]])));
        }
        let n = network(&net, 1e-6).unwrap();
        assert_eq!(n.counts.0 + n.counts.1, 7);
        for row in &n.surface.net {
            for p in row {
                assert!(p[2].abs() < 1e-12, "{p:?}");
            }
        }
        let c = n.surface.at(0.5, 0.5);
        assert!(c[0] > 0.0 && c[0] < 10.0 && c[1] > 0.0 && c[1] < 8.0);
    }

    #[test]
    fn a_missed_crossing_is_refused_by_name() {
        let mut net = paraboloid_network();
        // Lift the middle x-parabola 0.1 off its middle crossing only.
        net[2].1.c[1][2] += 0.2;
        let e = network(&net, 1e-3).unwrap_err();
        assert!(e.contains("does not cross") || e.contains("cross"), "{e}");
        let mut few = paraboloid_network();
        few.truncate(3);
        assert!(network(&few, 1e-3).unwrap_err().contains("at least 2"));
    }

    #[test]
    fn options_say_not_implemented_yet() {
        assert!(option("EdgeMatching=Position").is_ok());
        for w in [
            "EdgeMatching=Tangency",
            "EdgeMatching=Curvature",
            "EdgeMatching=Loose",
            "NoAutoSort",
            "EdgeTolerance=0.1",
        ] {
            assert!(
                option(w).unwrap_err().contains("not implemented yet"),
                "{w}"
            );
        }
    }

    #[test]
    fn refusals_of_curves() {
        let arc = NurbsCurve {
            order: 3,
            knots: vec![0.0, 0.0, 1.0, 1.0],
            cvs: vec![1.0, 0.0, 0.0, 1.0, 0.5, 0.5, 0.0, 0.5, 0.0, 1.0, 0.0, 1.0],
            rational: true,
        };
        assert!(bs_of("a", &arc).unwrap_err().contains("rational"));
        let poly = NurbsCurve {
            order: 2,
            knots: vec![0.0, 1.0, 2.0],
            cvs: vec![0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0, 0.0, 1.0],
            rational: false,
        };
        assert!(bs_of("p", &poly).unwrap_err().contains("kinked"));
    }
}

#[cfg(all(test, feature = "exact"))]
pub(super) mod app_tests {
    use super::super::tests::{app, typed};
    use super::*;

    fn add_curve(a: &mut App, c: &Bs) -> String {
        let d = c.s.p;
        let mut cvs = Vec::new();
        for p in &c.c {
            cvs.extend_from_slice(&[p[0], p[1], p[2], 1.0]);
        }
        let k = c.s.k[1..c.s.k.len() - 1].to_vec();
        a.history
            .add(
                &mut a.scene.doc,
                Geometry::Curve(NurbsCurve {
                    order: d + 1,
                    knots: k,
                    cvs,
                    rational: false,
                }),
            )
            .unwrap();
        a.sync();
        a.scene.doc.objects.last().unwrap().id_string()
    }
    fn undos(a: &App) -> usize {
        a.history.authority.as_ref().unwrap().doc.undo_count()
    }
    fn bytes(g: &Geometry) -> Vec<u8> {
        let Geometry::Solid(s) = g else { panic!() };
        crate::exact::brep_bytes(s).unwrap()
    }
    fn area(g: &Geometry) -> f64 {
        extern "C" {
            fn narwhal_geometry_core_mass_properties_v1(
                input: *const u8,
                len: usize,
                solid: u32,
                out: *mut f64,
            ) -> i64;
        }
        let b = bytes(g);
        let mut out = [f64::NAN; 17];
        let st = unsafe {
            narwhal_geometry_core_mass_properties_v1(b.as_ptr(), b.len(), 0, out.as_mut_ptr())
        };
        assert_eq!(st, 0);
        out[1]
    }

    pub(in crate::app) fn grid(a: &mut App, k: f64) {
        a.ensure_authority().unwrap();
        let (w, h) = (10.0 + k, 8.0);
        for x in [0.0, 4.0, w] {
            add_curve(a, &pure_tests::bez(&[[x, 0.0, 0.0], [x, h, 0.0]]));
        }
        for y in [0.0, 2.0, 5.0, h] {
            add_curve(a, &pure_tests::bez(&[[0.0, y, 0.0], [w, y, 0.0]]));
        }
        a.scene.selected = (0..7).collect();
        typed(a, "NetworkSrf\n");
    }

    /// A planar 3 x 4 line grid over 10 x 8: ONE face of area 80, ONE Undo record.
    #[test]
    fn a_line_grid_is_one_face_of_area_80() {
        let mut a = app();
        grid(&mut a, 0.0);
        let n = undos(&a);
        typed(&mut a, "\n");
        let t = a.hud.cmd.transcript();
        assert!(
            t.iter()
                .any(|l| l.starts_with("NetworkSrf: 1 surface created from")),
            "{t:?}"
        );
        assert_eq!(undos(&a), n + 1);
        assert_eq!(a.scene.doc.objects.len(), 8);
        let s = &a.scene.doc.objects[7].geometry;
        let k = crate::exact::inspect_brep(&bytes(s)).unwrap().kinds;
        assert_eq!(k.iter().sum::<u64>(), 1, "one face: {k:?}");
        assert!((area(s) - 80.0).abs() < 1e-6, "{}", area(s));
    }

    /// A 0.1 gap in one crossing is refused: nothing changes, no Undo record.
    #[test]
    fn a_gap_changes_nothing() {
        let mut a = app();
        a.ensure_authority().unwrap();
        for x in [0.0, 5.0, 10.0] {
            let z = if x == 5.0 { 0.1 } else { 0.0 };
            add_curve(&mut a, &pure_tests::bez(&[[x, 0.0, 0.0], [x, 8.0, z]]));
        }
        for y in [0.0, 8.0] {
            add_curve(&mut a, &pure_tests::bez(&[[0.0, y, 0.0], [10.0, y, 0.0]]));
        }
        let n = undos(&a);
        a.scene.selected = (0..5).collect();
        typed(&mut a, "NetworkSrf\n\n");
        let t = a.hud.cmd.transcript();
        assert!(t.iter().any(|l| l.contains("does not cross")), "{t:?}");
        assert_eq!(undos(&a), n);
        assert_eq!(a.scene.doc.objects.len(), 5);
    }
}
