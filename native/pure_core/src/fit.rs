//! Rebuild's least-squares curve fit: `rebuild._fit`'s numeric part.
//!
//! Given arc-length samples and their normalised parameters, `_fit` evaluates the
//! B-spline basis at each parameter (`_basis`, Cox-de Boor), assembles one row per
//! sample coordinate, forms the normal equations (`_least_squares`) and solves them by
//! Gaussian elimination with partial pivoting (`_solve`). An open fit pins the end
//! points (and, with PreserveTangents, the end tangent directions); a closed fit
//! wraps `p` control points onto a uniform periodic knot vector.
//!
//! Every step mirrors the Python in its operation order and keeps Python's semantics:
//! `min`/`max` return the first argument on ties, `max(..., key=abs)` returns the
//! first largest pivot, `if v` skips `0.0` and `-0.0`, float `%` follows the divisor's
//! sign, and the back substitution's `sum()` is CPython's compensated sum. So the
//! control points are bit-identical to the Python's. Python builds the `NurbsCurve`
//! from them; this module never touches document geometry.
#[cfg(test)]
use crate::detmath::DetMath;

const ERR_NULL: i32 = -1;
const ERR_INPUT: i32 = -2;
/// The normal equations are singular: Python's "use fewer points" refusal.
const ERR_SINGULAR: i32 = -4;
/// The fit has more unknowns than [`MAX_UNKNOWNS`]: refused before any allocation.
const ERR_TOO_LARGE: i32 = -5;
const MAX_POINTS: usize = 4096;
const MAX_SAMPLES: usize = 1 << 20;
/// Most unknowns a fit may solve for. The normal matrix and its augmented copy are
/// `k * k` doubles each, so this bounds the solve at about 268 MB (a 1365-point
/// closed fit). Larger requests are refused by name, not diverted to Python, whose
/// fit would allocate as much and more.
const MAX_UNKNOWNS: usize = 4096;

type P3 = [f64; 3];

/// Python `max(a, b)`: `a` unless `b > a`.
fn py_max(a: f64, b: f64) -> f64 {
    if b > a {
        b
    } else {
        a
    }
}

/// Python `min(a, b)`: `a` unless `b < a`.
fn py_min(a: f64, b: f64) -> f64 {
    if b < a {
        b
    } else {
        a
    }
}

/// Python float `x % y` (`float_rem`): C `fmod`, moved to the divisor's sign.
fn py_mod(x: f64, y: f64) -> f64 {
    let m = x % y;
    if m != 0.0 {
        if (y < 0.0) != (m < 0.0) {
            m + y
        } else {
            m
        }
    } else {
        0.0_f64.copysign(y)
    }
}

/// CPython 3.12+'s `sum()` of floats from the int start 0: Neumaier compensated
/// summation, the compensation added once at the end when nonzero and finite.
pub(crate) fn py_sum(values: impl Iterator<Item = f64>) -> f64 {
    let mut values = values;
    let Some(first) = values.next() else {
        return 0.0;
    };
    let mut total = 0.0 + first; // `0 + value`: exact, except -0.0 becomes 0.0
    let mut compensation = 0.0;
    for value in values {
        let sum = total + value;
        if total.abs() >= value.abs() {
            compensation += (total - sum) + value;
        } else {
            compensation += (value - sum) + total;
        }
        total = sum;
    }
    if compensation != 0.0 && compensation.is_finite() {
        total + compensation
    } else {
        total
    }
}

/// Python `max(range(len(v)), key=lambda i: v[i])`: the index of the FIRST largest.
pub(crate) fn first_largest(values: impl Iterator<Item = f64>) -> usize {
    let mut best = (0, f64::NEG_INFINITY);
    for (i, v) in values.enumerate() {
        if i == 0 || v > best.1 {
            best = (i, v);
        }
    }
    best.0
}

/// `rebuild._basis`: all `ncp` basis values at `t` over the full knot vector.
pub(crate) fn basis(full: &[f64], p: usize, t: f64, ncp: usize) -> Vec<f64> {
    let (lo, hi) = (full[p], full[ncp]);
    let t = py_min(py_max(t, lo), hi);
    let span = (p..ncp)
        .find(|&k| full[k] <= t && t < full[k + 1])
        .unwrap_or(ncp - 1);
    let mut left = vec![0.0; p + 1];
    let mut right = vec![0.0; p + 1];
    let mut nb = vec![0.0; p + 1];
    nb[0] = 1.0;
    for j in 1..=p {
        left[j] = t - full[span + 1 - j];
        right[j] = full[span + j] - t;
        let mut saved = 0.0;
        for r in 0..j {
            let denom = right[r + 1] + left[j - r];
            let tmp = if denom != 0.0 { nb[r] / denom } else { 0.0 };
            nb[r] = saved + right[r + 1] * tmp;
            saved = left[j - r] * tmp;
        }
        nb[j] = saved;
    }
    let mut out = vec![0.0; ncp];
    out[span - p..=span].copy_from_slice(&nb);
    out
}

/// `rebuild._least_squares` and `_solve`, fed one row at a time.
struct Normal {
    k: usize,
    ata: Vec<f64>,
    atb: Vec<f64>,
    nz: Vec<(usize, f64)>,
}

impl Normal {
    fn new(k: usize) -> Self {
        Self {
            k,
            ata: vec![0.0; k * k],
            atb: vec![0.0; k],
            nz: Vec::with_capacity(k),
        }
    }

    /// One `(row, y)` of `_least_squares`'s loop.
    fn add(&mut self, row: &[f64], y: f64) {
        self.nz.clear();
        self.nz.extend(
            row.iter()
                .enumerate()
                .filter(|(_, &v)| v != 0.0)
                .map(|(i, &v)| (i, v)),
        );
        for &(i, vi) in &self.nz {
            self.atb[i] += vi * y;
            for &(j, vj) in &self.nz {
                self.ata[i * self.k + j] += vi * vj;
            }
        }
    }

    /// `_solve(ata, atb)`; `None` where it raises (a singular system).
    fn solve(self) -> Option<Vec<f64>> {
        let n = self.k;
        let w = n + 1;
        let mut m = vec![0.0; n * w];
        for r in 0..n {
            m[r * w..r * w + n].copy_from_slice(&self.ata[r * n..(r + 1) * n]);
            m[r * w + n] = self.atb[r];
        }
        for c in 0..n {
            let piv = c + first_largest((c..n).map(|r| m[r * w + c].abs()));
            if m[piv * w + c].abs() < 1e-300 {
                return None;
            }
            if piv != c {
                for k in 0..w {
                    m.swap(c * w + k, piv * w + k);
                }
            }
            for r in c + 1..n {
                let f = m[r * w + c] / m[c * w + c];
                if f != 0.0 {
                    for k in c..w {
                        m[r * w + k] -= f * m[c * w + k];
                    }
                }
            }
        }
        let mut x = vec![0.0; n];
        for r in (0..n).rev() {
            let tail = py_sum((r + 1..n).map(|k| m[r * w + k] * x[k]));
            x[r] = (m[r * w + n] - tail) / m[r * w + r];
        }
        Some(x)
    }
}

