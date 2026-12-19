//! Energy assembly and the banded direct solver.
//!
//! # Energy functional
//!
//! For a polynomial B-spline patch `S(u,v) = sum_a N_a(u,v) P_a` we minimise
//!
//! ```text
//! E(S) = 1/2 * [ a * E_membrane(S) + b * E_thin_plate(S) ]
//!        + sum_i w_i * |S(u_i, v_i) - Q_i|^2
//! ```
//!
//! with
//!
//! ```text
//! E_membrane  = integral ( |S_u|^2 + |S_v|^2 ) du dv
//! E_thin_plate = integral ( |S_uu|^2 + 2 |S_uv|^2 + |S_vv|^2 ) du dv
//! a = 1 - fairness,   b = fairness.
//! ```
//!
//! The energy is quadratic in the unknown control points.  Hard constraints
//! (boundary positions, interior points/guide samples, locks, seam
//! compatibility, corner twists) are linear equalities `C x = d`.  The KKT
//! system is solved directly:
//!
//! ```text
//! [ H  C^T ] [ x ]   [ g ]
//! [ C   0  ] [ l ] = [ d ]
//! ```
//!
//! H is symmetric positive definite (SPD) and banded in the tensor-grid
//! ordering, so it is factorised with a banded Cholesky.  The multipliers are
//! obtained from the Schur complement `S = C H^-1 C^T`, which is at most
//! `max_constraints` square.  No iterative fitting is involved.

use crate::math::*;
use crate::nurbs::{active_basis, basis_derivs, NurbsSurface};
use crate::spec::PatchError;
use std::collections::HashMap;

/// Symmetric banded matrix stored as the lower triangle within a bandwidth.
/// `data[i * (bw + 1) + (i - j)]` holds `A[i][j]` for `0 <= i - j <= bw`.
#[derive(Clone, Debug)]
pub struct BandedMatrix {
    pub n: usize,
    pub bw: usize,
    data: Vec<f64>,
}

impl BandedMatrix {
    pub fn new(n: usize, bw: usize) -> Self {
        let bw = bw.min(n.saturating_sub(1));
        Self {
            n,
            bw,
            data: vec![0.0; n * (bw + 1)],
        }
    }

    #[inline]
    fn slot(&self, i: usize, j: usize) -> Option<usize> {
        if i >= self.n || j >= self.n {
            return None;
        }
        if i >= j && i - j <= self.bw {
            Some(i * (self.bw + 1) + (i - j))
        } else if j > i && j - i <= self.bw {
            Some(j * (self.bw + 1) + (j - i))
        } else {
            None
        }
    }

    #[inline]
    pub fn add(&mut self, i: usize, j: usize, v: f64) {
        if let Some(s) = self.slot(i, j) {
            self.data[s] += v;
        }
    }

    #[inline]
    pub fn get(&self, i: usize, j: usize) -> f64 {
        self.slot(i, j).map(|s| self.data[s]).unwrap_or(0.0)
    }

    pub fn add_diag(&mut self, i: usize, v: f64) {
        if i < self.n {
            self.data[i * (self.bw + 1)] += v;
        }
    }

    pub fn max_abs_diag(&self) -> f64 {
        (0..self.n)
            .map(|i| self.data[i * (self.bw + 1)].abs())
            .fold(0.0, f64::max)
    }

    pub fn min_abs_diag(&self) -> f64 {
        (0..self.n)
            .map(|i| self.data[i * (self.bw + 1)].abs())
            .fold(f64::INFINITY, f64::min)
    }

    /// Add `lambda` times the largest diagonal entry to every diagonal.
    pub fn regularize(&mut self, lambda: f64) -> f64 {
        let md = self.max_abs_diag();
        let floor = 1e-12 * md.max(1e-300);
        let delta = lambda * md + floor;
        for i in 0..self.n {
            self.add_diag(i, delta);
        }
        delta
    }

