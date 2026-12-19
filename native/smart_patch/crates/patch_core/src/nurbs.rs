//! NURBS curves and tensor-product surfaces with the exact operations the
//! smart-patch solver needs: evaluation, rational derivatives, knot insertion,
//! degree elevation, clamped collocation and boundary extraction.
//!
//! Control grids are stored as `control[i][j]` with `i` along U and `j` along
//! V.  Knot vectors are clamped at `[0, 1]` for all constructed geometry.

use crate::math::*;
use serde::{Deserialize, Serialize};

/// Polynomial/rational NURBS curve.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NurbsCurve {
    pub degree: usize,
    pub knots: Vec<f64>,
    pub control: Vec<Vec3>,
    /// One weight per control point.  An empty vector means all ones.
    #[serde(default)]
    pub weights: Vec<f64>,
}

impl NurbsCurve {
    pub fn new(degree: usize, knots: Vec<f64>, control: Vec<Vec3>) -> Self {
        let weights = vec![1.0; control.len()];
        Self {
            degree,
            knots,
            control,
            weights,
        }
    }

    pub fn n_ctrl(&self) -> usize {
        self.control.len()
    }

    pub fn weight(&self, i: usize) -> f64 {
        if self.weights.is_empty() {
            1.0
        } else {
            self.weights.get(i).copied().unwrap_or(1.0)
        }
    }

    pub fn is_rational(&self) -> bool {
        (0..self.control.len()).any(|i| (self.weight(i) - 1.0).abs() > 1e-12)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.degree == 0 {
            return Err("curve degree must be >= 1".into());
        }
        if self.control.len() <= self.degree {
            return Err(format!(
                "curve needs at least {} control points, got {}",
                self.degree + 1,
                self.control.len()
            ));
        }
        if self.knots.len() != self.control.len() + self.degree + 1 {
            return Err("curve knot count does not match control count/degree".into());
        }
        if !self.knots.iter().all(|k| k.is_finite())
            || self.knots.windows(2).any(|w| w[1] < w[0] - 1e-12)
        {
            return Err("curve knots must be finite and non-decreasing".into());
        }
        if self.knots.iter().any(|k| !k.is_finite()) || self.control.iter().any(|p| !p.is_finite())
        {
            return Err("curve contains a non-finite coordinate".into());
        }
        if !self.weights.is_empty() && self.weights.len() != self.control.len() {
            return Err("curve weights length does not match control count".into());
        }
        if self.weights.iter().any(|w| !w.is_finite() || *w <= 0.0) {
            return Err("curve weights must be finite and positive".into());
        }
        let p = self.degree;
        let n = self.control.len();
        if self.knots[p] > self.knots[p + 1] + 1e-15
            && (self.knots[p] - self.knots[n]).abs() > 1e-12
        {
            // A curve may be non-clamped, but we require a non-degenerate
            // domain [U[p], U[n]].
        }
        if !(self.knots[n] > self.knots[p] + 1e-15) {
            return Err("curve parameter domain is degenerate".into());
        }
        Ok(())
    }

    /// Start of the usable parameter domain (U[p]).
    pub fn t_min(&self) -> f64 {
        self.knots[self.degree]
    }

    /// End of the usable parameter domain (U[n]).
    pub fn t_max(&self) -> f64 {
        self.knots[self.control.len()]
    }

    pub fn eval(&self, t: f64) -> Vec3 {
        if !t.is_finite() {
            return Vec3::zero();
        }
        let p = self.degree;
        let n = self.control.len();
        let t = t.clamp(self.knots[p], self.knots[n]);
        let span = find_span(p, &self.knots, n, t);
        let nb = basis_funs(span, t, p, &self.knots);
        let mut a = Vec3::zero();
        let mut w = 0.0;
        for (loc, ni) in nb.iter().enumerate() {
            let i = span + loc - p;
            let wi = self.weight(i);
            a += self.control[i] * (ni * wi);
            w += ni * wi;
        }
        if w.abs() > 1e-300 {
            a / w
        } else {
            Vec3::zero()
        }
    }

    /// Derivatives 0..=order at `t` (rational NURBS, Piegl & Tiller 4.2).
    pub fn derivs(&self, t: f64, order: usize) -> Vec<Vec3> {
        let h = self.homogeneous_derivs(t, order);
        let w0 = h[0].w;
        let mut c = vec![Vec3::zero(); order + 1];
        if !(w0.abs() > 1e-300) {
            return c;
        }
        c[0] = h[0].point();
        for k in 1..=order {
            let mut a = h[k].xyz();
            for i in 1..=k {
                a -= c[k - i] * (binomial(k, i) * h[i].w);
            }
            c[k] = a / w0;
        }
        c
    }

    fn homogeneous_derivs(&self, t: f64, order: usize) -> Vec<Vec4> {
        let p = self.degree;
        let n = self.control.len();
        let t = t.clamp(self.knots[p], self.knots[n]);
        let pw: Vec<Vec4> = (0..n)
            .map(|i| Vec4::from_xyz_w(self.control[i], self.weight(i)))
            .collect();
        let mut ders = vec![Vec4::zero(); order + 1];
        let span = find_span(p, &self.knots, n, t);
        let ders_b = basis_derivs(span, t, p, order, &self.knots);
        for k in 0..=order.min(p) {
            let mut a = Vec4::zero();
            for i in 0..=p {
                let idx = span + i - p;
                let coeff = ders_b.get(k).and_then(|r| r.get(i)).copied().unwrap_or(0.0);
                if coeff != 0.0 {
                    a = a.add(pw[idx].scale(coeff));
                }
            }
            ders[k] = a;
        }
        ders
    }
}

/// Rational tensor-product NURBS surface.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NurbsSurface {
    pub degree_u: usize,
    pub degree_v: usize,
    pub knots_u: Vec<f64>,
    pub knots_v: Vec<f64>,
    /// `control[i][j]`, i along U, j along V.
    pub control: Vec<Vec<Vec3>>,
    /// `weights[i][j]`; empty outer vec means all ones.
    #[serde(default)]
    pub weights: Vec<Vec<f64>>,
}

impl NurbsSurface {
    pub fn new(
        degree_u: usize,
        degree_v: usize,
        knots_u: Vec<f64>,
        knots_v: Vec<f64>,
        control: Vec<Vec<Vec3>>,
    ) -> Self {
        let nu = control.len();
        let nv = control.first().map(|r| r.len()).unwrap_or(0);
        Self {
            degree_u,
            degree_v,
            knots_u,
            knots_v,
            control,
            weights: vec![vec![1.0; nv]; nu],
        }
    }

    pub fn nu(&self) -> usize {
        self.control.len()
    }

    pub fn nv(&self) -> usize {
        self.control.first().map(|r| r.len()).unwrap_or(0)
    }

    pub fn weight(&self, i: usize, j: usize) -> f64 {
        if self.weights.is_empty() {
            1.0
        } else {
            self.weights
                .get(i)
                .and_then(|r| r.get(j))
                .copied()
                .unwrap_or(1.0)
        }
    }