/// `_fit` for a closed curve: `n` distinct control points, wrapped.
pub(crate) fn fit_closed(
    points: &[P3],
    params: &[f64],
    n: usize,
    p: usize,
) -> Option<(Vec<P3>, Vec<f64>)> {
    let ncp = n + p;
    let full: Vec<f64> = (-1..(ncp + p) as i64).map(|i| i as f64).collect();
    let (lo, hi) = (full[p], full[ncp]);
    let mut normal = Normal::new(3 * n);
    let mut row = vec![0.0; 3 * n];
    for (q, &un) in points.iter().zip(params) {
        let u = lo + (hi - lo) * py_mod(un, 1.0);
        let b = basis(&full, p, u, ncp);
        let mut folded = vec![0.0; n];
        for (j, &v) in b.iter().enumerate() {
            folded[j % n] += v;
        }
        for axis in 0..3 {
            row.fill(0.0);
            row[axis * n..(axis + 1) * n].copy_from_slice(&folded);
            normal.add(&row, q[axis]);
        }
    }
    let x = normal.solve()?;
    let mut ctrl: Vec<P3> = (0..n).map(|j| [x[j], x[n + j], x[2 * n + j]]).collect();
    ctrl.extend_from_within(..p);
    Some((ctrl, full[1..full.len() - 1].to_vec()))
}

/// The open fit's fixed data: its end points and, when constrained, end tangents.
pub(crate) struct Ends {
    pub(crate) start: P3,
    pub(crate) end: P3,
    pub(crate) tangents: Option<(P3, P3)>,
}

/// `_fit` for an open curve: the end points pinned, optionally the end tangents.
pub(crate) fn fit_open(
    points: &[P3],
    params: &[f64],
    n: usize,
    p: usize,
    ends: &Ends,
) -> Option<(Vec<P3>, Vec<f64>)> {
    let inner = n - p - 1;
    let mut full = vec![0.0; p + 1];
    full.extend((0..inner).map(|i| (i + 1) as f64 / (inner + 1) as f64));
    full.extend(std::iter::repeat_n(1.0, p + 1));
    let (start, end) = (ends.start, ends.end);
    let free: Vec<usize> = if ends.tangents.is_some() {
        (2..n - 2).collect()
    } else {
        (1..n - 1).collect()
    };
    let off = if ends.tangents.is_some() { 2 } else { 0 };
    let nk = off + 3 * free.len();
    let mut normal = Normal::new(nk);
    let mut row = vec![0.0; nk];
    for (q, &u) in points.iter().zip(params) {
        let b = basis(&full, p, u, n);
        for axis in 0..3 {
            row.fill(0.0);
            let mut known = b[0] * start[axis] + b[n - 1] * end[axis];
            if let Some((t0, t1)) = ends.tangents {
                known += b[1] * start[axis] + b[n - 2] * end[axis];
                row[0] = b[1] * t0[axis];
                row[1] = -b[n - 2] * t1[axis];
            }
            for (fi, &j) in free.iter().enumerate() {
                row[off + 3 * fi + axis] = b[j];
            }
            normal.add(&row, q[axis] - known);
        }
    }
    let x = normal.solve()?;
    let mut ctrl = vec![[0.0; 3]; n];
    ctrl[0] = start;
    ctrl[n - 1] = end;
    if let Some((t0, t1)) = ends.tangents {
        ctrl[1] = std::array::from_fn(|i| start[i] + x[0] * t0[i]);
        ctrl[n - 2] = std::array::from_fn(|i| end[i] - x[1] * t1[i]);
    }
    for (fi, &j) in free.iter().enumerate() {
        ctrl[j] = std::array::from_fn(|i| x[off + 3 * fi + i]);
    }
    Some((ctrl, full[1..full.len() - 1].to_vec()))
}

/// The control points and rhino3dm knots of `rebuild._fit`.
///
/// `points` holds `sample_count` xyz samples and `params` their normalised
/// parameters. A closed fit (`closed == 1`) writes `point_count + degree` control
/// points; an open one writes `point_count`, with `ends` holding the start and end
/// points then, when `tangent == 1`, the start and end tangents (12 values). Knots
/// are rhino3dm's (`cv_count + degree - 1`). `out_ctrl` must hold `(point_count +
/// degree) * 3` values and `out_knots` `point_count + 2 * degree - 1`. Returns
/// `ERR_SINGULAR` where the Python raises its singular-fit `ValueError`, and
/// `ERR_TOO_LARGE`, before allocating, for more than [`MAX_UNKNOWNS`] unknowns. A
/// closed fit needs `3 <= point_count` and `degree <= point_count`.
///
/// # Safety
/// Every pointer is valid for the counts above.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_rebuild_fit(
    points: *const f64,
    params: *const f64,
    sample_count: usize,
    point_count: usize,
    degree: usize,
    closed: u8,
    tangent: u8,
    ends: *const f64,
    out_ctrl: *mut f64,
    out_knots: *mut f64,
    out_cv_count: *mut usize,
) -> i32 {
    if out_cv_count.is_null() {
        return ERR_NULL;
    }
    *out_cv_count = 0;
    let (n, p) = (point_count, degree);
    if closed > 1
        || tangent > 1
        || p < 1
        || n > MAX_POINTS
        || sample_count > MAX_SAMPLES
        || sample_count == 0
        || (closed == 1 && (n < 3 || p > n))
        || (closed == 0 && n < p + 1)
        || (tangent == 1 && (closed == 1 || n < 4 || p < 2))
    {
        return ERR_INPUT;
    }
    // `_fit`'s unknowns: 3 per control point (closed), or 3 per free point plus the
    // two tangent lengths (open).
    let unknowns = if closed == 1 {
        3 * n
    } else if tangent == 1 {
        2 + 3 * (n - 4)
    } else {
        3 * (n - 2)
    };
    if unknowns > MAX_UNKNOWNS {
        return ERR_TOO_LARGE;
    }
    let end_count = if closed == 1 {
        0
    } else {
        6 + 6 * usize::from(tangent)
    };
    let (Some(flat), Some(params), Some(ends)) = (
        crate::checked_slice(points, sample_count * 3),
        crate::checked_slice(params, sample_count),
        crate::checked_slice(ends, end_count),
    ) else {
        return ERR_NULL;
    };
    if !flat.iter().chain(params).chain(ends).all(|v| v.is_finite()) {
        return ERR_INPUT;
    }
    let pts: Vec<P3> = flat.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();
    let result = if closed == 1 {
        fit_closed(&pts, params, n, p)
    } else {
        let v = |i: usize| [ends[3 * i], ends[3 * i + 1], ends[3 * i + 2]];
        let fixed = Ends {
            start: v(0),
            end: v(1),
            tangents: (tangent == 1).then(|| (v(2), v(3))),
        };
        fit_open(&pts, params, n, p, &fixed)
    };
    let Some((ctrl, knots)) = result else {
        return ERR_SINGULAR;
    };
    if !ctrl.iter().flatten().all(|v| v.is_finite()) {
        return ERR_INPUT;
    }
    let (Some(out_c), Some(out_k)) = (
        crate::checked_slice_mut(out_ctrl, ctrl.len() * 3),
        crate::checked_slice_mut(out_knots, knots.len()),
    ) else {
        return ERR_NULL;
    };
    for (slot, c) in out_c.chunks_exact_mut(3).zip(&ctrl) {
        slot.copy_from_slice(c);
    }
    out_k.copy_from_slice(&knots);
    *out_cv_count = ctrl.len();
    0
}

// ---------------------------------------------------------------------------
// Tensor-product NURBS surface rebuild (`narwhal_pure_core_rebuild_surface_v1`)
// ---------------------------------------------------------------------------