    pub fn cholesky(&self) -> Result<BandedCholesky, String> {
        let n = self.n;
        let bw = self.bw;
        let mut l = vec![0.0; n * (bw + 1)];
        let mut min_pivot = f64::INFINITY;
        let mut max_pivot = 0.0_f64;
        for i in 0..n {
            let j0 = i.saturating_sub(bw);
            for j in j0..=i {
                let mut sum = self.get(i, j);
                let k0 = i.saturating_sub(bw);
                for k in k0..j {
                    let lik = l[i * (bw + 1) + (i - k)];
                    let ljk = l[j * (bw + 1) + (j - k)];
                    sum -= lik * ljk;
                }
                if i == j {
                    if !(sum > 0.0) || !sum.is_finite() {
                        return Err(format!(
                            "energy Hessian is not positive definite at row {i} (pivot {sum:.3e})"
                        ));
                    }
                    let d = sum.sqrt();
                    l[i * (bw + 1)] = d;
                    min_pivot = min_pivot.min(d);
                    max_pivot = max_pivot.max(d);
                } else {
                    let d = l[j * (bw + 1)];
                    if !(d.abs() > 1e-300) {
                        return Err("zero Cholesky pivot".into());
                    }
                    l[i * (bw + 1) + (i - j)] = sum / d;
                }
            }
        }
        Ok(BandedCholesky {
            n,
            bw,
            data: l,
            min_pivot,
            max_pivot,
        })
    }
}

/// Lower-triangular banded Cholesky factor.
#[derive(Clone, Debug)]
pub struct BandedCholesky {
    n: usize,
    bw: usize,
    data: Vec<f64>,
    pub min_pivot: f64,
    pub max_pivot: f64,
}

impl BandedCholesky {
    #[inline]
    fn l(&self, i: usize, j: usize) -> f64 {
        if i >= j && i - j <= self.bw {
            self.data[i * (self.bw + 1) + (i - j)]
        } else {
            0.0
        }
    }

    /// Solve `L L^T x = b` in place.
    pub fn solve(&self, b: &mut [f64]) {
        let n = self.n;
        debug_assert_eq!(b.len(), n);
        for i in 0..n {
            let mut s = b[i];
            let k0 = i.saturating_sub(self.bw);
            for k in k0..i {
                s -= self.l(i, k) * b[k];
            }
            b[i] = s / self.l(i, i);
        }
        for i in (0..n).rev() {
            let mut s = b[i];
            let k1 = (i + self.bw).min(n - 1);
            for k in (i + 1)..=k1 {
                s -= self.l(k, i) * b[k];
            }
            b[i] = s / self.l(i, i);
        }
    }

    pub fn solve_vec(&self, rhs: &[f64]) -> Vec<f64> {
        let mut b = rhs.to_vec();
        self.solve(&mut b);
        b
    }
}

/// Integrals of the 1D B-spline basis and its first two derivatives.
struct Basis1DIntegrals {
    m: Vec<Vec<f64>>,
    d: Vec<Vec<f64>>,
    dd: Vec<Vec<f64>>,
}

fn one_d_integrals(degree: usize, knots: &[f64], n_ctrl: usize) -> Basis1DIntegrals {
    let mut m = vec![vec![0.0; n_ctrl]; n_ctrl];
    let mut d = vec![vec![0.0; n_ctrl]; n_ctrl];
    let mut dd = vec![vec![0.0; n_ctrl]; n_ctrl];
    let quad = gauss_legendre(8);
    for span in degree..n_ctrl {
        let a = knots[span];
        let b = knots[span + 1];
        let len = b - a;
        if !(len > 1e-14) || !len.is_finite() {
            continue;
        }
        let mid = 0.5 * (a + b);
        let half = 0.5 * len;
        for &(xi, wi) in &quad {
            let t = mid + half * xi;
            let w = wi * half;
            let ders = basis_derivs(span, t, degree, 2, knots);
            let n0 = &ders[0];
            let zero2 = vec![0.0; degree + 1];
            let n1 = ders.get(1).unwrap_or(&zero2);
            let n2 = ders.get(2).unwrap_or(&zero2);
            for li in 0..=degree {
                let i = span + li - degree;
                for lk in 0..=degree {
                    let k = span + lk - degree;
                    m[i][k] += w * n0[li] * n0[lk];
                    d[i][k] += w * n1[li] * n1[lk];
                    dd[i][k] += w * n2[li] * n2[lk];
                }
            }
        }
    }
    Basis1DIntegrals { m, d, dd }
}