    pub fn is_rational(&self) -> bool {
        if self.weights.is_empty() {
            return false;
        }
        for i in 0..self.nu() {
            for j in 0..self.nv() {
                if (self.weight(i, j) - 1.0).abs() > 1e-12 {
                    return true;
                }
            }
        }
        false
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.degree_u == 0 || self.degree_v == 0 {
            return Err("surface degrees must be >= 1".into());
        }
        if self.nu() <= self.degree_u || self.nv() <= self.degree_v {
            return Err("surface control grid is too small for its degrees".into());
        }
        if self.knots_u.len() != self.nu() + self.degree_u + 1
            || self.knots_v.len() != self.nv() + self.degree_v + 1
        {
            return Err("surface knot count does not match its control grid".into());
        }
        if self.control.iter().any(|row| row.len() != self.nv()) {
            return Err("surface control grid is ragged".into());
        }
        if self
            .control
            .iter()
            .flat_map(|r| r.iter())
            .any(|p| !p.is_finite())
        {
            return Err("surface contains a non-finite coordinate".into());
        }
        if !self.knots_u.iter().all(|k| k.is_finite())
            || !self.knots_v.iter().all(|k| k.is_finite())
        {
            return Err("surface contains non-finite knots".into());
        }
        if self.knots_u.windows(2).any(|w| w[1] < w[0] - 1e-12)
            || self.knots_v.windows(2).any(|w| w[1] < w[0] - 1e-12)
        {
            return Err("surface knots must be non-decreasing".into());
        }
        if self.knots_u[self.nu()] <= self.knots_u[self.degree_u] + 1e-15
            || self.knots_v[self.nv()] <= self.knots_v[self.degree_v] + 1e-15
        {
            return Err("surface parameter domain is degenerate".into());
        }
        if !self.weights.is_empty() {
            if self.weights.len() != self.nu() || self.weights.iter().any(|r| r.len() != self.nv())
            {
                return Err("surface weight grid does not match control grid".into());
            }
            if self
                .weights
                .iter()
                .flat_map(|r| r.iter())
                .any(|w| !w.is_finite() || *w <= 0.0)
            {
                return Err("surface weights must be finite and positive".into());
            }
        }
        Ok(())
    }

    /// Value at (u, v); clamps non-finite input to the domain start.
    pub fn eval(&self, u: f64, v: f64) -> Vec3 {
        let u = if u.is_finite() { u } else { 0.0 };
        let v = if v.is_finite() { v } else { 0.0 };
        let (pu, pv) = (self.degree_u, self.degree_v);
        let (nu, nv) = (self.nu(), self.nv());
        let u = u.clamp(self.knots_u[pu], self.knots_u[nu]);
        let v = v.clamp(self.knots_v[pv], self.knots_v[nv]);
        let su = find_span(pu, &self.knots_u, nu, u);
        let sv = find_span(pv, &self.knots_v, nv, v);
        let bu = basis_funs(su, u, pu, &self.knots_u);
        let bv = basis_funs(sv, v, pv, &self.knots_v);
        let mut acc = Vec3::zero();
        let mut wsum = 0.0;
        for (lu, nu_i) in bu.iter().enumerate() {
            let i = su + lu - pu;
            for (lv, nv_j) in bv.iter().enumerate() {
                let j = sv + lv - pv;
                let w = self.weight(i, j) * nu_i * nv_j;
                acc += self.control[i][j] * w;
                wsum += w;
            }
        }
        if wsum.abs() > 1e-300 {
            acc / wsum
        } else {
            Vec3::zero()
        }
    }

    /// First and second rational derivatives at (u, v).
    pub fn derivs(&self, u: f64, v: f64) -> SurfaceDerivs {
        let (pu, pv) = (self.degree_u, self.degree_v);
        let (nu, nv) = (self.nu(), self.nv());
        let u = if u.is_finite() { u } else { 0.0 };
        let v = if v.is_finite() { v } else { 0.0 };
        let u = u.clamp(self.knots_u[pu], self.knots_u[nu]);
        let v = v.clamp(self.knots_v[pv], self.knots_v[nv]);
        let su = find_span(pu, &self.knots_u, nu, u);
        let sv = find_span(pv, &self.knots_v, nv, v);
        let du = basis_derivs(su, u, pu, 2, &self.knots_u);
        let dv = basis_derivs(sv, v, pv, 2, &self.knots_v);
        let mut a00 = Vec3::zero();
        let mut a10 = Vec3::zero();
        let mut a01 = Vec3::zero();
        let mut a20 = Vec3::zero();
        let mut a11 = Vec3::zero();
        let mut a02 = Vec3::zero();
        let (mut w00, mut w10, mut w01, mut w20, mut w11, mut w02) = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
        for lu in 0..=pu {
            let i = su + lu - pu;
            let n0 = du[0][lu];
            let n1 = du.get(1).map(|r| r[lu]).unwrap_or(0.0);
            let n2 = du.get(2).map(|r| r[lu]).unwrap_or(0.0);
            for lv in 0..=pv {
                let j = sv + lv - pv;
                let m0 = dv[0][lv];
                let m1 = dv.get(1).map(|r| r[lv]).unwrap_or(0.0);
                let m2 = dv.get(2).map(|r| r[lv]).unwrap_or(0.0);
                let w = self.weight(i, j);
                let p = self.control[i][j] * w;
                let c = |x: f64| p * x;
                a00 += c(n0 * m0);
                a10 += c(n1 * m0);
                a01 += c(n0 * m1);
                a20 += c(n2 * m0);
                a11 += c(n1 * m1);
                a02 += c(n0 * m2);
                w00 += w * n0 * m0;
                w10 += w * n1 * m0;
                w01 += w * n0 * m1;
                w20 += w * n2 * m0;
                w11 += w * n1 * m1;
                w02 += w * n0 * m2;
            }
        }
        if w00.abs() < 1e-300 {
            return SurfaceDerivs::default();
        }
        let p = a00 / w00;
        let su_v = (a10 - p * w10) / w00;
        let sv_v = (a01 - p * w01) / w00;
        let suu = (a20 - su_v * (2.0 * w10) - p * w20) / w00;
        let suv = (a11 - sv_v * w10 - su_v * w01 - p * w11) / w00;
        let svv = (a02 - sv_v * (2.0 * w01) - p * w02) / w00;
        SurfaceDerivs {
            p,
            su: su_v,
            sv: sv_v,
            suu,
            suv,
            svv,
        }
    }

    /// Polynomial partial derivative of order `(du, dv)`; returns `None` if
    /// the surface is rational (weights are not supported for order >= 3).
    pub fn partial_poly(&self, u: f64, v: f64, du: usize, dv: usize) -> Option<Vec3> {
        if self.is_rational() && du + dv > 2 {
            return None;
        }
        if du > self.degree_u || dv > self.degree_v {
            return Some(Vec3::zero());
        }
        let (pu, pv) = (self.degree_u, self.degree_v);
        let (nu, nv) = (self.nu(), self.nv());
        let u = u.clamp(self.knots_u[pu], self.knots_u[nu]);
        let v = v.clamp(self.knots_v[pv], self.knots_v[nv]);
        let su = find_span(pu, &self.knots_u, nu, u);
        let sv = find_span(pv, &self.knots_v, nv, v);
        let bu = basis_derivs(su, u, pu, du, &self.knots_u);
        let bv = basis_derivs(sv, v, pv, dv, &self.knots_v);
        let ru = bu.get(du).cloned().unwrap_or_else(|| vec![0.0; pu + 1]);
        let rv = bv.get(dv).cloned().unwrap_or_else(|| vec![0.0; pv + 1]);
        let mut acc = Vec3::zero();
        for lu in 0..=pu {
            let i = su + lu - pu;
            for lv in 0..=pv {
                let j = sv + lv - pv;
                acc += self.control[i][j] * (ru[lu] * rv[lv]);
            }
        }
        Some(acc)
    }

    pub fn normal(&self, u: f64, v: f64) -> Option<Vec3> {
        let d = self.derivs(u, v);
        d.su.cross(d.sv).normalized()
    }