const MAX_SURFACE_DEGREE: usize = 11;
const MAX_SURFACE_AXIS_POINTS: usize = 256;
const SURFACE_NOT_RECOGNISED: i32 = 1;
const SURFACE_ROOM: i32 = 4;
const SURFACE_ARC_PROBES: usize = 128;
const SURFACE_DEV_GRID: usize = 50;

/// Dense LU factorisation with partial pivoting, factored once and solved for many RHS vectors.
struct LuFactor {
    n: usize,
    lu: Vec<f64>,
    piv: Vec<usize>,
}

impl LuFactor {
    fn factor(n: usize, a: &[f64]) -> Option<Self> {
        if a.len() != n.checked_mul(n)? {
            return None;
        }
        let mut lu = a.to_vec();
        let mut piv: Vec<usize> = (0..n).collect();
        for c in 0..n {
            let best = c + first_largest((c..n).map(|r| lu[r * n + c].abs()));
            if !lu[best * n + c].is_finite() || lu[best * n + c].abs() < 1e-300 {
                return None;
            }
            if best != c {
                piv.swap(c, best);
                for k in 0..n {
                    lu.swap(c * n + k, best * n + k);
                }
            }
            let diag = lu[c * n + c];
            for r in c + 1..n {
                let factor = lu[r * n + c] / diag;
                lu[r * n + c] = factor;
                if factor != 0.0 {
                    for k in c + 1..n {
                        lu[r * n + k] -= factor * lu[c * n + k];
                    }
                }
            }
        }
        Some(Self { n, lu, piv })
    }

    fn solve(&self, rhs: &[f64]) -> Option<Vec<f64>> {
        let n = self.n;
        if rhs.len() != n {
            return None;
        }
        let mut y = vec![0.0; n];
        for r in 0..n {
            let mut sum = rhs[self.piv[r]];
            for (k, &yk) in y.iter().enumerate().take(r) {
                sum -= self.lu[r * n + k] * yk;
            }
            y[r] = sum;
        }
        let mut x = vec![0.0; n];
        for r in (0..n).rev() {
            let tail = py_sum((r + 1..n).map(|k| self.lu[r * n + k] * x[k]));
            let v = (y[r] - tail) / self.lu[r * n + r];
            if !v.is_finite() {
                return None;
            }
            x[r] = v;
        }
        Some(x)
    }
}

fn dist3(a: P3, b: P3) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