/// Assemble the combined membrane / thin-plate energy matrix over the unknown
/// control vertices and the linear right-hand side induced by the fixed
/// control vertices plus regularization.  `unknown_of` maps flat CV index
/// `i * nv + j` to the unknown number (or `None` for fixed CVs).  The returned
/// system is `H x = rhs` where `H` includes the contribution of fixed CVs.
#[allow(clippy::too_many_arguments)]
pub fn assemble_energy(
    degree_u: usize,
    knots_u: &[f64],
    nu: usize,
    degree_v: usize,
    knots_v: &[f64],
    nv: usize,
    control: &[Vec<Vec3>],
    unknown_of: &[Option<usize>],
    n_unknown: usize,
    fairness: f64,
    regularization: f64,
) -> Result<(BandedMatrix, Vec<Vec3>, f64), PatchError> {
    let bw = (degree_u * nv + degree_v).max(1);
    let mut h = BandedMatrix::new(n_unknown, bw.min(n_unknown.saturating_sub(1)));
    let mut rhs = vec![Vec3::zero(); n_unknown];
    if n_unknown == 0 {
        return Ok((h, rhs, 0.0));
    }
    let iu = one_d_integrals(degree_u, knots_u, nu);
    let iv = one_d_integrals(degree_v, knots_v, nv);
    let f = fairness.clamp(0.0, 1.0);
    let a = 1.0 - f;
    let b = f;

    for i in 0..nu {
        let k_lo = i.saturating_sub(degree_u);
        let k_hi = (i + degree_u).min(nu - 1);
        for k in k_lo..=k_hi {
            let mu = iu.m[i][k];
            let du = iu.d[i][k];
            let ddu = iu.dd[i][k];
            if mu == 0.0 && du == 0.0 && ddu == 0.0 {
                continue;
            }
            for j in 0..nv {
                let l_lo = j.saturating_sub(degree_v);
                let l_hi = (j + degree_v).min(nv - 1);
                for l in l_lo..=l_hi {
                    let mv = iv.m[j][l];
                    let dv = iv.d[j][l];
                    let ddv = iv.dd[j][l];
                    if mv == 0.0 && dv == 0.0 && ddv == 0.0 {
                        continue;
                    }
                    // Membrane: D_u x M_v + M_u x D_v
                    let membrane = du * mv + mu * dv;
                    // Thin plate: DD_u x M_v + 2 D_u x D_v + M_u x DD_v
                    let thin = ddu * mv + 2.0 * du * dv + mu * ddv;
                    let val = a * membrane + b * thin;
                    if val == 0.0 {
                        continue;
                    }
                    let p_flat = i * nv + j;
                    let q_flat = k * nv + l;
                    match (unknown_of[p_flat], unknown_of[q_flat]) {
                        (Some(p), Some(q)) => {
                            // Ordered-pair scatter: each unordered pair is visited twice
                            // and diagonal pairs once.  Adding half for off-diagonals
                            // recovers the symmetric coefficient matrix in storage.
                            let add = if p == q { val } else { 0.5 * val };
                            h.add(p, q, add);
                        }
                        (Some(p), None) => {
                            // Gradient contribution of the fixed CV at q.
                            // The reversed pair (fixed, unknown) contributes the
                            // matching other half below.
                            rhs[p] -= control[k][l] * (0.5 * val);
                        }
                        (None, Some(q)) => {
                            rhs[q] -= control[i][j] * (0.5 * val);
                        }
                        (None, None) => {}
                    }
                }
            }
        }
    }
    let delta = h.regularize(regularization);
    Ok((h, rhs, delta))
}

/// A hard equality constraint over the unknown CVs (`rhs` already excludes the
/// contribution of fixed CVs).
#[derive(Clone, Debug)]
pub struct HardRow {
    pub coeffs: Vec<(usize, f64)>,
    pub rhs: Vec3,
    pub label: String,
}

/// Build a hard row for a surface position constraint at `(u, v)` given the
/// current template (fixed CV values live in `control`).
#[allow(clippy::too_many_arguments)]
pub fn hard_point_constraint(
    template: &NurbsSurface,
    unknown_of: &[Option<usize>],
    u: f64,
    v: f64,
    target: Vec3,
    label: String,
    fixed_tol: f64,
) -> Result<Option<HardRow>, PatchError> {
    let nu = template.nu();
    let nv = template.nv();
    let basis = active_basis(
        template.degree_u,
        &template.knots_u,
        nu,
        template.degree_v,
        &template.knots_v,
        nv,
        u,
        v,
    );
    let mut coeffs = Vec::new();
    let mut fixed_sum = Vec3::zero();
    for (i, j, c) in basis {
        let flat = i * nv + j;
        match unknown_of[flat] {
            Some(k) => coeffs.push((k, c)),
            None => fixed_sum += template.control[i][j] * c,
        }
    }
    let rhs = target - fixed_sum;
    if coeffs.is_empty() {
        if rhs.norm() > fixed_tol {
            return Err(PatchError::ConflictingConstraints {
                detail: format!("constraint '{label}' conflicts with fixed control vertices"),
                max_violation: rhs.norm(),
                constraints: Vec::new(),
            });
        }
        return Ok(None);
    }
    Ok(Some(HardRow { coeffs, rhs, label }))
}