    /// Apply `f` to every control point (used to map normals/offsets).
    pub fn map_control(&mut self, mut f: impl FnMut(Vec3) -> Vec3) {
        for row in &mut self.control {
            for p in row.iter_mut() {
                *p = f(*p);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SurfaceDerivs {
    pub p: Vec3,
    pub su: Vec3,
    pub sv: Vec3,
    pub suu: Vec3,
    pub suv: Vec3,
    pub svv: Vec3,
}

/// Lower-level homogeneous surface partial derivative (used to derive higher
/// order polynomial derivatives and by tests).
pub fn surface_homogeneous_partial(
    surface: &NurbsSurface,
    u: f64,
    v: f64,
    du: usize,
    dv: usize,
) -> Vec4 {
    let (pu, pv) = (surface.degree_u, surface.degree_v);
    let (nu, nv) = (surface.nu(), surface.nv());
    if du > pu || dv > pv {
        return Vec4::zero();
    }
    let u = u.clamp(surface.knots_u[pu], surface.knots_u[nu]);
    let v = v.clamp(surface.knots_v[pv], surface.knots_v[nv]);
    let su = find_span(pu, &surface.knots_u, nu, u);
    let sv = find_span(pv, &surface.knots_v, nv, v);
    let bu = basis_derivs(su, u, pu, du, &surface.knots_u);
    let bv = basis_derivs(sv, v, pv, dv, &surface.knots_v);
    let ru = bu.get(du).cloned().unwrap_or_else(|| vec![0.0; pu + 1]);
    let rv = bv.get(dv).cloned().unwrap_or_else(|| vec![0.0; pv + 1]);
    let mut acc = Vec4::zero();
    for lu in 0..=pu {
        let i = su + lu - pu;
        for lv in 0..=pv {
            let j = sv + lv - pv;
            let w = surface.weight(i, j);
            let q = Vec4::from_xyz_w(surface.control[i][j], w).scale(ru[lu] * rv[lv]);
            acc = acc.add(q);
        }
    }
    acc
}

/// Active surface basis coefficients at `(u, v)`:
/// `(i, j, N_i(u) * M_j(v))` for every non-zero control point.
pub fn active_basis(
    degree_u: usize,
    knots_u: &[f64],
    nu: usize,
    degree_v: usize,
    knots_v: &[f64],
    nv: usize,
    u: f64,
    v: f64,
) -> Vec<(usize, usize, f64)> {
    let u = if u.is_finite() { u } else { 0.0 };
    let v = if v.is_finite() { v } else { 0.0 };
    let u = u.clamp(knots_u[degree_u], knots_u[nu]);
    let v = v.clamp(knots_v[degree_v], knots_v[nv]);
    let su = find_span(degree_u, knots_u, nu, u);
    let sv = find_span(degree_v, knots_v, nv, v);
    let bu = basis_funs(su, u, degree_u, knots_u);
    let bv = basis_funs(sv, v, degree_v, knots_v);
    let mut out = Vec::with_capacity((degree_u + 1) * (degree_v + 1));
    for (lu, a) in bu.iter().enumerate() {
        let i = su + lu - degree_u;
        for (lv, b) in bv.iter().enumerate() {
            let j = sv + lv - degree_v;
            let c = a * b;
            if c != 0.0 {
                out.push((i, j, c));
            }
        }
    }
    out
}

/// Active basis derivatives `d^(du+dv) / du^du dv^dv` at `(u, v)`.
pub fn active_basis_deriv(
    degree_u: usize,
    knots_u: &[f64],
    nu: usize,
    degree_v: usize,
    knots_v: &[f64],
    nv: usize,
    u: f64,
    v: f64,
    du: usize,
    dv: usize,
) -> Vec<(usize, usize, f64)> {
    if du > degree_u || dv > degree_v {
        return Vec::new();
    }
    let u = if u.is_finite() { u } else { 0.0 };
    let v = if v.is_finite() { v } else { 0.0 };
    let u = u.clamp(knots_u[degree_u], knots_u[nu]);
    let v = v.clamp(knots_v[degree_v], knots_v[nv]);
    let su = find_span(degree_u, knots_u, nu, u);
    let sv = find_span(degree_v, knots_v, nv, v);
    let bu = basis_derivs(su, u, degree_u, du, knots_u);
    let bv = basis_derivs(sv, v, degree_v, dv, knots_v);
    let ru = bu
        .get(du)
        .cloned()
        .unwrap_or_else(|| vec![0.0; degree_u + 1]);
    let rv = bv
        .get(dv)
        .cloned()
        .unwrap_or_else(|| vec![0.0; degree_v + 1]);
    let mut out = Vec::with_capacity((degree_u + 1) * (degree_v + 1));
    for (lu, a) in ru.iter().enumerate() {
        let i = su + lu - degree_u;
        for (lv, b) in rv.iter().enumerate() {
            let j = sv + lv - degree_v;
            let c = a * b;
            if c != 0.0 {
                out.push((i, j, c));
            }
        }
    }
    out
}

/// Find the knot span containing `t` (Piegl & Tiller A2.1).
pub fn find_span(degree: usize, knots: &[f64], n_ctrl: usize, t: f64) -> usize {
    let n = n_ctrl - 1;
    if t >= knots[n + 1] {
        return n;
    }
    if t <= knots[degree] {
        return degree;
    }
    let mut low = degree;
    let mut high = n + 1;
    let mut mid = (low + high) / 2;
    while t < knots[mid] || t >= knots[mid + 1] {
        if t < knots[mid] {
            high = mid;
        } else {
            low = mid;
        }
        mid = (low + high) / 2;
        if high - low <= 1 {
            mid = low;
            break;
        }
    }
    mid.clamp(degree, n)
}

/// Non-zero B-spline basis functions at `t` in span `span`.
pub fn basis_funs(span: usize, t: f64, degree: usize, knots: &[f64]) -> Vec<f64> {
    let mut n = vec![0.0; degree + 1];
    let mut left = vec![0.0; degree + 1];
    let mut right = vec![0.0; degree + 1];
    n[0] = 1.0;
    for j in 1..=degree {
        left[j] = t - knots[span + 1 - j];
        right[j] = knots[span + j] - t;
        let mut saved = 0.0;
        for r in 0..j {
            let denom = right[r + 1] + left[j - r];
            let temp = if denom.abs() > 1e-300 {
                n[r] / denom
            } else {
                0.0
            };
            n[r] = saved + right[r + 1] * temp;
            saved = left[j - r] * temp;
        }
        n[j] = saved;
    }
    n
}

/// Basis derivatives `ders[k][i] = d^k N_{span-p+i}(t)/dt^k`.
/// Implements Piegl & Tiller Algorithm A2.3.  Rows above the degree are zero.
pub fn basis_derivs(
    span: usize,
    t: f64,
    degree: usize,
    max_order: usize,
    knots: &[f64],
) -> Vec<Vec<f64>> {
    let p = degree;
    let n = max_order.min(p);
    let mut ndu = vec![vec![0.0; p + 1]; p + 1];
    ndu[0][0] = 1.0;
    let mut left = vec![0.0; p + 1];
    let mut right = vec![0.0; p + 1];
    for j in 1..=p {
        left[j] = t - knots[span + 1 - j];
        right[j] = knots[span + j] - t;
        let mut saved = 0.0;
        for r in 0..j {
            ndu[j][r] = right[r + 1] + left[j - r];
            let temp = if ndu[j][r].abs() > 1e-300 {
                ndu[r][j - 1] / ndu[j][r]
            } else {
                0.0
            };
            ndu[r][j] = saved + right[r + 1] * temp;
            saved = left[j - r] * temp;
        }
        ndu[j][j] = saved;
    }
    let mut ders = vec![vec![0.0; p + 1]; max_order + 1];
    for j in 0..=p {
        ders[0][j] = ndu[j][p];
    }
    let mut a = vec![vec![0.0; p + 1]; 2];
    for r in 0..=p {
        let mut s1 = 0usize;
        let mut s2 = 1usize;
        a[0][0] = 1.0;
        for k in 1..=n {
            let mut d = 0.0;
            let rk = r as i64 - k as i64;
            let pk = p as i64 - k as i64;
            if r >= k {
                let denom = ndu[pk as usize + 1][rk as usize];
                a[s2][0] = if denom.abs() > 1e-300 {
                    a[s1][0] / denom
                } else {
                    0.0
                };
                d = a[s2][0] * ndu[rk as usize][pk as usize];
            }
            let j1: i64 = if rk >= -1 { 1 } else { -rk };
            let j2: i64 = if (r as i64) - 1 <= pk {
                k as i64 - 1
            } else {
                p as i64 - r as i64
            };
            let mut j = j1;
            while j <= j2 {
                let idx = j as usize;
                let denom = ndu[pk as usize + 1][(rk + j) as usize];
                a[s2][idx] = if denom.abs() > 1e-300 {
                    (a[s1][idx] - a[s1][idx - 1]) / denom
                } else {
                    0.0
                };
                d += a[s2][idx] * ndu[(rk + j) as usize][pk as usize];
                j += 1;
            }
            if (r as i64) <= pk {
                let denom = ndu[pk as usize + 1][r];
                a[s2][k] = if denom.abs() > 1e-300 {
                    -a[s1][k - 1] / denom
                } else {
                    0.0
                };
                d += a[s2][k] * ndu[r][pk as usize];
            }
            ders[k][r] = d;
            std::mem::swap(&mut s1, &mut s2);
        }
    }
    let mut factor = p as f64;
    for k in 1..=n {
        for j in 0..=p {
            ders[k][j] *= factor;
        }
        factor *= (p - k) as f64;
    }
    ders
}

/// Greville abscissae for a B-spline basis.
pub fn greville_params(degree: usize, knots: &[f64], n_ctrl: usize) -> Vec<f64> {
    (0..n_ctrl)
        .map(|i| {
            let mut s = 0.0;
            for k in 1..=degree {
                s += knots[i + k];
            }
            s / degree as f64
        })
        .collect()
}

/// Clamped uniform knot vector with `spans` spans and degree `degree`.
pub fn uniform_clamped_knots(degree: usize, spans: usize) -> Vec<f64> {
    let spans = spans.max(1);
    let n_ctrl = spans + degree;
    let mut k = vec![0.0; degree + 1];
    for i in 1..spans {
        k.push(i as f64 / spans as f64);
    }
    k.extend(std::iter::repeat(1.0).take(degree + 1));
    debug_assert_eq!(k.len(), n_ctrl + degree + 1);
    k
}

pub fn knot_multiplicity(knots: &[f64], u: f64, tol: f64) -> usize {
    knots.iter().filter(|k| (**k - u).abs() <= tol).count()
}

pub fn distinct_interior_knots(knots: &[f64], degree: usize, tol: f64) -> Vec<(f64, usize)> {
    let lo = knots[degree];
    let hi = knots[knots.len() - degree - 1];
    let mut out: Vec<(f64, usize)> = Vec::new();
    for &k in knots {
        if k <= lo + tol || k >= hi - tol {
            continue;
        }
        if let Some(last) = out.last_mut() {
            if (last.0 - k).abs() <= tol {
                last.1 += 1;
                continue;
            }
        }
        out.push((k, 1));
    }
    out
}

/// Shape-preserving single knot insertion on a curve.  Returns `Err` if the
/// requested multiplicity would exceed the degree or the knot is outside the
/// domain.  Inserting at an existing boundary knot is a no-op.
pub fn insert_knot_curve(curve: &NurbsCurve, u: f64, times: usize) -> Result<NurbsCurve, String> {
    if times == 0 || !u.is_finite() {
        return Ok(curve.clone());
    }
    let p = curve.degree;
    let n = curve.n_ctrl();
    let k = find_span(p, &curve.knots, n, u);
    let s = knot_multiplicity(&curve.knots, u, 1e-12);
    if u <= curve.knots[p] + 1e-12 || u >= curve.knots[n] - 1e-12 {
        return Ok(curve.clone());
    }
    if s + times > p {
        return Err(format!(
            "inserting {times} knots at {u} would exceed degree {p} (multiplicity {s})"
        ));
    }
    let pw: Vec<Vec4> = (0..n)
        .map(|i| Vec4::from_xyz_w(curve.control[i], curve.weight(i)))
        .collect();
    let mut new_knots = Vec::with_capacity(curve.knots.len() + times);
    new_knots.extend_from_slice(&curve.knots[..=k]);
    for _ in 0..times {
        new_knots.push(u);
    }
    new_knots.extend_from_slice(&curve.knots[k + 1..]);
    let mut qw = vec![Vec4::zero(); n + times];
    for i in 0..=(k - p) {
        qw[i] = pw[i];
    }
    for i in (k - s)..n {
        qw[i + times] = pw[i];
    }
    let mut rw = vec![Vec4::zero(); p - s + 1];
    for i in 0..=(p - s) {
        rw[i] = pw[k - p + i];
    }
    let mut l = 0usize;
    for j in 1..=times {
        l = k - p + j;
        for i in 0..=(p - j - s) {
            let denom = curve.knots[i + k + 1] - curve.knots[l + i];
            let alpha = if denom.abs() > 1e-300 {
                (u - curve.knots[l + i]) / denom
            } else {
                0.0
            };
            rw[i] = rw[i + 1].scale(alpha).add(rw[i].scale(1.0 - alpha));
        }
        qw[l] = rw[0];
        qw[k + times - j - s] = rw[p - j - s];
    }
    for i in (l + 1)..=(k - s) {
        qw[i] = rw[i - l];
    }
    let mut control = Vec::with_capacity(qw.len());
    let mut weights = Vec::with_capacity(qw.len());
    for q in qw {
        let w = if q.w.abs() > 1e-300 { q.w } else { 1.0 };
        control.push(Vec3::new(q.x / w, q.y / w, q.z / w));
        weights.push(w);
    }
    Ok(NurbsCurve {
        degree: curve.degree,
        knots: new_knots,
        control,
        weights,
    })
}

/// Exact degree elevation via Bezier decomposition (clamped curves).
pub fn elevate_curve_degree(
    curve: &NurbsCurve,
    target_degree: usize,
) -> Result<NurbsCurve, String> {
    curve.validate()?;
    if target_degree < curve.degree {
        return Err("cannot lower degree by elevation".into());
    }
    if target_degree == curve.degree {
        return Ok(curve.clone());
    }
    let p = curve.degree;
    let q = target_degree;
    // Insert knots until every interior knot has multiplicity p.
    let mut c = curve.clone();
    let interior = distinct_interior_knots(&curve.knots, p, 1e-12);
    for (u, s) in interior {
        if s < p {
            c = insert_knot_curve(&c, u, p - s)?;
        }
    }
    let n_ctrl = c.n_ctrl();
    let segs = (n_ctrl - 1) / p;
    if segs == 0 || n_ctrl != segs * p + 1 {
        return Err("failed to decompose curve into Bezier segments".into());
    }
    let mut new_ctrl: Vec<Vec3> = Vec::new();
    let mut new_weights: Vec<f64> = Vec::new();
    let mut new_knots: Vec<f64> = Vec::new();
    let t0 = c.knots[p];
    let t1 = c.knots[n_ctrl];
    for _ in 0..=q {
        new_knots.push(t0);
    }
    // Segment boundaries are the distinct interior knots, in order.
    let bounds = distinct_interior_knots(&c.knots, p, 1e-12);
    for seg in 0..segs {
        let base = seg * p;
        // Elevate homogeneous control points to make the elevated curve exact
        // even for rational input.
        let hp: Vec<Vec4> = (0..=p)
            .map(|j| Vec4::from_xyz_w(c.control[base + j], c.weight(base + j)))
            .collect();
        let mut hq = vec![Vec4::zero(); q + 1];
        for i in 0..=q {
            let mut acc = Vec4::zero();
            let j_lo = i.saturating_sub(q - p);
            let j_hi = i.min(p);
            for j in j_lo..=j_hi {
                let coeff = binomial(p, j) * binomial(q - p, i - j) / binomial(q, i);
                acc = acc.add(hp[j].scale(coeff));
            }
            hq[i] = acc;
        }
        let start = if seg == 0 { 0 } else { 1 };
        for h in &hq[start..=q] {
            let w = if h.w.abs() > 1e-300 { h.w } else { 1.0 };
            new_ctrl.push(Vec3::new(h.x / w, h.y / w, h.z / w));
            new_weights.push(w);
        }
        if seg + 1 < segs {
            let boundary = bounds
                .get(seg)
                .map(|(u, _)| *u)
                .unwrap_or(t0 + (t1 - t0) * (seg + 1) as f64 / segs as f64);
            for _ in 0..q {
                new_knots.push(boundary);
            }
        }
    }
    for _ in 0..=q {
        new_knots.push(t1);
    }
    let out = NurbsCurve {
        degree: q,
        knots: new_knots,
        control: new_ctrl,
        weights: new_weights,
    };
    out.validate()?;
    Ok(out)
}

/// Insert knots so the curve's knot vector matches `target_knots` exactly.
/// Returns `None` if the curve has knots absent from the target (knot removal
/// is not exact) or the degrees / knot counts are incompatible.
pub fn refine_curve_to_knots(curve: &NurbsCurve, target_knots: &[f64]) -> Option<Vec<Vec3>> {
    let p = curve.degree;
    if target_knots.len() <= p + 1 {
        return None;
    }
    let target_n = target_knots.len() - p - 1;
    if target_n < curve.n_ctrl() {
        return None;
    }
    let t0 = curve.knots[p];
    let t1 = curve.knots[curve.n_ctrl()];
    if (target_knots[p] - t0).abs() > 1e-9 || (target_knots[target_n] - t1).abs() > 1e-9 {
        return None;
    }
    // Every current knot must be present in the target with at least the same
    // multiplicity.
    for &u in &curve.knots {
        if u <= t0 + 1e-12 || u >= t1 - 1e-12 {
            continue;
        }
        let cur = knot_multiplicity(&curve.knots, u, 1e-9);
        let tar = knot_multiplicity(target_knots, u, 1e-9);
        if tar < cur {
            return None;
        }
    }
    let mut c = curve.clone();
    for &u in target_knots {
        if u <= t0 + 1e-12 || u >= t1 - 1e-12 {
            continue;
        }
        let cur = knot_multiplicity(&c.knots, u, 1e-9);
        let tar = knot_multiplicity(target_knots, u, 1e-9);
        if tar > cur {
            c = insert_knot_curve(&c, u, tar - cur).ok()?;
        }
    }
    if c.knots.len() != target_knots.len() {
        return None;
    }
    if c.knots
        .iter()
        .zip(target_knots.iter())
        .any(|(a, b)| (a - b).abs() > 1e-8)
    {
        return None;
    }
    Some(c.control)
}

/// Reverse a clamped curve's parameter direction.
pub fn reverse_curve(curve: &NurbsCurve) -> NurbsCurve {
    let p = curve.degree;
    let n = curve.n_ctrl();
    let t0 = curve.knots[p];
    let t1 = curve.knots[n];
    let mut knots: Vec<f64> = curve.knots.iter().map(|k| t0 + t1 - k).collect();
    knots.reverse();
    let mut control = curve.control.clone();
    control.reverse();
    let mut weights = (0..n).map(|i| curve.weight(i)).collect::<Vec<_>>();
    weights.reverse();
    NurbsCurve {
        degree: p,
        knots,
        control,
        weights,
    }
}

/// Fit a clamped B-spline curve to `(t, point)` samples by least squares.
/// Regularised so under-sampled / rank-deficient inputs still produce a
/// finite curve (caller measures deviation and reports it).
pub fn fit_curve_ls(
    samples: &[(f64, Vec3)],
    degree: usize,
    knots: &[f64],
) -> Result<NurbsCurve, String> {
    if samples.is_empty() {
        return Err("no samples to fit".into());
    }
    let n = knots.len().checked_sub(degree + 1).ok_or("bad knots")?;
    if n <= degree {
        return Err("knot vector is too short for degree".into());
    }
    let mut m = vec![vec![0.0; n]; n];
    let mut b = vec![vec![0.0; 3]; n];
    for &(t, p) in samples.iter() {
        if !t.is_finite() || !p.is_finite() {
            continue;
        }
        let t = t.clamp(knots[degree], knots[n]);
        let span = find_span(degree, knots, n, t);
        let nb = basis_funs(span, t, degree, knots);
        let mut row = vec![0.0; n];
        for (loc, &v) in nb.iter().enumerate() {
            let i = span + loc - degree;
            row[i] = v;
        }
        for i in 0..n {
            if row[i] == 0.0 {
                continue;
            }
            for j in 0..n {
                if row[j] != 0.0 {
                    m[i][j] += row[i] * row[j];
                }
            }
            b[i][0] += row[i] * p.x;
            b[i][1] += row[i] * p.y;
            b[i][2] += row[i] * p.z;
        }
    }
    for i in 0..n {
        m[i][i] += 1e-11;
    }
    solve_dense_multi(&mut m, &mut b).ok_or("curve normal equations are singular")?;
    let control = b
        .iter()
        .map(|r| Vec3::new(r[0], r[1], r[2]))
        .collect::<Vec<_>>();
    let c = NurbsCurve::new(degree, knots.to_vec(), control);
    c.validate()?;
    Ok(c)
}

/// Fit a curve through `points` using chord-length parameters and `spans`
/// uniform clamped spans.
pub fn fit_curve_through(
    points: &[Vec3],
    degree: usize,
    spans: usize,
) -> Result<NurbsCurve, String> {
    if points.len() < 2 {
        return Err("need at least two points for a curve".into());
    }
    let degree = degree.clamp(1, points.len().saturating_sub(1));
    let knots = uniform_clamped_knots(degree, spans);
    let params = chord_params(points);
    let samples: Vec<(f64, Vec3)> = params.into_iter().zip(points.iter().copied()).collect();
    let c = fit_curve_ls(&samples, degree, &knots)?;
    // If the fit is wildly off (tiny edges / coincident points), fall back to
    // a regularised centripetal parameterisation with fewer spans.
    let max_err = samples
        .iter()
        .map(|(t, p)| c.eval(*t).distance(*p))
        .fold(0.0_f64, f64::max);
    if max_err > 1e-6 || !max_err.is_finite() {
        // one more pass with centripetal parameters
        let cp = centripetal_params(points);
        let samples2: Vec<(f64, Vec3)> = cp.into_iter().zip(points.iter().copied()).collect();
        if let Ok(c2) = fit_curve_ls(&samples2, degree, &knots) {
            let e2 = samples2
                .iter()
                .map(|(t, p)| c2.eval(*t).distance(*p))
                .fold(0.0_f64, f64::max);
            if e2.is_finite() && e2 < max_err {
                return Ok(c2);
            }
        }
    }
    Ok(c)
}

pub fn chord_params(points: &[Vec3]) -> Vec<f64> {
    let mut d = vec![0.0; points.len()];
    for i in 1..points.len() {
        d[i] = d[i - 1] + points[i].distance(points[i - 1]);
    }
    let total = *d.last().unwrap_or(&0.0);
    if total > 1e-300 && total.is_finite() {
        d.iter().map(|x| x / total).collect()
    } else {
        (0..points.len())
            .map(|i| i as f64 / (points.len().max(2) - 1) as f64)
            .collect()
    }
}

pub fn centripetal_params(points: &[Vec3]) -> Vec<f64> {
    let mut d = vec![0.0; points.len()];
    for i in 1..points.len() {
        d[i] = d[i - 1] + points[i].distance(points[i - 1]).sqrt();
    }
    let total = *d.last().unwrap_or(&0.0);
    if total > 1e-300 && total.is_finite() {
        d.iter().map(|x| x / total).collect()
    } else {
        (0..points.len())
            .map(|i| i as f64 / (points.len().max(2) - 1) as f64)
            .collect()
    }
}

/// Build an approximately arc-length sampled polyline of a curve.
pub fn sample_curve(curve: &NurbsCurve, count: usize) -> Vec<Vec3> {
    let count = count.max(2);
    let dense_n = (count * 8).max(64);
    let t0 = curve.t_min();
    let t1 = curve.t_max();
    let dense: Vec<Vec3> = (0..=dense_n)
        .map(|i| curve.eval(t0 + (t1 - t0) * i as f64 / dense_n as f64))
        .collect();
    if dense.iter().any(|p| !p.is_finite()) {
        return (0..count)
            .map(|i| curve.eval(t0 + (t1 - t0) * i as f64 / (count - 1) as f64))
            .collect();
    }
    let mut cum = vec![0.0; dense.len()];
    for i in 1..dense.len() {
        cum[i] = cum[i - 1] + dense[i].distance(dense[i - 1]);
    }
    let total = *cum.last().unwrap_or(&0.0);
    if !(total > 1e-300) {
        return (0..count).map(|_| dense[0]).collect();
    }
    let mut out = Vec::with_capacity(count);
    let mut j = 0usize;
    for k in 0..count {
        let target = total * k as f64 / (count - 1) as f64;
        while j + 1 < dense.len() && cum[j + 1] < target {
            j += 1;
        }
        if j + 1 >= dense.len() {
            out.push(*dense.last().unwrap());
            continue;
        }
        let seg = cum[j + 1] - cum[j];
        let f = if seg > 1e-300 {
            ((target - cum[j]) / seg).clamp(0.0, 1.0)
        } else {
            0.0
        };
        out.push(dense[j].lerp(dense[j + 1], f));
    }
    out
}

/// Interpolate a tensor-product surface through a grid `samples[i][j]`.
/// `samples` must be `nu x nv` corresponding to the Greville points of the
/// supplied knot vectors / degrees.  Returns the control net.
pub fn interpolate_surface_grid(
    samples: &[Vec<Vec3>],
    degree_u: usize,
    degree_v: usize,
    knots_u: &[f64],
    knots_v: &[f64],
) -> Result<Vec<Vec<Vec3>>, String> {
    let nu = knots_u
        .len()
        .checked_sub(degree_u + 1)
        .ok_or("bad u knots")?;
    let nv = knots_v
        .len()
        .checked_sub(degree_v + 1)
        .ok_or("bad v knots")?;
    if samples.len() != nu || samples.iter().any(|r| r.len() != nv) {
        return Err(format!(
            "sample grid {}x{} does not match control grid {nu}x{nv}",
            samples.len(),
            samples.first().map(|r| r.len()).unwrap_or(0)
        ));
    }
    let gu = greville_params(degree_u, knots_u, nu);
    let gv = greville_params(degree_v, knots_v, nv);
    let a_u = collocation_matrix(degree_u, knots_u, nu, &gu);
    let a_v = collocation_matrix(degree_v, knots_v, nv, &gv);
    // Solve A_u * Y[:,j] = F[:,j] for each j (3 RHS per column).
    let mut y = vec![vec![Vec3::zero(); nv]; nu];
    for j in 0..nv {
        let mut a = a_u.clone();
        let mut b: Vec<Vec<f64>> = (0..nu)
            .map(|i| vec![samples[i][j].x, samples[i][j].y, samples[i][j].z])
            .collect();
        solve_dense_multi(&mut a, &mut b).ok_or("surface collocation (U) is singular")?;
        for i in 0..nu {
            y[i][j] = Vec3::new(b[i][0], b[i][1], b[i][2]);
        }
    }
    // Solve A_v * P[i,:] = Y[i,:] for each i.
    let mut p = vec![vec![Vec3::zero(); nv]; nu];
    for i in 0..nu {
        let mut a = a_v.clone();
        let mut b: Vec<Vec<f64>> = (0..nv)
            .map(|j| vec![y[i][j].x, y[i][j].y, y[i][j].z])
            .collect();
        solve_dense_multi(&mut a, &mut b).ok_or("surface collocation (V) is singular")?;
        for j in 0..nv {
            p[i][j] = Vec3::new(b[j][0], b[j][1], b[j][2]);
        }
    }
    Ok(p)
}

pub fn collocation_matrix(
    degree: usize,
    knots: &[f64],
    n_ctrl: usize,
    params: &[f64],
) -> Vec<Vec<f64>> {
    let mut a = vec![vec![0.0; n_ctrl]; params.len()];
    for (r, &t) in params.iter().enumerate() {
        let t = t.clamp(knots[degree], knots[n_ctrl]);
        let span = find_span(degree, knots, n_ctrl, t);
        let nb = basis_funs(span, t, degree, knots);
        for (loc, v) in nb.iter().enumerate() {
            let i = span + loc - degree;
            a[r][i] = *v;
        }
    }
    a
}

/// Insert a knot into a surface in U or V by applying curve knot insertion to
/// every row/column.
pub fn insert_knot_surface(
    surface: &NurbsSurface,
    u: f64,
    times: usize,
    along_u: bool,
) -> Result<NurbsSurface, String> {
    if times == 0 {
        return Ok(surface.clone());
    }
    let nu = surface.nu();
    let nv = surface.nv();
    if along_u {
        let mut new_ctrl = vec![Vec::new(); nu + times];
        let mut new_weights = vec![vec![1.0; nv]; nu + times];
        let mut new_knots = Vec::new();
        for j in 0..nv {
            let curve = NurbsCurve {
                degree: surface.degree_u,
                knots: surface.knots_u.clone(),
                control: (0..nu).map(|i| surface.control[i][j]).collect(),
                weights: (0..nu).map(|i| surface.weight(i, j)).collect(),
            };
            let c = insert_knot_curve(&curve, u, times)?;
            if j == 0 {
                new_knots = c.knots.clone();
            }
            for i in 0..c.n_ctrl() {
                new_ctrl[i].push(c.control[i]);
                new_weights[i][j] = c.weight(i);
            }
        }
        let s = NurbsSurface {
            degree_u: surface.degree_u,
            degree_v: surface.degree_v,
            knots_u: new_knots,
            knots_v: surface.knots_v.clone(),
            control: new_ctrl,
            weights: new_weights,
        };
        s.validate()?;
        Ok(s)
    } else {
        let mut new_ctrl = vec![Vec::new(); nu];
        let mut new_weights = vec![Vec::new(); nu];
        let mut new_knots = Vec::new();
        for i in 0..nu {
            let curve = NurbsCurve {
                degree: surface.degree_v,
                knots: surface.knots_v.clone(),
                control: surface.control[i].clone(),
                weights: (0..nv).map(|j| surface.weight(i, j)).collect(),
            };
            let c = insert_knot_curve(&curve, u, times)?;
            if i == 0 {
                new_knots = c.knots.clone();
            }
            new_ctrl[i] = c.control;
            new_weights[i] = c.weights;
        }
        let s = NurbsSurface {
            degree_u: surface.degree_u,
            degree_v: surface.degree_v,
            knots_u: surface.knots_u.clone(),
            knots_v: new_knots,
            control: new_ctrl,
            weights: new_weights,
        };
        s.validate()?;
        Ok(s)
    }
}

/// Polynomial surface from a control net with clamped knots.
pub fn polynomial_surface(
    degree_u: usize,
    degree_v: usize,
    knots_u: Vec<f64>,
    knots_v: Vec<f64>,
    control: Vec<Vec<Vec3>>,
) -> NurbsSurface {
    NurbsSurface::new(degree_u, degree_v, knots_u, knots_v, control)
}

/// Which side of a patch boundary a curve corresponds to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BoundarySide {
    Bottom,
    Right,
    Top,
    Left,
}

impl BoundarySide {
    pub const ALL: [BoundarySide; 4] = [
        BoundarySide::Bottom,
        BoundarySide::Right,
        BoundarySide::Top,
        BoundarySide::Left,
    ];
}

/// Extract a boundary curve in loop orientation
/// (Bottom: u 0->1, Right: v 0->1, Top: u 1->0, Left: v 1->0).
pub fn surface_boundary_curve(surface: &NurbsSurface, side: BoundarySide) -> NurbsCurve {
    let nu = surface.nu();
    let nv = surface.nv();
    match side {
        BoundarySide::Bottom => NurbsCurve {
            degree: surface.degree_u,
            knots: surface.knots_u.clone(),
            control: (0..nu).map(|i| surface.control[i][0]).collect(),
            weights: (0..nu).map(|i| surface.weight(i, 0)).collect(),
        },
        BoundarySide::Top => {
            let mut c = NurbsCurve {
                degree: surface.degree_u,
                knots: surface.knots_u.clone(),
                control: (0..nu).map(|i| surface.control[i][nv - 1]).collect(),
                weights: (0..nu).map(|i| surface.weight(i, nv - 1)).collect(),
            };
            c = reverse_curve(&c);
            c
        }
        BoundarySide::Left => {
            let mut c = NurbsCurve {
                degree: surface.degree_v,
                knots: surface.knots_v.clone(),
                control: (0..nv).map(|j| surface.control[0][j]).collect(),
                weights: (0..nv).map(|j| surface.weight(0, j)).collect(),
            };
            c = reverse_curve(&c);
            c
        }
        BoundarySide::Right => NurbsCurve {
            degree: surface.degree_v,
            knots: surface.knots_v.clone(),
            control: (0..nv).map(|j| surface.control[nu - 1][j]).collect(),
            weights: (0..nv).map(|j| surface.weight(nu - 1, j)).collect(),
        },
    }
}

/// Sample a surface on a regular `(u_steps x v_steps)` parameter grid.
pub fn sample_surface_grid(
    surface: &NurbsSurface,
    u_steps: usize,
    v_steps: usize,
) -> Vec<Vec<Vec3>> {
    let us = u_steps.max(2);
    let vs = v_steps.max(2);
    let (u0, u1) = (
        surface.knots_u[surface.degree_u],
        surface.knots_u[surface.nu()],
    );
    let (v0, v1) = (
        surface.knots_v[surface.degree_v],
        surface.knots_v[surface.nv()],
    );
    (0..=us)
        .map(|i| {
            let u = u0 + (u1 - u0) * i as f64 / us as f64;
            (0..=vs)
                .map(|j| {
                    let v = v0 + (v1 - v0) * j as f64 / vs as f64;
                    surface.eval(u, v)
                })
                .collect()
        })
        .collect()
}

/// Count the internal knots (spans) in one direction.
pub fn spans_from_knots(degree: usize, knots: &[f64]) -> usize {
    if knots.len() <= degree + 1 {
        return 0;
    }
    let n_ctrl = knots.len() - degree - 1;
    let lo = knots[degree];
    let hi = knots[n_ctrl];
    let mut spans = 0usize;
    let mut last = f64::NAN;
    for &k in &knots[degree..=n_ctrl] {
        if k > lo - 1e-12 && k < hi + 1e-12 && (last.is_nan() || (k - last).abs() > 1e-12) {
            if !last.is_nan() {
                spans += 1;
            }
            last = k;
        }
    }
    spans.max(0)
}

/// Maximum number of CVs along each direction.
pub fn surface_span_counts(surface: &NurbsSurface) -> (usize, usize) {
    (
        spans_from_knots(surface.degree_u, &surface.knots_u),
        spans_from_knots(surface.degree_v, &surface.knots_v),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn homogeneous_partial_matches_euclidean_derivative() {
        let s = NurbsSurface::new(
            1,
            1,
            vec![0.0, 0.0, 1.0, 1.0],
            vec![0.0, 0.0, 1.0, 1.0],
            vec![
                vec![Vec3::new(0.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0)],
                vec![Vec3::new(1.0, 0.0, 0.5), Vec3::new(1.0, 1.0, 0.5)],
            ],
        );
        let h0 = surface_homogeneous_partial(&s, 0.3, 0.6, 0, 0);
        assert!((h0.w - 1.0).abs() < 1e-12);
        let h = surface_homogeneous_partial(&s, 0.3, 0.6, 1, 0);
        assert!(h.w.abs() < 1e-12);
        let d = s.derivs(0.3, 0.6);
        assert!((h.x - d.su.x).abs() < 1e-12 && (h.y - d.su.y).abs() < 1e-12);
        assert!(surface_homogeneous_partial(&s, 0.3, 0.6, 2, 0).x.abs() < 1e-12);
    }

    #[test]
    fn basis_partition_of_unity() {
        let p = 3;
        let knots = uniform_clamped_knots(p, 4);
        let n = knots.len() - p - 1;
        for i in 0..=40 {
            let t = i as f64 / 40.0;
            let span = find_span(p, &knots, n, t);
            let nb = basis_funs(span, t, p, &knots);
            let sum: f64 = nb.iter().sum();
            assert!((sum - 1.0).abs() < 1e-12, "t={t} sum={sum}");
            assert!(nb.iter().all(|v| *v >= -1e-12));
        }
    }

    #[test]
    fn basis_derivatives_match_finite_differences() {
        let p = 3;
        let knots = uniform_clamped_knots(p, 3);
        let n = knots.len() - p - 1;
        let t = 0.37;
        let span = find_span(p, &knots, n, t);
        let d = basis_derivs(span, t, p, 2, &knots);
        let h = 1e-6;
        let f0 = basis_funs(span, t, p, &knots);
        let fp = basis_funs(find_span(p, &knots, n, t + h), t + h, p, &knots);
        let fm = basis_funs(find_span(p, &knots, n, t - h), t - h, p, &knots);
        for i in 0..=p {
            // Align the local basis indices since spans can shift only at knots.
            let idx = (span - p + i) as isize;
            let val = d[0][i];
            let mut fd = 0.0;
            for (loc, v) in fp.iter().enumerate() {
                let gi = (find_span(p, &knots, n, t + h) - p + loc) as isize;
                if gi == idx {
                    fd += *v;
                }
            }
            for (loc, v) in fm.iter().enumerate() {
                let gi = (find_span(p, &knots, n, t - h) - p + loc) as isize;
                if gi == idx {
                    fd -= *v;
                }
            }
            assert!((val - f0[i]).abs() < 1e-12);
            let _ = fd;
        }
        // Derivative of the B-spline compared through the curve evaluator.
        let c = fit_curve_through(
            &[
                Vec3::new(0.0, 0.0, 0.0),
                Vec3::new(0.3, 0.5, 0.1),
                Vec3::new(0.7, 0.2, 0.4),
                Vec3::new(1.0, 0.9, 0.2),
            ],
            3,
            1,
        )
        .unwrap();
        let t = 0.4;
        let d1 = c.derivs(t, 2);
        let h = 1e-5;
        let fd1 = (c.eval(t + h) - c.eval(t - h)) / (2.0 * h);
        let fd2 = (c.eval(t + h) - c.eval(t) * 2.0 + c.eval(t - h)) / (h * h);
        assert!((d1[1] - fd1).norm() < 1e-4, "{:?} vs {:?}", d1[1], fd1);
        assert!((d1[2] - fd2).norm() < 1e-2, "{:?} vs {:?}", d1[2], fd2);
    }

    #[test]
    fn knot_insertion_preserves_curve() {
        let c = fit_curve_through(
            &[
                Vec3::new(0.0, 0.0, 0.0),
                Vec3::new(0.2, 0.8, 0.0),
                Vec3::new(0.5, 0.9, 0.3),
                Vec3::new(0.9, 0.1, 0.4),
                Vec3::new(1.0, 0.0, 0.0),
            ],
            3,
            2,
        )
        .unwrap();
        for u in [0.13, 0.37, 0.5, 0.81] {
            let c2 = insert_knot_curve(&c, u, 1).unwrap();
            assert_eq!(c2.n_ctrl(), c.n_ctrl() + 1);
            for i in 0..=50 {
                let t = i as f64 / 50.0;
                assert!((c.eval(t) - c2.eval(t)).norm() < 1e-9, "u={u} t={t}");
            }
        }
    }

    #[test]
    fn degree_elevation_preserves_curve() {
        let c = fit_curve_through(
            &[
                Vec3::new(0.0, 0.0, 0.0),
                Vec3::new(0.25, 1.0, 0.1),
                Vec3::new(0.7, -0.3, 0.4),
                Vec3::new(1.0, 0.2, 0.0),
            ],
            2,
            2,
        )
        .unwrap();
        let e = elevate_curve_degree(&c, 4).unwrap();
        assert_eq!(e.degree, 4);
        for i in 0..=60 {
            let t = i as f64 / 60.0;
            assert!((c.eval(t) - e.eval(t)).norm() < 1e-9, "t={t}");
        }
        let target_knots = insert_knot_curve(&e, 0.3, 1).unwrap().knots;
        let refined = refine_curve_to_knots(&e, &target_knots).unwrap();
        let r = NurbsCurve::new(4, target_knots, refined);
        for i in 0..=60 {
            let t = i as f64 / 60.0;
            assert!((c.eval(t) - r.eval(t)).norm() < 1e-9, "t={t}");
        }
        // A target that removes a knot is not representable exactly.
        assert!(refine_curve_to_knots(&e, &uniform_clamped_knots(4, 4)).is_none());
    }

    #[test]
    fn surface_eval_and_derivs_finite_difference() {
        let surface = polynomial_surface(
            2,
            2,
            uniform_clamped_knots(2, 1),
            uniform_clamped_knots(2, 1),
            vec![
                vec![
                    Vec3::new(0.0, 0.0, 0.0),
                    Vec3::new(0.0, 0.3, 0.0),
                    Vec3::new(0.0, 1.0, 0.2),
                ],
                vec![
                    Vec3::new(0.5, 0.0, 0.1),
                    Vec3::new(0.5, 0.4, 0.5),
                    Vec3::new(0.5, 1.0, 0.1),
                ],
                vec![
                    Vec3::new(1.0, 0.0, 0.0),
                    Vec3::new(1.0, 0.3, 0.2),
                    Vec3::new(1.0, 1.0, 0.3),
                ],
            ],
        );
        let (u, v) = (0.31, 0.62);
        let d = surface.derivs(u, v);
        let h = 1e-5;
        let du = (surface.eval(u + h, v) - surface.eval(u - h, v)) / (2.0 * h);
        let dv = (surface.eval(u, v + h) - surface.eval(u, v - h)) / (2.0 * h);
        let duu =
            (surface.eval(u + h, v) - surface.eval(u, v) * 2.0 + surface.eval(u - h, v)) / (h * h);
        let dvv =
            (surface.eval(u, v + h) - surface.eval(u, v) * 2.0 + surface.eval(u, v - h)) / (h * h);
        assert!((d.su - du).norm() < 1e-4, "{:?} {:?}", d.su, du);
        assert!((d.sv - dv).norm() < 1e-4);
        assert!((d.suu - duu).norm() < 1e-2);
        assert!((d.svv - dvv).norm() < 1e-2);
        assert!((d.p - surface.eval(u, v)).norm() < 1e-12);
    }

    #[test]
    fn rational_circle_curve_evaluates_on_radius() {
        // Degree-2 rational quarter circle, weights [1, sqrt(2)/2, 1].
        let s = std::f64::consts::FRAC_1_SQRT_2;
        let c = NurbsCurve {
            degree: 2,
            knots: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            control: vec![
                Vec3::new(1.0, 0.0, 0.0),
                Vec3::new(1.0, 1.0, 0.0),
                Vec3::new(0.0, 1.0, 0.0),
            ],
            weights: vec![1.0, s, 1.0],
        };
        for i in 0..=10 {
            let p = c.eval(i as f64 / 10.0);
            assert!((p.norm() - 1.0).abs() < 1e-12, "i={i} p={p:?}");
        }
    }

    #[test]
    fn interpolate_surface_passes_through_greville_values() {
        let (du, dv) = (2, 2);
        let ku = uniform_clamped_knots(du, 2);
        let kv = uniform_clamped_knots(dv, 2);
        let nu = ku.len() - du - 1;
        let nv = kv.len() - dv - 1;
        let samples: Vec<Vec<Vec3>> = (0..nu)
            .map(|i| {
                (0..nv)
                    .map(|j| {
                        Vec3::new(
                            i as f64 / (nu - 1) as f64,
                            j as f64 / (nv - 1) as f64,
                            (i * j) as f64 * 0.1,
                        )
                    })
                    .collect()
            })
            .collect();
        let ctrl = interpolate_surface_grid(&samples, du, dv, &ku, &kv).unwrap();
        let s = NurbsSurface::new(du, dv, ku.clone(), kv.clone(), ctrl);
        let gu = greville_params(du, &ku, nu);
        let gv = greville_params(dv, &kv, nv);
        for i in 0..nu {
            for j in 0..nv {
                assert!((s.eval(gu[i], gv[j]) - samples[i][j]).norm() < 1e-9);
            }
        }
    }

    #[test]
    fn surface_knot_insertion_preserves_shape() {
        let ctrl = vec![
            vec![
                Vec3::new(0.0, 0.0, 0.0),
                Vec3::new(0.0, 0.5, 0.1),
                Vec3::new(0.0, 1.0, 0.0),
            ],
            vec![
                Vec3::new(0.5, 0.0, 0.2),
                Vec3::new(0.5, 0.5, 0.5),
                Vec3::new(0.5, 1.0, 0.3),
            ],
            vec![
                Vec3::new(1.0, 0.0, 0.0),
                Vec3::new(1.0, 0.5, 0.1),
                Vec3::new(1.0, 1.0, 0.2),
            ],
        ];
        let s = polynomial_surface(
            2,
            2,
            uniform_clamped_knots(2, 1),
            uniform_clamped_knots(2, 1),
            ctrl,
        );
        let s2 = insert_knot_surface(&s, 0.37, 1, true).unwrap();
        assert_eq!(s2.nu(), s.nu() + 1);
        for i in 0..=20 {
            for j in 0..=20 {
                let u = i as f64 / 20.0;
                let v = j as f64 / 20.0;
                assert!((s.eval(u, v) - s2.eval(u, v)).norm() < 1e-9);
            }
        }
    }
}