fn dot3(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn sub3(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

/// Mean cumulative arc-length table along `dir` (0 = U, 1 = V) across five cross-slices.
fn axis_arc_table(
    srf: &crate::nurbs_record::SurfaceRecord,
    dir: usize,
    du: (f64, f64),
    dv: (f64, f64),
) -> Result<Vec<f64>, i32> {
    let slices = [0.0_f64, 0.25, 0.5, 0.75, 1.0];
    let mut cum = vec![0.0_f64; SURFACE_ARC_PROBES + 1];
    for &frac in &slices {
        let mut prev: Option<P3> = None;
        for (k, slot) in cum.iter_mut().enumerate() {
            let a = k as f64 / SURFACE_ARC_PROBES as f64;
            let (u, v) = if dir == 0 {
                (du.0 + (du.1 - du.0) * a, dv.0 + (dv.1 - dv.0) * frac)
            } else {
                (du.0 + (du.1 - du.0) * frac, dv.0 + (dv.1 - dv.0) * a)
            };
            let pt = crate::surface_offset::point_at(srf, u, v).map_err(|_| ERR_INPUT)?;
            if !pt.iter().all(|c| c.is_finite()) {
                return Err(ERR_INPUT);
            }
            if let Some(p0) = prev {
                let d = dist3(p0, pt);
                if !d.is_finite() {
                    return Err(ERR_INPUT);
                }
                *slot += d;
            }
            prev = Some(pt);
        }
    }
    let mut running = 0.0;
    for slot in &mut cum {
        running += *slot / slices.len() as f64;
        *slot = running;
    }
    Ok(cum)
}

/// Invert a cumulative arc-length table at normalized `s in [0, 1]` into domain `(d0, d1)`.
fn invert_arc_param(cum: &[f64], d: (f64, f64), s: f64) -> f64 {
    let total = cum.last().copied().unwrap_or(0.0);
    let k_max = cum.len().saturating_sub(1);
    if k_max == 0 || !total.is_finite() || total <= 1e-12 {
        return d.0 + (d.1 - d.0) * s.clamp(0.0, 1.0);
    }
    if s <= 0.0 {
        return d.0;
    }
    if s >= 1.0 {
        return d.1;
    }
    let target = total * s;
    let idx = cum.partition_point(|&v| v < target);
    if idx == 0 {
        return d.0;
    }
    if idx >= cum.len() {
        return d.1;
    }
    let lo = cum[idx - 1];
    let hi = cum[idx];
    let local = if hi > lo {
        (target - lo) / (hi - lo)
    } else {
        0.0
    };
    let norm = ((idx - 1) as f64 + local) / k_max as f64;
    d.0 + (d.1 - d.0) * norm.clamp(0.0, 1.0)
}

/// Solve one separable 1-D least-squares B-spline pass over `columns` (each of length `params.len()`).
///
/// Returns `(fitted_columns, opennurbs_knots)` where every column has length `n + p` when
/// `closed` and `n` when open.
fn fit_axis_batch(
    params: &[f64],
    n: usize,
    p: usize,
    closed: bool,
    columns: &[Vec<P3>],
) -> Option<(Vec<Vec<P3>>, Vec<f64>)> {
    let m = params.len();
    if m == 0 || columns.iter().any(|c| c.len() != m) {
        return None;
    }
    if closed {
        let ncp = n + p;
        let full: Vec<f64> = (-1..(ncp + p) as i64).map(|i| i as f64).collect();
        let (lo, hi) = (full[p], full[ncp]);
        let mut basis_rows: Vec<Vec<f64>> = Vec::with_capacity(m);
        let mut ata = vec![0.0_f64; n * n];
        for &un in params {
            let u = lo + (hi - lo) * py_mod(un, 1.0);
            let b = basis(&full, p, u, ncp);
            let mut folded = vec![0.0; n];
            for (j, &v) in b.iter().enumerate() {
                folded[j % n] += v;
            }
            for (i, &vi) in folded.iter().enumerate() {
                if vi != 0.0 {
                    for (j, &vj) in folded.iter().enumerate() {
                        if vj != 0.0 {
                            ata[i * n + j] += vi * vj;
                        }
                    }
                }
            }
            basis_rows.push(folded);
        }
        let lu = LuFactor::factor(n, &ata)?;
        let mut out_cols = Vec::with_capacity(columns.len());
        for col in columns {
            let mut ctrl = vec![[0.0; 3]; n];
            for axis in 0..3 {
                let mut atb = vec![0.0_f64; n];
                for (q, row) in col.iter().zip(&basis_rows) {
                    let y = q[axis];
                    for (i, &vi) in row.iter().enumerate() {
                        if vi != 0.0 {
                            atb[i] += vi * y;
                        }
                    }
                }
                let x = lu.solve(&atb)?;
                for j in 0..n {
                    ctrl[j][axis] = x[j];
                }
            }
            ctrl.extend_from_within(..p);
            out_cols.push(ctrl);
        }
        return Some((out_cols, full[1..full.len() - 1].to_vec()));
    }

    let inner = n - p - 1;
    let mut full = vec![0.0; p + 1];
    full.extend((0..inner).map(|i| (i + 1) as f64 / (inner + 1) as f64));
    full.extend(std::iter::repeat_n(1.0, p + 1));
    let knots = full[1..full.len() - 1].to_vec();
    if n == 2 {
        let out_cols = columns.iter().map(|col| vec![col[0], col[m - 1]]).collect();
        return Some((out_cols, knots));
    }
    let k = n - 2;
    let mut basis_rows: Vec<Vec<f64>> = Vec::with_capacity(m);
    let mut ata = vec![0.0_f64; k * k];
    for &u in params {
        let b = basis(&full, p, u, n);
        for i in 0..k {
            let vi = b[i + 1];
            if vi != 0.0 {
                for j in 0..k {
                    let vj = b[j + 1];
                    if vj != 0.0 {
                        ata[i * k + j] += vi * vj;
                    }
                }
            }
        }
        basis_rows.push(b);
    }
    let lu = LuFactor::factor(k, &ata)?;
    let mut out_cols = Vec::with_capacity(columns.len());
    for col in columns {
        let start = col[0];
        let end = col[m - 1];
        let mut ctrl = vec![[0.0; 3]; n];
        ctrl[0] = start;
        ctrl[n - 1] = end;
        for axis in 0..3 {
            let mut atb = vec![0.0_f64; k];
            for (q, b) in col.iter().zip(&basis_rows) {
                let y = q[axis] - b[0] * start[axis] - b[n - 1] * end[axis];
                for i in 0..k {
                    let vi = b[i + 1];
                    if vi != 0.0 {
                        atb[i] += vi * y;
                    }
                }
            }
            let x = lu.solve(&atb)?;
            for i in 0..k {
                ctrl[i + 1][axis] = x[i];
            }
        }
        out_cols.push(ctrl);
    }
    Some((out_cols, knots))
}

fn clamp_or_wrap(val: f64, d: (f64, f64), closed: bool) -> f64 {
    if closed {
        let span = d.1 - d.0;
        if span > 0.0 {
            d.0 + py_mod(val - d.0, span)
        } else {
            d.0
        }
    } else {
        val.clamp(d.0, d.1)
    }
}

/// Fast local 2-D Gauss-Newton closest-point distance from `target` to `srf` starting at `init_uv`.
fn local_closest_distance(
    srf: &crate::nurbs_record::SurfaceRecord,
    domains: [(f64, f64); 2],
    closed: [bool; 2],
    target: P3,
    init_uv: [f64; 2],
) -> Result<f64, i32> {
    let [du, dv] = domains;
    let [closed_u, closed_v] = closed;
    let [u_init, v_init] = init_uv;
    let span_u = du.1 - du.0;
    let span_v = dv.1 - dv.0;
    let hu = (span_u * 1e-6).max(1e-12);
    let hv = (span_v * 1e-6).max(1e-12);
    let mut u = clamp_or_wrap(u_init, du, closed_u);
    let mut v = clamp_or_wrap(v_init, dv, closed_v);
    let mut p = crate::surface_offset::point_at(srf, u, v).map_err(|_| ERR_INPUT)?;
    let mut best_d2 = dot3(sub3(p, target), sub3(p, target));
    if !best_d2.is_finite() {
        return Err(ERR_INPUT);
    }
    for _ in 0..12 {
        let (u_lo, u_hi) = if closed_u {
            (
                clamp_or_wrap(u - hu, du, true),
                clamp_or_wrap(u + hu, du, true),
            )
        } else {
            ((u - hu).max(du.0), (u + hu).min(du.1))
        };
        let du_step = if closed_u { 2.0 * hu } else { u_hi - u_lo };
        let (v_lo, v_hi) = if closed_v {
            (
                clamp_or_wrap(v - hv, dv, true),
                clamp_or_wrap(v + hv, dv, true),
            )
        } else {
            ((v - hv).max(dv.0), (v + hv).min(dv.1))
        };
        let dv_step = if closed_v { 2.0 * hv } else { v_hi - v_lo };
        if du_step <= 0.0 || dv_step <= 0.0 {
            break;
        }
        let pu_lo = crate::surface_offset::point_at(srf, u_lo, v).map_err(|_| ERR_INPUT)?;
        let pu_hi = crate::surface_offset::point_at(srf, u_hi, v).map_err(|_| ERR_INPUT)?;
        let pv_lo = crate::surface_offset::point_at(srf, u, v_lo).map_err(|_| ERR_INPUT)?;
        let pv_hi = crate::surface_offset::point_at(srf, u, v_hi).map_err(|_| ERR_INPUT)?;
        let su = [
            (pu_hi[0] - pu_lo[0]) / du_step,
            (pu_hi[1] - pu_lo[1]) / du_step,
            (pu_hi[2] - pu_lo[2]) / du_step,
        ];
        let sv = [
            (pv_hi[0] - pv_lo[0]) / dv_step,
            (pv_hi[1] - pv_lo[1]) / dv_step,
            (pv_hi[2] - pv_lo[2]) / dv_step,
        ];
        let r = sub3(p, target);
        let g00 = dot3(su, su);
        let g01 = dot3(su, sv);
        let g11 = dot3(sv, sv);
        let b0 = -dot3(r, su);
        let b1 = -dot3(r, sv);
        let diag_scale = (g00 + g11).max(1.0);
        let damp = 1e-12 * diag_scale;
        let a00 = g00 + damp;
        let a11 = g11 + damp;
        let det = a00 * a11 - g01 * g01;
        if !det.is_finite() || det.abs() <= 1e-30 {
            break;
        }
        let step_u = (a11 * b0 - g01 * b1) / det;
        let step_v = (-g01 * b0 + a00 * b1) / det;
        if !step_u.is_finite() || !step_v.is_finite() {
            break;
        }
        if step_u.abs() <= span_u * 1e-12 && step_v.abs() <= span_v * 1e-12 {
            break;
        }
        let mut alpha = 1.0;
        let mut improved = false;
        for _ in 0..6 {
            let nu = clamp_or_wrap(u + alpha * step_u, du, closed_u);
            let nv = clamp_or_wrap(v + alpha * step_v, dv, closed_v);
            let np = crate::surface_offset::point_at(srf, nu, nv).map_err(|_| ERR_INPUT)?;
            let nd2 = dot3(sub3(np, target), sub3(np, target));
            if nd2.is_finite() && nd2 < best_d2 {
                u = nu;
                v = nv;
                p = np;
                best_d2 = nd2;
                improved = true;
                break;
            }
            alpha *= 0.5;
        }
        if !improved {
            break;
        }
    }
    Ok(best_d2.sqrt())
}

/// Bidirectional maximum closest-point deviation on a 50x50 grid between `orig` and `rebuilt`.
fn surface_max_deviation(
    orig: &crate::nurbs_record::SurfaceRecord,
    rebuilt: &crate::nurbs_record::SurfaceRecord,
    orig_domains: [(f64, f64); 2],
    cum: [&[f64]; 2],
    closed: [bool; 2],
) -> Result<f64, i32> {
    let [orig_du, orig_dv] = orig_domains;
    let [cum_u, cum_v] = cum;
    let [closed_u, closed_v] = closed;
    let reb_du = crate::surface_offset::domain(rebuilt, 0);
    let reb_dv = crate::surface_offset::domain(rebuilt, 1);
    let reb_domains = [reb_du, reb_dv];
    let nu = if closed_u {
        SURFACE_DEV_GRID
    } else {
        SURFACE_DEV_GRID + 1
    };
    let nv = if closed_v {
        SURFACE_DEV_GRID
    } else {
        SURFACE_DEV_GRID + 1
    };
    let mut worst = 0.0_f64;
    for i in 0..nu {
        let s = i as f64 / SURFACE_DEV_GRID as f64;
        let u_o = invert_arc_param(cum_u, orig_du, s);
        let u_r = reb_du.0 + (reb_du.1 - reb_du.0) * s;
        for j in 0..nv {
            let t = j as f64 / SURFACE_DEV_GRID as f64;
            let v_o = invert_arc_param(cum_v, orig_dv, t);
            let v_r = reb_dv.0 + (reb_dv.1 - reb_dv.0) * t;
            let po = crate::surface_offset::point_at(orig, u_o, v_o).map_err(|_| ERR_INPUT)?;
            let pr = crate::surface_offset::point_at(rebuilt, u_r, v_r).map_err(|_| ERR_INPUT)?;
            let d_or = local_closest_distance(rebuilt, reb_domains, closed, po, [u_r, v_r])?;
            let d_ro = local_closest_distance(orig, orig_domains, closed, pr, [u_o, v_o])?;
            if d_or > worst {
                worst = d_or;
            }
            if d_ro > worst {
                worst = d_ro;
            }
        }
    }
    if !worst.is_finite() {
        return Err(ERR_INPUT);
    }
    Ok(worst)
}

/// Rebuild a parsed `ON_NurbsSurface` record to `(point_count_u, degree_u)` × `(point_count_v, degree_v)`.
///
/// Uses separable tensor-product linear least squares over a mean-arc-length parameterised
/// grid, pinning boundaries in open directions and wrapping `degree` control points in closed
/// directions. Returns `(rebuilt_surface, max_deviation)`.
pub(crate) fn rebuild_surface_record(
    srf: &crate::nurbs_record::SurfaceRecord,
    point_count_u: usize,
    degree_u: usize,
    point_count_v: usize,
    degree_v: usize,
    closed_u: bool,
    closed_v: bool,
) -> Result<(crate::nurbs_record::SurfaceRecord, f64), i32> {
    if !(1..=MAX_SURFACE_DEGREE).contains(&degree_u)
        || !(1..=MAX_SURFACE_DEGREE).contains(&degree_v)
        || point_count_u > MAX_SURFACE_AXIS_POINTS
        || point_count_v > MAX_SURFACE_AXIS_POINTS
        || (closed_u && (point_count_u < 3 || degree_u > point_count_u))
        || (!closed_u && point_count_u < degree_u + 1)
        || (closed_v && (point_count_v < 3 || degree_v > point_count_v))
        || (!closed_v && point_count_v < degree_v + 1)
    {
        return Err(ERR_INPUT);
    }
    let cv_u = if closed_u {
        point_count_u + degree_u
    } else {
        point_count_u
    };
    let cv_v = if closed_v {
        point_count_v + degree_v
    } else {
        point_count_v
    };
    if cv_u
        .checked_mul(cv_v)
        .is_none_or(|total| total > crate::nurbs_record::MAX_SURFACE_CVS)
    {
        return Err(ERR_TOO_LARGE);
    }
    if !crate::surface_offset::surface_is_valid(srf) {
        return Err(ERR_INPUT);
    }
    let du = crate::surface_offset::domain(srf, 0);
    let dv = crate::surface_offset::domain(srf, 1);
    if !du.0.is_finite()
        || !du.1.is_finite()
        || !dv.0.is_finite()
        || !dv.1.is_finite()
        || du.1 <= du.0
        || dv.1 <= dv.0
    {
        return Err(ERR_INPUT);
    }

    let cum_u = axis_arc_table(srf, 0, du, dv)?;
    let cum_v = axis_arc_table(srf, 1, du, dv)?;

    let max_samples = MAX_SURFACE_AXIS_POINTS * 4;
    let m_u = (point_count_u * 6).clamp(32, max_samples);
    let m_v = (point_count_v * 6).clamp(32, max_samples);
    let count_u_s = if closed_u { m_u } else { m_u + 1 };
    let count_v_s = if closed_v { m_v } else { m_v + 1 };
    let s_params: Vec<f64> = (0..count_u_s).map(|i| i as f64 / m_u as f64).collect();
    let t_params: Vec<f64> = (0..count_v_s).map(|j| j as f64 / m_v as f64).collect();
    let u_src: Vec<f64> = s_params
        .iter()
        .map(|&s| invert_arc_param(&cum_u, du, s))
        .collect();
    let v_src: Vec<f64> = t_params
        .iter()
        .map(|&t| invert_arc_param(&cum_v, dv, t))
        .collect();

    // Build V-indexed columns of U samples: u_cols[j][i] = S(u_src[i], v_src[j]).
    let mut u_cols: Vec<Vec<P3>> = Vec::with_capacity(count_v_s);
    for &v in &v_src {
        let mut col = Vec::with_capacity(count_u_s);
        for &u in &u_src {
            let pt = crate::surface_offset::point_at(srf, u, v).map_err(|_| ERR_INPUT)?;
            if !pt.iter().all(|c| c.is_finite()) {
                return Err(ERR_INPUT);
            }
            col.push(pt);
        }
        u_cols.push(col);
    }

    // Pass 1: fit along U for every V sample slice.
    let Some((r_by_v, knots_u)) =
        fit_axis_batch(&s_params, point_count_u, degree_u, closed_u, &u_cols)
    else {
        return Err(ERR_SINGULAR);
    };

    // Transpose intermediate CVs to U-indexed columns of V samples: v_cols[a][j] = R[j][a].
    let mut v_cols: Vec<Vec<P3>> = Vec::with_capacity(cv_u);
    for a in 0..cv_u {
        let mut col = Vec::with_capacity(count_v_s);
        for row in &r_by_v {
            col.push(row[a]);
        }
        v_cols.push(col);
    }

    // Pass 2: fit along V for every U control column.
    let Some((p_grid, knots_v)) =
        fit_axis_batch(&t_params, point_count_v, degree_v, closed_v, &v_cols)
    else {
        return Err(ERR_SINGULAR);
    };

    let mut cvs = Vec::with_capacity(cv_u * cv_v * 3);
    for row in &p_grid {
        for pt in row {
            if !pt.iter().all(|c| c.is_finite()) {
                return Err(ERR_INPUT);
            }
            cvs.extend_from_slice(pt);
        }
    }

    let rebuilt = crate::nurbs_record::SurfaceRecord {
        rational: false,
        order: [degree_u + 1, degree_v + 1],
        count: [cv_u, cv_v],
        knots: [knots_u, knots_v],
        cvs,
    };
    if !crate::surface_offset::surface_is_valid(&rebuilt) {
        return Err(ERR_INPUT);
    }
    let deviation = surface_max_deviation(
        srf,
        &rebuilt,
        [du, dv],
        [&cum_u, &cum_v],
        [closed_u, closed_v],
    )?;
    Ok((rebuilt, deviation))
}

/// Rebuild an encoded `ON_NurbsSurface` record (`base64.b64decode(srf.Encode()["data"])`)
/// to `(point_count_u, degree_u)` × `(point_count_v, degree_v)`.
///
/// Uses the two-pass record buffer protocol of `narwhal_pure_core_surface_offset`:
/// - returns `0` on success, writing the encoded rebuilt `ON_NurbsSurface` into
///   `out_record[..*out_len]` and the maximum geometric deviation into `*out_deviation`;
/// - returns `SURFACE_ROOM` (`4`) when `out_capacity` is too small, writing only the required
///   byte length into `*out_len`;
/// - returns `SURFACE_NOT_RECOGNISED` (`1`) when `record` is not a recognised `ON_NurbsSurface`;
/// - returns `ERR_NULL` (`-1`), `ERR_INPUT` (`-2`), `ERR_SINGULAR` (`-4`), or `ERR_TOO_LARGE`
///   (`-5`) on invalid pointers, invalid counts/degrees, singular solves, or excessive sizes.
///
/// # Safety
/// `record` must be readable for `record_len` bytes, `out_record` writable for `out_capacity`
/// bytes (when non-empty), and `out_len` / `out_deviation` valid writable pointers that do not
/// overlap any input or each other.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_rebuild_surface_v1(
    record: *const u8,
    record_len: usize,
    point_count_u: usize,
    degree_u: usize,
    point_count_v: usize,
    degree_v: usize,
    closed_u: u8,
    closed_v: u8,
    out_record: *mut u8,
    out_capacity: usize,
    out_len: *mut u64,
    out_deviation: *mut f64,
) -> i32 {
    if closed_u > 1 || closed_v > 1 {
        return ERR_INPUT;
    }
    let (Some(rr), Some(lr), Some(dr)) = (
        crate::nearest::region(record, record_len),
        crate::nearest::region(out_len, 1),
        crate::nearest::region(out_deviation, 1),
    ) else {
        return ERR_NULL;
    };
    let Some(or) = crate::nearest::region(out_record, out_capacity) else {
        return ERR_NULL;
    };
    if !crate::nearest::separate(&[rr], &[or, lr, dr]) {
        return ERR_NULL;
    }
    if record_len == 0 {
        return ERR_INPUT;
    }
    if point_count_u > MAX_SURFACE_AXIS_POINTS || point_count_v > MAX_SURFACE_AXIS_POINTS {
        return ERR_TOO_LARGE;
    }
    let Some(data) = (unsafe { crate::checked_slice(record, record_len) }) else {
        return ERR_NULL;
    };
    let Some(srf) = crate::nurbs_record::read_surface(data) else {
        return SURFACE_NOT_RECOGNISED;
    };
    let (rebuilt, deviation) = match rebuild_surface_record(
        &srf,
        point_count_u,
        degree_u,
        point_count_v,
        degree_v,
        closed_u == 1,
        closed_v == 1,
    ) {
        Ok(res) => res,
        Err(code) => return code,
    };
    let encoded = crate::nurbs_record::surface_record(&rebuilt);
    if encoded.len() > out_capacity {
        unsafe {
            std::ptr::write(out_len, encoded.len() as u64);
        }
        return SURFACE_ROOM;
    }
    let Some(dst) = (unsafe { crate::checked_slice_mut(out_record, encoded.len()) }) else {
        return ERR_NULL;
    };
    dst.copy_from_slice(&encoded);
    unsafe {
        std::ptr::write(out_len, encoded.len() as u64);
        std::ptr::write(out_deviation, deviation);
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_semantics() {
        assert_eq!(py_mod(1.0, 1.0), 0.0);
        assert_eq!(py_mod(-0.25, 1.0), 0.75);
        assert!(py_mod(-0.0, 1.0).is_sign_positive());
        assert_eq!(py_sum([1e100, 1.0, -1e100, 1.0].into_iter()), 2.0);
        assert_eq!(py_sum(std::iter::empty()), 0.0);
        assert!(py_max(0.0, -0.0).is_sign_positive());
        assert_eq!(py_min(1.0, f64::NAN), 1.0);
        // `max(..., key=abs)` keeps the first of equal pivots
        assert_eq!(first_largest([2.0, 5.0, 5.0, 1.0].into_iter()), 1);
        assert_eq!(first_largest([3.0, 3.0].into_iter()), 0);
    }

    #[test]
    fn basis_is_a_partition_of_unity_and_clamped_at_the_ends() {
        let full = [0.0, 0.0, 0.0, 0.0, 0.5, 1.0, 1.0, 1.0, 1.0];
        for &t in &[0.0, 0.2, 0.5, 0.77, 1.0] {
            let b = basis(&full, 3, t, 5);
            assert!((b.iter().sum::<f64>() - 1.0).abs() < 1e-15, "{t}: {b:?}");
        }
        assert_eq!(basis(&full, 3, 0.0, 5)[0], 1.0);
        assert_eq!(basis(&full, 3, 1.0, 5)[4], 1.0);
        assert_eq!(basis(&full, 3, -1.0, 5), basis(&full, 3, 0.0, 5));
    }

    #[test]
    fn solve_pivots_and_refuses_a_singular_system() {
        let mut normal = Normal::new(2);
        normal.ata = vec![0.0, 2.0, 3.0, 1.0];
        normal.atb = vec![4.0, 5.0];
        let x = normal.solve().unwrap();
        assert_eq!(x, vec![1.0, 2.0]);
        let mut singular = Normal::new(2);
        singular.ata = vec![1.0, 2.0, 2.0, 4.0];
        singular.atb = vec![1.0, 2.0];
        assert!(singular.solve().is_none());
    }

    #[test]
    fn an_open_fit_reproduces_a_cubic_it_can_represent() {
        // Samples of a straight line x = 3u; a 4-point cubic fit holds it exactly.
        let params: Vec<f64> = (0..=20).map(|i| i as f64 / 20.0).collect();
        let pts: Vec<f64> = params.iter().flat_map(|&u| [3.0 * u, 0.0, 0.0]).collect();
        let ends = [0.0, 0.0, 0.0, 3.0, 0.0, 0.0];
        let mut ctrl = vec![f64::NAN; 12];
        let mut knots = vec![f64::NAN; 6];
        let mut count = 0;
        let code = unsafe {
            narwhal_pure_core_rebuild_fit(
                pts.as_ptr(),
                params.as_ptr(),
                params.len(),
                4,
                3,
                0,
                0,
                ends.as_ptr(),
                ctrl.as_mut_ptr(),
                knots.as_mut_ptr(),
                &mut count,
            )
        };
        assert_eq!((code, count), (0, 4));
        assert_eq!(knots, vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0]);
        for (i, c) in ctrl.chunks_exact(3).enumerate() {
            assert!((c[0] - i as f64).abs() < 1e-12 && c[1] == 0.0, "{c:?}");
        }
    }

    fn closed_call(n: usize, p: usize) -> (i32, usize) {
        let params: Vec<f64> = (0..40).map(|i| i as f64 / 40.0).collect();
        let pts: Vec<f64> = params
            .iter()
            .flat_map(|&u| {
                let a = u * std::f64::consts::TAU;
                [a.dcos(), a.dsin(), 0.0]
            })
            .collect();
        let mut ctrl = vec![0.0; (n + p) * 3];
        let mut knots = vec![0.0; n + 2 * p];
        let mut count = 0;
        let code = unsafe {
            narwhal_pure_core_rebuild_fit(
                pts.as_ptr(),
                params.as_ptr(),
                params.len(),
                n,
                p,
                1,
                0,
                std::ptr::null(),
                ctrl.as_mut_ptr(),
                knots.as_mut_ptr(),
                &mut count,
            )
        };
        (code, count)
    }

    #[test]
    fn a_closed_fit_needs_degree_at_most_point_count() {
        assert_eq!(closed_call(3, 5).0, ERR_INPUT, "degree above point count");
        assert_eq!(closed_call(2, 2).0, ERR_INPUT, "fewer than three points");
        assert_eq!(
            closed_call(3, 3),
            (0, 6),
            "degree == point count still fits"
        );
        assert_eq!(closed_call(8, 3), (0, 11));
    }

    #[test]
    fn a_fit_past_the_unknown_bound_is_refused_before_allocating() {
        // 1366 closed points need 4098 unknowns: refused without building a matrix.
        let pts = [0.0; 3];
        let params = [0.0];
        let mut count = 0;
        let code = unsafe {
            narwhal_pure_core_rebuild_fit(
                pts.as_ptr(),
                params.as_ptr(),
                1,
                1366,
                3,
                1,
                0,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut count,
            )
        };
        assert_eq!((code, count), (ERR_TOO_LARGE, 0));
        // the bound itself reaches the solve (40 samples cannot determine 1365 points)
        assert_eq!(closed_call(1365, 3).0, ERR_SINGULAR);
    }

    #[test]
    fn bad_input_is_refused() {
        let params = [0.0, 1.0];
        let pts = [0.0; 6];
        let ends = [0.0; 6];
        let mut ctrl = [0.0; 30];
        let mut knots = [0.0; 30];
        let mut count = 0;
        let call = |n: usize,
                    closed: u8,
                    tangent: u8,
                    count: &mut usize,
                    ctrl: &mut [f64],
                    knots: &mut [f64]| unsafe {
            narwhal_pure_core_rebuild_fit(
                pts.as_ptr(),
                params.as_ptr(),
                2,
                n,
                3,
                closed,
                tangent,
                ends.as_ptr(),
                ctrl.as_mut_ptr(),
                knots.as_mut_ptr(),
                count,
            )
        };
        assert_eq!(call(3, 0, 0, &mut count, &mut ctrl, &mut knots), ERR_INPUT);
        assert_eq!(call(2, 1, 0, &mut count, &mut ctrl, &mut knots), ERR_INPUT);
        assert_eq!(call(4, 1, 1, &mut count, &mut ctrl, &mut knots), ERR_INPUT);
        assert_eq!(call(4, 2, 0, &mut count, &mut ctrl, &mut knots), ERR_INPUT);
    }

    fn bicubic_plane_surface() -> crate::nurbs_record::SurfaceRecord {
        // 4x4 degree-3 plane lying on z = 0.3 * x - 0.2 * y + 1.5
        let mut cvs = Vec::with_capacity(4 * 4 * 3);
        for i in 0..4 {
            for j in 0..4 {
                let x = (i as f64) * 3.0;
                let y = (j as f64) * 2.0;
                let z = 0.3 * x - 0.2 * y + 1.5;
                cvs.extend_from_slice(&[x, y, z]);
            }
        }
        crate::nurbs_record::SurfaceRecord {
            rational: false,
            order: [4, 4],
            count: [4, 4],
            knots: [
                vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
                vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            ],
            cvs,
        }
    }

    fn rational_cylinder_patch(radius: f64, height: f64) -> crate::nurbs_record::SurfaceRecord {
        // Exact 180-degree rational quadratic-by-linear cylinder patch along Z (U: arc, V: height).
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let arc_pts = [
            [radius, 0.0, 1.0],
            [radius * w, radius * w, w],
            [0.0, radius, 1.0],
            [-radius * w, radius * w, w],
            [-radius, 0.0, 1.0],
        ];
        let mut cvs = Vec::with_capacity(5 * 2 * 4);
        for &[wx, wy, weight] in &arc_pts {
            cvs.extend_from_slice(&[wx, wy, 0.0, weight]);
            cvs.extend_from_slice(&[wx, wy, height * weight, weight]);
        }
        crate::nurbs_record::SurfaceRecord {
            rational: true,
            order: [3, 2],
            count: [5, 2],
            knots: [vec![0.0, 0.0, 0.5, 0.5, 1.0, 1.0], vec![0.0, 1.0]],
            cvs,
        }
    }

    fn rational_full_cylinder(radius: f64, height: f64) -> crate::nurbs_record::SurfaceRecord {
        // Exact 360-degree rational cylinder wall (9x2 CVs, degree 2x1, closed in U).
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let ring = [
            [radius, 0.0, 1.0],
            [radius * w, radius * w, w],
            [0.0, radius, 1.0],
            [-radius * w, radius * w, w],
            [-radius, 0.0, 1.0],
            [-radius * w, -radius * w, w],
            [0.0, -radius, 1.0],
            [radius * w, -radius * w, w],
            [radius, 0.0, 1.0],
        ];
        let mut cvs = Vec::with_capacity(9 * 2 * 4);
        for &[wx, wy, weight] in &ring {
            cvs.extend_from_slice(&[wx, wy, 0.0, weight]);
            cvs.extend_from_slice(&[wx, wy, height * weight, weight]);
        }
        crate::nurbs_record::SurfaceRecord {
            rational: true,
            order: [3, 2],
            count: [9, 2],
            knots: [
                vec![0.0, 0.0, 0.25, 0.25, 0.5, 0.5, 0.75, 0.75, 1.0, 1.0],
                vec![0.0, 1.0],
            ],
            cvs,
        }
    }

    #[test]
    fn rebuild_surface_bicubic_plane_stays_on_plane_within_1e_12() {
        let plane = bicubic_plane_surface();
        let (rebuilt, dev) = rebuild_surface_record(&plane, 6, 3, 6, 3, false, false).unwrap();
        assert_eq!(rebuilt.order, [4, 4]);
        assert_eq!(rebuilt.count, [6, 6]);
        assert!(dev < 1e-12, "plane deviation too large: {dev}");
        let du = crate::surface_offset::domain(&rebuilt, 0);
        let dv = crate::surface_offset::domain(&rebuilt, 1);
        let mut worst_plane_err = 0.0_f64;
        for i in 0..=25 {
            let u = du.0 + (du.1 - du.0) * (i as f64 / 25.0);
            for j in 0..=25 {
                let v = dv.0 + (dv.1 - dv.0) * (j as f64 / 25.0);
                let pt = crate::surface_offset::point_at(&rebuilt, u, v).unwrap();
                let expected_z = 0.3 * pt[0] - 0.2 * pt[1] + 1.5;
                worst_plane_err = worst_plane_err.max((pt[2] - expected_z).abs());
            }
        }
        assert!(
            worst_plane_err < 1e-12,
            "sampled plane error {worst_plane_err} exceeded 1e-12"
        );
    }

    #[test]
    fn rebuild_surface_high_point_count_stays_overdetermined() {
        let plane = bicubic_plane_surface();
        for &nu in &[200usize, MAX_SURFACE_AXIS_POINTS] {
            let (rebuilt, dev) = rebuild_surface_record(&plane, nu, 3, 4, 3, false, false).unwrap();
            assert_eq!(rebuilt.order, [4, 4]);
            assert_eq!(rebuilt.count, [nu, 4]);
            assert!(
                dev < 1e-12,
                "high-count ({nu}x4) plane deviation too large: {dev}"
            );
            let du = crate::surface_offset::domain(&rebuilt, 0);
            let dv = crate::surface_offset::domain(&rebuilt, 1);
            let mut worst = 0.0_f64;
            for i in 0..=25 {
                let u = du.0 + (du.1 - du.0) * (i as f64 / 25.0);
                for j in 0..=25 {
                    let v = dv.0 + (dv.1 - dv.0) * (j as f64 / 25.0);
                    let pt = crate::surface_offset::point_at(&rebuilt, u, v).unwrap();
                    let expected_z = 0.3 * pt[0] - 0.2 * pt[1] + 1.5;
                    worst = worst.max((pt[2] - expected_z).abs());
                }
            }
            assert!(
                worst < 1e-12,
                "high-count ({nu}x4) sampled plane error {worst} exceeded 1e-12"
            );
        }
    }

    #[test]
    fn rebuild_surface_cylinder_patch_12x4_matches_independent_50x50_deviation() {
        let radius = 5.0;
        let height = 10.0;
        let cyl = rational_cylinder_patch(radius, height);
        let (rebuilt, dev) = rebuild_surface_record(&cyl, 12, 3, 4, 3, false, false).unwrap();
        assert_eq!(rebuilt.order, [4, 4]);
        assert_eq!(rebuilt.count, [12, 4], "CV dimensions must be 12x4 (U x V)");
        assert!(
            dev > 0.0 && dev < 1e-3,
            "unexpected cylinder patch deviation: {dev}"
        );
        // Independent 50x50 analytic radial distance measurement on rebuilt surface.
        let du = crate::surface_offset::domain(&rebuilt, 0);
        let dv = crate::surface_offset::domain(&rebuilt, 1);
        let mut indep = 0.0_f64;
        for i in 0..=50 {
            let u = du.0 + (du.1 - du.0) * (i as f64 / 50.0);
            for j in 0..=50 {
                let v = dv.0 + (dv.1 - dv.0) * (j as f64 / 50.0);
                let pt = crate::surface_offset::point_at(&rebuilt, u, v).unwrap();
                let radial_err = (pt[0].dhypot(pt[1]) - radius).abs();
                let z_err = if pt[2] < 0.0 {
                    -pt[2]
                } else if pt[2] > height {
                    pt[2] - height
                } else {
                    0.0
                };
                indep = indep.max(radial_err.dhypot(z_err));
            }
        }
        let rel = (dev - indep).abs() / indep.max(1e-15);
        assert!(
            rel <= 0.05,
            "reported dev {dev:e} differs from independent 50x50 {indep:e} by {:.2}%",
            rel * 100.0
        );
    }

    #[test]
    fn rebuild_surface_closed_cylinder_wraps_periodic_u() {
        let radius = 5.0;
        let height = 10.0;
        let cyl = rational_full_cylinder(radius, height);
        let (rebuilt, dev) = rebuild_surface_record(&cyl, 12, 3, 4, 3, true, false).unwrap();
        assert_eq!(rebuilt.order, [4, 4]);
        assert_eq!(
            rebuilt.count,
            [15, 4],
            "closed U with 12 distinct CVs + degree 3 = 15 CVs"
        );
        // First 3 U rows must match last 3 U rows identically.
        for k in 0..3 {
            for j in 0..4 {
                let a = crate::surface_offset::cv(&rebuilt, k, j);
                let b = crate::surface_offset::cv(&rebuilt, 12 + k, j);
                assert_eq!(a, b);
            }
        }
        let du = crate::surface_offset::domain(&rebuilt, 0);
        let dv = crate::surface_offset::domain(&rebuilt, 1);
        let mut indep = 0.0_f64;
        for i in 0..50 {
            let u = du.0 + (du.1 - du.0) * (i as f64 / 50.0);
            for j in 0..=50 {
                let v = dv.0 + (dv.1 - dv.0) * (j as f64 / 50.0);
                let pt = crate::surface_offset::point_at(&rebuilt, u, v).unwrap();
                indep = indep.max((pt[0].dhypot(pt[1]) - radius).abs());
            }
        }
        let rel = (dev - indep).abs() / indep.max(1e-15);
        assert!(
            rel <= 0.05,
            "closed cylinder reported dev {dev:e} vs independent {indep:e} ({:.2}%)",
            rel * 100.0
        );
    }

    #[test]
    fn rebuild_surface_abi_two_pass_and_refusals() {
        let plane = bicubic_plane_surface();
        let bytes = crate::nurbs_record::surface_record(&plane);
        let mut out_len = 0u64;
        let mut out_dev = f64::NAN;
        // Pass 1: tiny buffer returns SURFACE_ROOM with required length.
        let mut tiny = [0u8; 4];
        let code = unsafe {
            narwhal_pure_core_rebuild_surface_v1(
                bytes.as_ptr(),
                bytes.len(),
                6,
                3,
                6,
                3,
                0,
                0,
                tiny.as_mut_ptr(),
                tiny.len(),
                &mut out_len,
                &mut out_dev,
            )
        };
        assert_eq!(code, SURFACE_ROOM);
        assert!(out_len as usize > tiny.len());
        // Pass 2: exact buffer succeeds and decodes back to 6x6 degree 3.
        let mut buf = vec![0u8; out_len as usize];
        let code2 = unsafe {
            narwhal_pure_core_rebuild_surface_v1(
                bytes.as_ptr(),
                bytes.len(),
                6,
                3,
                6,
                3,
                0,
                0,
                buf.as_mut_ptr(),
                buf.len(),
                &mut out_len,
                &mut out_dev,
            )
        };
        assert_eq!(code2, 0);
        assert!(out_dev < 1e-12);
        let decoded = crate::nurbs_record::read_surface(&buf[..out_len as usize]).unwrap();
        assert_eq!(decoded.count, [6, 6]);
        assert_eq!(decoded.order, [4, 4]);

        // Bad inputs and unrecognised record are refused cleanly.
        let garbage = [0xAAu8; 32];
        assert_eq!(
            unsafe {
                narwhal_pure_core_rebuild_surface_v1(
                    garbage.as_ptr(),
                    garbage.len(),
                    6,
                    3,
                    6,
                    3,
                    0,
                    0,
                    buf.as_mut_ptr(),
                    buf.len(),
                    &mut out_len,
                    &mut out_dev,
                )
            },
            SURFACE_NOT_RECOGNISED
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_rebuild_surface_v1(
                    bytes.as_ptr(),
                    bytes.len(),
                    3,
                    3,
                    6,
                    3,
                    0,
                    0,
                    buf.as_mut_ptr(),
                    buf.len(),
                    &mut out_len,
                    &mut out_dev,
                )
            },
            ERR_INPUT
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_rebuild_surface_v1(
                    bytes.as_ptr(),
                    bytes.len(),
                    257,
                    3,
                    6,
                    3,
                    0,
                    0,
                    buf.as_mut_ptr(),
                    buf.len(),
                    &mut out_len,
                    &mut out_dev,
                )
            },
            ERR_TOO_LARGE
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_rebuild_surface_v1(
                    std::ptr::null(),
                    bytes.len(),
                    6,
                    3,
                    6,
                    3,
                    0,
                    0,
                    buf.as_mut_ptr(),
                    buf.len(),
                    &mut out_len,
                    &mut out_dev,
                )
            },
            ERR_NULL
        );
    }
}