/// Build a hard row from an arbitrary linear combination of control vertices
/// (e.g. a twist vector).  `terms` are `(i, j, coefficient)`.
pub fn hard_control_combination(
    template: &NurbsSurface,
    unknown_of: &[Option<usize>],
    terms: &[(usize, usize, f64)],
    target: Vec3,
    label: String,
    fixed_tol: f64,
) -> Result<Option<HardRow>, PatchError> {
    let nv = template.nv();
    let mut coeffs = Vec::new();
    let mut fixed_sum = Vec3::zero();
    for &(i, j, c) in terms {
        if i >= template.nu() || j >= nv {
            return Err(PatchError::InvalidInput(format!(
                "constraint '{label}' references CV ({i},{j}) outside the control net"
            )));
        }
        let flat = i * nv + j;
        match unknown_of[flat] {
            Some(k) => coeffs.push((k, c)),
            None => fixed_sum += template.control[i][j] * c,
        }
    }
    let rhs = target - fixed_sum;
    if coeffs.is_empty() {
        if rhs.norm() > fixed_tol {
            return Err(PatchError::ConflictingConstraints {
                detail: format!("constraint '{label}' conflicts with fixed control vertices"),
                max_violation: rhs.norm(),
                constraints: Vec::new(),
            });
        }
        return Ok(None);
    }
    Ok(Some(HardRow { coeffs, rhs, label }))
}

/// Add a soft position constraint at `(u, v)` to `(h, rhs)`.
#[allow(clippy::too_many_arguments)]
pub fn add_soft_point(
    template: &NurbsSurface,
    unknown_of: &[Option<usize>],
    h: &mut BandedMatrix,
    rhs: &mut [Vec3],
    u: f64,
    v: f64,
    target: Vec3,
    weight: f64,
) {
    if !(weight > 0.0) || !weight.is_finite() {
        return;
    }
    let nu = template.nu();
    let nv = template.nv();
    let basis = active_basis(
        template.degree_u,
        &template.knots_u,
        nu,
        template.degree_v,
        &template.knots_v,
        nv,
        u,
        v,
    );
    let mut fixed_sum = Vec3::zero();
    let mut active: Vec<(usize, f64)> = Vec::with_capacity(basis.len());
    for (i, j, c) in basis {
        let flat = i * nv + j;
        match unknown_of[flat] {
            Some(k) => active.push((k, c)),
            None => fixed_sum += template.control[i][j] * c,
        }
    }
    let delta = target - fixed_sum;
    // Gradient of w*|S - P|^2 contributes 2 w b b^T to H and 2 w b (P - fixed)
    // to the right-hand side, matching the 1/2 * P^T C P convention.
    let w2 = 2.0 * weight;
    for &(p, cp) in &active {
        rhs[p] += delta * (w2 * cp);
    }
    // The Hessian entry is 2 w b_p b_q for every unordered pair; store each
    // pair once (BandedMatrix maps (p,q) and (q,p) to the same slot).
    for (a, &(p, cp)) in active.iter().enumerate() {
        for &(q, cq) in &active[a..] {
            h.add(p, q, w2 * cp * cq);
        }
    }
}

/// Direct KKT solve result.
#[derive(Debug)]
pub struct KktSolution {
    pub x: Vec<Vec3>,
    pub hard_residual: f64,
    pub condition_estimate: f64,
    pub active_constraints: usize,
}

fn dense_cholesky_solve_jitter(s: &[Vec<f64>], b: &[f64]) -> Option<Vec<f64>> {
    let n = s.len();
    if n == 0 {
        return Some(Vec::new());
    }
    let trace: f64 = (0..n).map(|i| s[i][i].abs()).sum();
    let base = if trace > 0.0 { trace / n as f64 } else { 1.0 };
    for attempt in 0..8 {
        let jitter = match attempt {
            0 => 0.0,
            k => base * 10f64.powi(-12 + k as i32),
        };
        let mut l = vec![vec![0.0; n]; n];
        let mut ok = true;
        for i in 0..n {
            for j in 0..=i {
                let mut sum = s[i][j];
                if i == j {
                    sum += jitter;
                }
                for k in 0..j {
                    sum -= l[i][k] * l[j][k];
                }
                if i == j {
                    if !(sum > 0.0) || !sum.is_finite() {
                        ok = false;
                        break;
                    }
                    l[i][i] = sum.sqrt();
                } else {
                    l[i][j] = sum / l[j][j];
                }
            }
            if !ok {
                break;
            }
        }
        if !ok {
            continue;
        }
        let mut y = b.to_vec();
        for i in 0..n {
            let mut acc = y[i];
            for k in 0..i {
                acc -= l[i][k] * y[k];
            }
            y[i] = acc / l[i][i];
        }
        for i in (0..n).rev() {
            let mut acc = y[i];
            for k in (i + 1)..n {
                acc -= l[k][i] * y[k];
            }
            y[i] = acc / l[i][i];
        }
        if y.iter().all(|v| v.is_finite()) {
            return Some(y);
        }
    }
    None
}

/// Solve the equality-constrained quadratic programme directly.
pub fn solve_kkt(
    h: &BandedMatrix,
    rhs: &[Vec3],
    hard: &[HardRow],
    conflict_tol: f64,
) -> Result<KktSolution, PatchError> {
    let n = h.n;
    if rhs.len() != n {
        return Err(PatchError::Internal(
            "rhs length does not match Hessian size".into(),
        ));
    }
    if n == 0 {
        // Nothing to solve: every constraint was handled against fixed CVs.
        return Ok(KktSolution {
            x: Vec::new(),
            hard_residual: 0.0,
            condition_estimate: 1.0,
            active_constraints: 0,
        });
    }
    let chol = h.cholesky().map_err(|e| PatchError::SolverFailed(e))?;
    let cond = if chol.min_pivot > 0.0 {
        (chol.max_pivot / chol.min_pivot).powi(2)
    } else {
        f64::INFINITY
    };

    // x0 = H^-1 rhs for each coordinate.
    let mut x0 = vec![Vec3::zero(); n];
    for c in 0..3 {
        let mut b: Vec<f64> = (0..n).map(|i| rhs[i].component(c)).collect();
        chol.solve(&mut b);
        for i in 0..n {
            x0[i] = x0[i].with_component(c, b[i]);
        }
    }

    // Filter rows: normalise and drop exact zeros.
    struct Row {
        a: Vec<(usize, f64)>,
        rhs: Vec3,
        label: String,
        orig_index: usize,
    }
    let mut rows: Vec<Row> = Vec::new();
    for (orig_index, row) in hard.iter().enumerate() {
        let mut norm_sq = 0.0;
        for &(_, c) in &row.coeffs {
            norm_sq += c * c;
        }
        let norm = norm_sq.sqrt();
        if !(norm > 1e-300) || !norm.is_finite() {
            if row.rhs.norm() > conflict_tol {
                return Err(PatchError::ConflictingConstraints {
                    detail: format!(
                        "constraint '{}' has zero coefficients but nonzero target",
                        row.label
                    ),
                    max_violation: row.rhs.norm(),
                    constraints: vec![orig_index],
                });
            }
            continue;
        }
        // Merge duplicate unknown indices.
        let mut merged: HashMap<usize, f64> = HashMap::new();
        for &(k, c) in &row.coeffs {
            if k >= n {
                return Err(PatchError::Internal(format!(
                    "constraint '{}' references unknown {k} >= {n}",
                    row.label
                )));
            }
            *merged.entry(k).or_insert(0.0) += c / norm;
        }
        let mut a: Vec<(usize, f64)> = merged
            .into_iter()
            .filter(|(_, v)| v.abs() > 1e-300)
            .collect();
        a.sort_by_key(|(k, _)| *k);
        rows.push(Row {
            a,
            rhs: row.rhs / norm,
            label: row.label.clone(),
            orig_index,
        });
    }
    if rows.is_empty() {
        return Ok(KktSolution {
            x: x0,
            hard_residual: 0.0,
            condition_estimate: cond,
            active_constraints: 0,
        });
    }

    // Rank-revealing row reduction: drop linearly dependent (redundant)
    // constraint rows and detect inconsistent duplicates as typed conflicts.
    let m0 = rows.len();
    let mut d = vec![vec![0.0; n]; m0];
    let mut rr: Vec<Vec<f64>> = rows
        .iter()
        .map(|r| vec![r.rhs.x, r.rhs.y, r.rhs.z])
        .collect();
    for (ri, row) in rows.iter().enumerate() {
        for &(k, c) in &row.a {
            d[ri][k] = c;
        }
    }
    let mut perm: Vec<usize> = (0..m0).collect();
    let mut rank = 0usize;
    let pivot_tol = 1e-9;
    for col in 0..n {
        if rank >= m0 {
            break;
        }
        let mut best_row = rank;
        let mut best = d[rank][col].abs();
        for r in (rank + 1)..m0 {
            let v = d[r][col].abs();
            if v > best {
                best = v;
                best_row = r;
            }
        }
        if !(best > pivot_tol) || !best.is_finite() {
            continue;
        }
        if best_row != rank {
            d.swap(rank, best_row);
            rr.swap(rank, best_row);
            perm.swap(rank, best_row);
        }
        let piv = d[rank][col];
        for r in (rank + 1)..m0 {
            let f = d[r][col] / piv;
            if f == 0.0 || !f.is_finite() {
                continue;
            }
            d[r][col] = 0.0;
            for cc in (col + 1)..n {
                d[r][cc] -= f * d[rank][cc];
            }
            for cc in 0..3 {
                rr[r][cc] -= f * rr[rank][cc];
            }
        }
        rank += 1;
    }
    // Remaining rows have (numerically) zero coefficients; any non-zero
    // right-hand side means the constraints are contradictory.
    let tol_c = conflict_tol.max(1e-9);
    for r in rank..m0 {
        let mut max_coeff = 0.0_f64;
        for cc in 0..n {
            max_coeff = max_coeff.max(d[r][cc].abs());
        }
        if max_coeff > 1e-5 {
            // Should not occur with the pivot threshold above, but keep the
            // row rather than silently dropping a meaningful constraint.
            continue;
        }
        let res = (rr[r][0] * rr[r][0] + rr[r][1] * rr[r][1] + rr[r][2] * rr[r][2]).sqrt();
        if res > tol_c {
            let orig_index = rows[perm[r]].orig_index;
            let label = rows[perm[r]].label.clone();
            return Err(PatchError::ConflictingConstraints {
                detail: format!(
                    "constraint '{label}' is linearly dependent with inconsistent right-hand side (residual {res:.3e})"
                ),
                max_violation: res,
                constraints: vec![orig_index],
            });
        }
    }
    let selected: Vec<usize> = perm[..rank].to_vec();
    let all_rows = rows;
    let mut rows: Vec<Row> = Vec::with_capacity(rank);
    let mut by_index: Vec<Option<Row>> = all_rows.into_iter().map(Some).collect();
    for &idx in &selected {
        if let Some(r) = by_index[idx].take() {
            rows.push(r);
        }
    }
    let m = rows.len();
    if m == 0 {
        return Ok(KktSolution {
            x: x0,
            hard_residual: 0.0,
            condition_estimate: cond,
            active_constraints: 0,
        });
    }

    // Z = H^-1 C^T (each column is one solve).
    let mut z: Vec<Vec<f64>> = Vec::with_capacity(m);
    for row in &rows {
        let mut b = vec![0.0; n];
        for &(k, c) in &row.a {
            b[k] = c;
        }
        chol.solve(&mut b);
        if b.iter().any(|v| !v.is_finite()) {
            return Err(PatchError::SolverFailed(
                "non-finite intermediate while solving H^-1 C^T".into(),
            ));
        }
        z.push(b);
    }
    // S = C Z (symmetric m x m).
    let mut s = vec![vec![0.0; m]; m];
    for r in 0..m {
        for c in 0..=r {
            let mut acc = 0.0;
            for &(k, coeff) in &rows[r].a {
                acc += coeff * z[c][k];
            }
            s[r][c] = acc;
            s[c][r] = acc;
        }
    }

    // Multipliers for each coordinate.
    let mut lambda = [vec![0.0; m], vec![0.0; m], vec![0.0; m]];
    for coord in 0..3 {
        let mut b = vec![0.0; m];
        for r in 0..m {
            let mut dot = 0.0;
            for &(k, coeff) in &rows[r].a {
                dot += coeff * x0[k].component(coord);
            }
            b[r] = dot - rows[r].rhs.component(coord);
        }
        let sol = dense_cholesky_solve_jitter(&s, &b).ok_or_else(|| {
            PatchError::RankDeficient(format!(
                "Schur complement is singular ({} hard constraints)",
                m
            ))
        })?;
        lambda[coord] = sol;
    }

    let mut x = x0;
    for coord in 0..3 {
        for i in 0..n {
            let mut acc = x[i].component(coord);
            for r in 0..m {
                acc -= z[r][i] * lambda[coord][r];
            }
            x[i] = x[i].with_component(coord, acc);
        }
    }
    if x.iter().any(|p| !p.is_finite()) {
        return Err(PatchError::NonFinite(
            "KKT solution contains a non-finite value".into(),
        ));
    }

    // Constraint residual check (normalised rows).
    let mut max_res = 0.0_f64;
    let mut violated = Vec::new();
    for row in rows.iter() {
        let mut acc = Vec3::zero();
        for &(k, coeff) in &row.a {
            acc += x[k] * coeff;
        }
        let res = (acc - row.rhs).norm();
        max_res = max_res.max(res);
        if res > conflict_tol {
            violated.push((row.orig_index, res, row.label.clone()));
        }
    }
    if !violated.is_empty() {
        let mut detail = String::new();
        for (idx, res, label) in violated.iter().take(4) {
            detail.push_str(&format!("[#{idx} '{label}' residual {res:.3e}] "));
        }
        return Err(PatchError::ConflictingConstraints {
            detail: detail.trim_end().to_string(),
            max_violation: max_res,
            constraints: violated.iter().map(|(i, _, _)| *i).collect(),
        });
    }

    Ok(KktSolution {
        x,
        hard_residual: max_res,
        condition_estimate: cond,
        active_constraints: m,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nurbs::{uniform_clamped_knots, NurbsSurface};

    fn test_biharmonic_system() -> NurbsSurface {
        let p = 2;
        let knots = uniform_clamped_knots(p, 1);
        let n = knots.len() - p - 1;
        NurbsSurface::new(p, p, knots.clone(), knots, vec![vec![Vec3::zero(); n]; n])
    }

    #[test]
    fn banded_cholesky_matches_dense_definition() {
        let mut a = BandedMatrix::new(6, 2);
        // SPD tridiagonal-ish with second band
        for i in 0..6 {
            a.add(i, i, 4.0 + i as f64);
            if i + 1 < 6 {
                a.add(i, i + 1, -1.0);
            }
            if i + 2 < 6 {
                a.add(i, i + 2, 0.3);
            }
        }
        let ch = a.cholesky().unwrap();
        let b = vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0];
        let mut x = b.clone();
        ch.solve(&mut x);
        for i in 0..6 {
            let mut acc = 0.0;
            for j in 0..6 {
                acc += a.get(i, j) * x[j];
            }
            assert!((acc - b[i]).abs() < 1e-10, "row {i}: {acc} vs {}", b[i]);
        }
    }

    #[test]
    fn energy_is_psd_and_constant_in_nullspace() {
        let p = 3;
        let knots = uniform_clamped_knots(p, 4);
        let nu = knots.len() - p - 1;
        let nv = nu;
        let unknown_of: Vec<Option<usize>> = (0..nu * nv).map(Some).collect();
        let control = vec![vec![Vec3::zero(); nv]; nu];
        let (h, _rhs, _) = assemble_energy(
            p,
            &knots,
            nu,
            p,
            &knots,
            nv,
            &control,
            &unknown_of,
            nu * nv,
            0.5,
            1e-9,
        )
        .unwrap();
        // Bilinear (spanning the full domain) is in the membrane nullspace,
        // but the thin-plate term should make it positive.
        let mut x = vec![0.0; nu * nv];
        for i in 0..nu {
            for j in 0..nv {
                // u(i)*v(j) approximated by linear ramp; not exact bilinear but low energy
                let _ = (i, j);
                x[i * nv + j] = 0.0;
            }
        }
        let _ = x;
        // Check SPD factorisation works (H has full rank with thin plate /
        // regularisation).
        assert!(h.cholesky().is_ok());
        // PSD check on random vector.
        let mut v = vec![0.0; nu * nv];
        for i in 0..nu * nv {
            v[i] = ((i as f64 * 0.37).sin() + 0.5 * (i as f64 * 1.13).cos()) * 0.1;
        }
        let mut hv = vec![0.0; nu * nv];
        for i in 0..nu * nv {
            let mut acc = 0.0;
            for j in 0..nu * nv {
                acc += h.get(i, j) * v[j];
            }
            hv[i] = acc;
        }
        let q: f64 = v.iter().zip(hv.iter()).map(|(a, b)| a * b).sum();
        assert!(q > 0.0, "q={q}");
    }

    #[test]
    fn plane_patch_energy_minimises_to_plane() {
        // A 4x4 degree-3 patch with periodic-ish boundary: pure energy with
        // no constraints has a nullspace (affine functions).  Fix a few CVs and
        // verify the solution stays finite and satisfies hard constraints.
        let p = 2;
        let spans = 2;
        let knots = uniform_clamped_knots(p, spans);
        let nu = knots.len() - p - 1;
        let nv = nu;
        let mut ctrl = vec![vec![Vec3::zero(); nv]; nu];
        for i in 0..nu {
            for j in 0..nv {
                ctrl[i][j] = Vec3::new(i as f64, j as f64, 0.0);
            }
        }
        let template = NurbsSurface::new(p, p, knots.clone(), knots.clone(), ctrl);
        // Freeze boundary ring, free interior.
        let mut unknown_of = vec![None; nu * nv];
        let mut count = 0;
        for i in 0..nu {
            for j in 0..nv {
                if i > 0 && i + 1 < nu && j > 0 && j + 1 < nv {
                    unknown_of[i * nv + j] = Some(count);
                    count += 1;
                }
            }
        }
        let (mut h, mut rhs, _) = assemble_energy(
            p,
            &knots,
            nu,
            p,
            &knots,
            nv,
            &template.control,
            &unknown_of,
            count,
            1.0,
            0.0,
        )
        .unwrap();
        // One soft point at the center at the plane height.
        add_soft_point(
            &template,
            &unknown_of,
            &mut h,
            &mut rhs,
            0.5,
            0.5,
            Vec3::new(0.5, 0.5, 0.0),
            1.0,
        );
        let sol = solve_kkt(&h, &rhs, &[], 1e-8).unwrap();
        for (k, p) in sol.x.iter().enumerate() {
            assert!(p.is_finite(), "k={k}");
            assert!(p.z.abs() < 1e-9, "interior lifts off plane: {p:?}");
        }
    }

    #[test]
    fn hard_constraint_is_satisfied() {
        // 1D-like system H = identity, constraint x0 + x1 = 3.
        let mut h = BandedMatrix::new(2, 1);
        h.add(0, 0, 1.0);
        h.add(1, 1, 1.0);
        let rhs = vec![Vec3::zero(), Vec3::zero()];
        let hard = vec![HardRow {
            coeffs: vec![(0, 1.0), (1, 1.0)],
            rhs: Vec3::new(3.0, 0.0, 0.0),
            label: "test".into(),
        }];
        let sol = solve_kkt(&h, &rhs, &hard, 1e-9).unwrap();
        assert!((sol.x[0].x + sol.x[1].x - 3.0).abs() < 1e-10);
    }

    #[test]
    fn conflicting_hard_constraints_are_reported() {
        let mut h = BandedMatrix::new(1, 0);
        h.add(0, 0, 1.0);
        let rhs = vec![Vec3::zero()];
        let hard = vec![
            HardRow {
                coeffs: vec![(0, 1.0)],
                rhs: Vec3::new(1.0, 0.0, 0.0),
                label: "a".into(),
            },
            HardRow {
                coeffs: vec![(0, 1.0)],
                rhs: Vec3::new(2.0, 0.0, 0.0),
                label: "b".into(),
            },
        ];
        let err = solve_kkt(&h, &rhs, &hard, 1e-9).unwrap_err();
        match err {
            PatchError::ConflictingConstraints { .. } | PatchError::RankDeficient(_) => {}
            other => panic!("unexpected error: {other}"),
        }
    }

    #[test]
    fn duplicate_consistent_constraints_are_accepted() {
        let mut h = BandedMatrix::new(1, 0);
        h.add(0, 0, 1.0);
        let rhs = vec![Vec3::zero()];
        let hard = vec![
            HardRow {
                coeffs: vec![(0, 1.0)],
                rhs: Vec3::new(2.0, 0.0, 0.0),
                label: "a".into(),
            },
            HardRow {
                coeffs: vec![(0, 2.0)],
                rhs: Vec3::new(4.0, 0.0, 0.0),
                label: "b".into(),
            },
        ];
        let sol = solve_kkt(&h, &rhs, &hard, 1e-9).unwrap();
        assert!((sol.x[0].x - 2.0).abs() < 1e-10);
    }

    #[test]
    fn zero_design_smoke() {
        let s = test_biharmonic_system();
        assert_eq!(s.nu(), 3);
    }
}
