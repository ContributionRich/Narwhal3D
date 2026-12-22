//! Batched compatible NURBS control interpolation for TweenCurves.
use crate::detmath::DetMath;
const ERR_NULL: i32 = -1;
const ERR_INPUT: i32 = -2;
const ERR_SIZE: i32 = -3;
const ERR_SINGULAR: i32 = -4;
const ERR_NOT_CONVERGED: i32 = -21;
const ERR_SAMPLES: i32 = -23;
const ERR_REFIT_REQUEST: i32 = -24;
const MAX_VALUES: usize = 50_000_000;
const MAX_REFIT_SAMPLES: usize = 100_000;
const MAX_REFIT_CV: usize = 256;
const MAX_REFIT_DEGREE: usize = 11;
const PARAM_REFINE_ITERS: usize = 3;
const MAX_QUALIFY_SPANS: usize = 20_000;
const MAX_QUALIFY_SAMPLES: usize = 40_000;
const MAX_ADAPTIVE_FIT_SAMPLES: usize = 12_000;
const MAX_ADAPTIVE_ROUNDS: usize = 6;
const MAX_SUBDIV_DEPTH: usize = 10;
const SPAN_SUB_SAMPLES: usize = 4;
/// Interpolate two packed xyzw control arrays at i/(number+1).
/// # Safety
/// Inputs are readable and output is writable for declared capacities; spans do not overlap.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_tween_controls(
    first: *const f64,
    second: *const f64,
    control_count: usize,
    number: usize,
    output: *mut f64,
    output_capacity: usize,
    out_values: *mut u64,
) -> i32 {
    if out_values.is_null() {
        return ERR_NULL;
    }
    *out_values = 0;
    if control_count == 0 || number == 0 {
        return ERR_INPUT;
    }
    let input_count = match control_count.checked_mul(4) {
        Some(v) => v,
        None => return ERR_SIZE,
    };
    let total = match input_count.checked_mul(number) {
        Some(v) if v <= MAX_VALUES => v,
        _ => return ERR_SIZE,
    };
    if output_capacity < total {
        return ERR_SIZE;
    }
    let a = match crate::checked_slice(first, input_count) {
        Some(v) => v,
        None => return ERR_NULL,
    };
    let b = match crate::checked_slice(second, input_count) {
        Some(v) => v,
        None => return ERR_NULL,
    };
    if a.iter().chain(b).any(|v| !v.is_finite())
        || a.chunks_exact(4)
            .chain(b.chunks_exact(4))
            .any(|p| p[3].abs() <= 1e-15)
    {
        return ERR_INPUT;
    }
    let out = match crate::checked_slice_mut(output, output_capacity) {
        Some(v) => v,
        None => return ERR_NULL,
    };
    for curve in 0..number {
        let t = (curve + 1) as f64 / (number + 1) as f64;
        let base = curve * input_count;
        for i in 0..input_count {
            out[base + i] = a[i] + t * (b[i] - a[i]);
        }
    }
    *out_values = total as u64;
    0
}
/// Owned Tween v1: mode 0 homogeneous SDK controls -> homogeneous controls;
/// mode 1 Euclidean xyzw -> Euclidean xyzw; mode 2 xyz samples -> xyz samples.
/// Mode 0 flags bits 0/1 mark rational first/second controls. Other modes use 0.
/// Error -10: zero source weight; -11: invalid interpolated control; -12:
/// nonfinite source; -13: resource limit. ABI errors retain -1/-2/-3.
/// All errors leave output AND out_values unchanged. No partially valid curve
/// plan can escape on subtraction, interpolation, or rehomogenization overflow.
/// # Safety
/// Caller provides valid nonoverlapping spans for the declared sizes.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_tween_plan_v1(
    first: *const f64,
    second: *const f64,
    point_count: usize,
    number: usize,
    mode: u32,
    flags: u32,
    output: *mut f64,
    capacity: usize,
    out_values: *mut u64,
) -> i32 {
    if out_values.is_null() {
        return ERR_NULL;
    }
    if point_count == 0 || number == 0 || mode > 2 || flags > 3 || (mode != 0 && flags != 0) {
        return ERR_INPUT;
    }
    let width = if mode == 2 { 3 } else { 4 };
    let Some(count) = point_count.checked_mul(width) else {
        return -13;
    };
    let Some(total) = count.checked_mul(number).filter(|n| *n <= MAX_VALUES) else {
        return -13;
    };
    if capacity < total {
        return ERR_SIZE;
    }
    let Some(a) = crate::checked_slice(first, count) else {
        return ERR_NULL;
    };
    let Some(b) = crate::checked_slice(second, count) else {
        return ERR_NULL;
    };
    let Some(out) = crate::checked_slice_mut(output, total) else {
        return ERR_NULL;
    };
    let normalize = |raw: &[f64], rational: bool| -> Result<Vec<f64>, i32> {
        let mut values = raw.to_vec();
        for p in values.chunks_exact_mut(4) {
            let w = if rational { p[3] } else { 1.0 };
            if w.abs() <= 1e-15 {
                return Err(-10);
            }
            p[0] /= w;
            p[1] /= w;
            p[2] /= w;
            p[3] = w;
        }
        if values.iter().any(|x| !x.is_finite()) {
            return Err(-12);
        }
        Ok(values)
    };
    let (a, b) = if mode == 0 {
        let a = match normalize(a, flags & 1 != 0) {
            Ok(v) => v,
            Err(e) => return e,
        };
        let b = match normalize(b, flags & 2 != 0) {
            Ok(v) => v,
            Err(e) => return e,
        };
        (a, b)
    } else {
        if a.iter().chain(b).any(|x| !x.is_finite()) {
            return -12;
        }
        if mode == 1
            && a.chunks_exact(4)
                .chain(b.chunks_exact(4))
                .any(|p| p[3].abs() <= 1e-15)
        {
            return -10;
        }
        (a.to_vec(), b.to_vec())
    };
    let mut result = Vec::with_capacity(total);
    for curve in 0..number {
        // Deliberately separate subtract/multiply/add, matching CPython;
        // do not replace with a weighted sum or fused mul_add.
        let t = (curve + 1) as f64 / (number as f64 + 1.0);
        let start = result.len();
        for i in 0..count {
            result.push(a[i] + t * (b[i] - a[i]));
        }
        let row = &mut result[start..];
        if row.iter().any(|x| !x.is_finite()) {
            return -11;
        }
        if mode != 2 {
            for p in row.chunks_exact_mut(4) {
                let w = p[3];
                if w.abs() <= 1e-15 {
                    return -11;
                }
                if mode == 0 {
                    p[0] *= w;
                    p[1] *= w;
                    p[2] *= w;
                    if p.iter().any(|x| !x.is_finite()) {
                        return -11;
                    }
                }
            }
        }
    }
    out.copy_from_slice(&result);
    *out_values = total as u64;
    0
}

/// Compare already domain-normalized SDK knot vectors, preserving the original
/// relative tolerance expression. Nonfinite knots are unsafe geometry.
/// # Safety
/// Both pointers are readable for count f64 values.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_tween_knots_v1(
    a: *const f64,
    b: *const f64,
    count: usize,
) -> i32 {
    if count == 0 || count > MAX_VALUES {
        return ERR_INPUT;
    }
    let Some(a) = crate::checked_slice(a, count) else {
        return ERR_NULL;
    };
    let Some(b) = crate::checked_slice(b, count) else {
        return ERR_NULL;
    };
    if a.iter().chain(b).any(|x| !x.is_finite()) {
        return -12;
    }
    if a.iter()
        .zip(b)
        .any(|(&x, &y)| (x - y).abs() > 1e-10 * 1.0f64.max(x.abs()).max(y.abs()))
    {
        return -20;
    }
    0
}

/// Original equal-length target expression total*index/(sample_number-1).
/// # Safety
/// output is writable for capacity f64 values; out_values is writable.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_tween_lengths_v1(
    total: f64,
    samples: usize,
    output: *mut f64,
    capacity: usize,
    out_values: *mut u64,
) -> i32 {
    if out_values.is_null() {
        return ERR_NULL;
    }
    if !total.is_finite() || total < 0.0 || !(2..=9999).contains(&samples) {
        return ERR_INPUT;
    }
    if capacity < samples {
        return ERR_SIZE;
    }
    let Some(out) = crate::checked_slice_mut(output, samples) else {
        return ERR_NULL;
    };
    let values: Vec<_> = (0..samples)
        .map(|i| total * i as f64 / (samples - 1) as f64)
        .collect();
    if values.iter().any(|x| !x.is_finite()) {
        return -11;
    }
    out.copy_from_slice(&values);
    *out_values = samples as u64;
    0
}

type P3 = [f64; 3];

#[inline]
fn dist_sq(a: P3, b: P3) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    dx * dx + dy * dy + dz * dz
}

fn full_knots_from_sdk(knots: &[f64], closed: bool) -> Vec<f64> {
    let mut full = Vec::with_capacity(knots.len() + 2);
    if closed {
        full.push(knots[0] - 1.0);
        full.extend_from_slice(knots);
        full.push(knots[knots.len() - 1] + 1.0);
    } else {
        full.push(knots[0]);
        full.extend_from_slice(knots);
        full.push(knots[knots.len() - 1]);
    }
    full
}

fn eval_bspline(ctrl: &[P3], full: &[f64], degree: usize, u: f64) -> P3 {
    let b = crate::fit::basis(full, degree, u, ctrl.len());
    let mut pt = [0.0; 3];
    for (&w, c) in b.iter().zip(ctrl) {
        if w != 0.0 {
            pt[0] += w * c[0];
            pt[1] += w * c[1];
            pt[2] += w * c[2];
        }
    }
    pt
}

fn derivative_ctrl(ctrl: &[P3], full: &[f64], degree: usize) -> Vec<P3> {
    let p = degree as f64;
    let mut out = Vec::with_capacity(ctrl.len().saturating_sub(1));
    for j in 0..ctrl.len().saturating_sub(1) {
        let denom = full[j + degree + 1] - full[j + 1];
        if denom.abs() <= 1e-30 {
            out.push([0.0; 3]);
        } else {
            let scale = p / denom;
            out.push([
                scale * (ctrl[j + 1][0] - ctrl[j][0]),
                scale * (ctrl[j + 1][1] - ctrl[j][1]),
                scale * (ctrl[j + 1][2] - ctrl[j][2]),
            ]);
        }
    }
    out
}

fn chord_params(pts: &[P3], closed: bool) -> Vec<f64> {
    let m = pts.len();
    let mut cum = Vec::with_capacity(m);
    cum.push(0.0);
    let mut total = 0.0;
    for pair in pts.windows(2) {
        total += dist_sq(pair[0], pair[1]).sqrt();
        cum.push(total);
    }
    if closed && m >= 2 {
        total += dist_sq(pts[m - 1], pts[0]).sqrt();
    }
    if total <= 1e-15 || !total.is_finite() {
        let denom = if closed { m as f64 } else { (m - 1) as f64 };
        return (0..m).map(|i| i as f64 / denom).collect();
    }
    let mut out: Vec<f64> = cum.into_iter().map(|c| c / total).collect();
    out[0] = 0.0;
    if !closed {
        if let Some(last) = out.last_mut() {
            *last = 1.0;
        }
    }
    out
}

fn eval_at_norm(ctrl: &[P3], full: &[f64], degree: usize, closed: bool, un: f64) -> P3 {
    let u = if closed {
        let lo = full[degree];
        let hi = full[ctrl.len()];
        lo + (hi - lo) * un.rem_euclid(1.0)
    } else {
        un.clamp(0.0, 1.0)
    };
    eval_bspline(ctrl, full, degree, u)
}

fn max_sample_error(
    pts: &[P3],
    params: &[f64],
    ctrl: &[P3],
    full: &[f64],
    degree: usize,
    closed: bool,
) -> f64 {
    let mut worst_sq = 0.0_f64;
    for (&q, &un) in pts.iter().zip(params) {
        let pt = eval_at_norm(ctrl, full, degree, closed, un);
        let d2 = dist_sq(pt, q);
        if !d2.is_finite() {
            return f64::INFINITY;
        }
        if d2 > worst_sq {
            worst_sq = d2;
        }
    }
    worst_sq.sqrt()
}

fn solve_decoupled_3(k: usize, ata: &[f64], rhs: &[Vec<f64>; 3]) -> Option<[Vec<f64>; 3]> {
    if k == 0 {
        return Some([Vec::new(), Vec::new(), Vec::new()]);
    }
    let w = k + 3;
    let mut m = vec![0.0; k * w];
    for r in 0..k {
        let row_src = ata.get(r * k..(r + 1) * k)?;
        let row_dst = m.get_mut(r * w..r * w + k)?;
        row_dst.copy_from_slice(row_src);
        for (axis, rhs_axis) in rhs.iter().enumerate() {
            if let (Some(dst), Some(&val)) = (m.get_mut(r * w + k + axis), rhs_axis.get(r)) {
                *dst = val;
            }
        }
    }
    for c in 0..k {
        let mut piv = c;
        let mut best = m.get(c * w + c)?.abs();
        for r in (c + 1)..k {
            let cand = m.get(r * w + c)?.abs();
            if cand > best {
                best = cand;
                piv = r;
            }
        }
        if best < 1e-300 || !best.is_finite() {
            return None;
        }
        if piv != c {
            for col in 0..w {
                m.swap(c * w + col, piv * w + col);
            }
        }
        let diag = *m.get(c * w + c)?;
        for r in (c + 1)..k {
            let f = *m.get(r * w + c)? / diag;
            if f != 0.0 {
                for col in c..w {
                    let top = *m.get(c * w + col)?;
                    if let Some(cell) = m.get_mut(r * w + col) {
                        *cell -= f * top;
                    }
                }
            }
        }
    }
    let mut x = [vec![0.0; k], vec![0.0; k], vec![0.0; k]];
    for r in (0..k).rev() {
        let diag = *m.get(r * w + r)?;
        for (axis, x_axis) in x.iter_mut().enumerate() {
            let mut tail = 0.0;
            for col in (r + 1)..k {
                tail += *m.get(r * w + col)? * *x_axis.get(col)?;
            }
            let rhs_val = *m.get(r * w + k + axis)?;
            if let Some(slot) = x_axis.get_mut(r) {
                *slot = (rhs_val - tail) / diag;
            }
        }
    }
    Some(x)
}

fn fit_one(
    pts: &[P3],
    params: &[f64],
    n: usize,
    degree: usize,
    closed: bool,
) -> Option<(Vec<P3>, Vec<f64>)> {
    if closed {
        let ncp = n + degree;
        let full: Vec<f64> = (-1..(ncp + degree) as i64).map(|i| i as f64).collect();
        let (lo, hi) = (*full.get(degree)?, *full.get(ncp)?);
        let mut ata = vec![0.0; n * n];
        let mut rhs = [vec![0.0; n], vec![0.0; n], vec![0.0; n]];
        let mut folded = vec![0.0; n];
        let mut nz = Vec::with_capacity(degree + 1);
        for (q, &un) in pts.iter().zip(params) {
            let u = lo + (hi - lo) * un.rem_euclid(1.0);
            let b = crate::fit::basis(&full, degree, u, ncp);
            folded.fill(0.0);
            for (j, &v) in b.iter().enumerate() {
                if let Some(slot) = folded.get_mut(j % n) {
                    *slot += v;
                }
            }
            nz.clear();
            nz.extend(
                folded
                    .iter()
                    .enumerate()
                    .filter(|(_, &v)| v != 0.0)
                    .map(|(i, &v)| (i, v)),
            );
            for &(i, vi) in &nz {
                for axis in 0..3 {
                    if let Some(slot) = rhs[axis].get_mut(i) {
                        *slot += vi * q[axis];
                    }
                }
                for &(j, vj) in &nz {
                    if let Some(slot) = ata.get_mut(i * n + j) {
                        *slot += vi * vj;
                    }
                }
            }
        }
        let x = solve_decoupled_3(n, &ata, &rhs)?;
        let mut ctrl: Vec<P3> = (0..n)
            .filter_map(|j| Some([*x[0].get(j)?, *x[1].get(j)?, *x[2].get(j)?]))
            .collect();
        if ctrl.len() != n {
            return None;
        }
        for j in 0..degree {
            let p = *ctrl.get(j)?;
            ctrl.push(p);
        }
        Some((ctrl, full.get(1..full.len().saturating_sub(1))?.to_vec()))
    } else {
        let inner = n.checked_sub(degree + 1)?;
        let mut full = vec![0.0; degree + 1];
        full.extend((0..inner).map(|i| (i + 1) as f64 / (inner + 1) as f64));
        full.extend(std::iter::repeat_n(1.0, degree + 1));
        let start = *pts.first()?;
        let end = *pts.last()?;
        let k = n.checked_sub(2)?;
        let mut ata = vec![0.0; k * k];
        let mut rhs = [vec![0.0; k], vec![0.0; k], vec![0.0; k]];
        let mut nz = Vec::with_capacity(degree + 1);
        for (q, &u) in pts.iter().zip(params) {
            let b = crate::fit::basis(&full, degree, u, n);
            let b0 = *b.first()?;
            let bn = *b.get(n - 1)?;
            nz.clear();
            for j in 1..(n - 1) {
                let v = *b.get(j)?;
                if v != 0.0 {
                    nz.push((j - 1, v));
                }
            }
            for &(i, vi) in &nz {
                for axis in 0..3 {
                    let known = b0 * start[axis] + bn * end[axis];
                    if let Some(slot) = rhs[axis].get_mut(i) {
                        *slot += vi * (q[axis] - known);
                    }
                }
                for &(j, vj) in &nz {
                    if let Some(slot) = ata.get_mut(i * k + j) {
                        *slot += vi * vj;
                    }
                }
            }
        }
        let x = solve_decoupled_3(k, &ata, &rhs)?;
        let mut ctrl = vec![[0.0; 3]; n];
        if let Some(first) = ctrl.first_mut() {
            *first = start;
        }
        if let Some(last) = ctrl.last_mut() {
            *last = end;
        }
        for (fi, slot) in ctrl.iter_mut().take(n - 1).skip(1).enumerate() {
            *slot = [*x[0].get(fi)?, *x[1].get(fi)?, *x[2].get(fi)?];
        }
        Some((ctrl, full.get(1..full.len().saturating_sub(1))?.to_vec()))
    }
}

fn refine_params_once(
    pts: &[P3],
    params: &mut [f64],
    ctrl: &[P3],
    full: &[f64],
    degree: usize,
    closed: bool,
) {
    let dctrl = derivative_ctrl(ctrl, full, degree);
    let dfull = &full[1..full.len() - 1];
    let span = if closed {
        full[ctrl.len()] - full[degree]
    } else {
        1.0
    };
    let start_idx = if closed { 0 } else { 1 };
    let end_idx = if closed { pts.len() } else { pts.len() - 1 };
    for i in start_idx..end_idx {
        let un = params[i];
        let u = if closed {
            full[degree] + span * un.rem_euclid(1.0)
        } else {
            un.clamp(0.0, 1.0)
        };
        let pt = eval_bspline(ctrl, full, degree, u);
        let dpt = eval_bspline(&dctrl, dfull, degree - 1, u);
        let denom = dpt[0] * dpt[0] + dpt[1] * dpt[1] + dpt[2] * dpt[2];
        if denom <= 1e-24 || !denom.is_finite() {
            continue;
        }
        let diff = [pt[0] - pts[i][0], pt[1] - pts[i][1], pt[2] - pts[i][2]];
        let num = diff[0] * dpt[0] + diff[1] * dpt[1] + diff[2] * dpt[2];
        let du_norm = (-num / (denom * span)).clamp(-0.05, 0.05);
        if !du_norm.is_finite() || du_norm == 0.0 {
            continue;
        }
        let cand = if closed {
            (un + du_norm).rem_euclid(1.0)
        } else {
            (un + du_norm).clamp(0.0, 1.0)
        };
        let cand_pt = eval_at_norm(ctrl, full, degree, closed, cand);
        if dist_sq(cand_pt, pts[i]) < dist_sq(pt, pts[i]) {
            params[i] = cand;
        }
    }
}

fn candidate_counts(n_min: usize, n_max: usize) -> Vec<usize> {
    let mut out = Vec::new();
    let mut n = n_min;
    while n < n_max {
        out.push(n);
        let step = if n < 12 {
            1
        } else if n < 24 {
            2
        } else if n < 48 {
            4
        } else if n < 96 {
            8
        } else {
            16
        };
        n = n.saturating_add(step);
    }
    out.push(n_max);
    out
}

fn try_fit_count(
    rows: &[Vec<P3>],
    base_params: &[Vec<f64>],
    n: usize,
    degree: usize,
    closed: bool,
    target_tol: f64,
    allow_coarse_refine: bool,
) -> Result<(Vec<Vec<P3>>, Vec<f64>), bool> {
    let mut ctrls: Vec<Vec<P3>> = Vec::with_capacity(rows.len());
    let mut shared_knots: Option<Vec<f64>> = None;

    for (k, row) in rows.iter().enumerate() {
        let mut params = match base_params.get(k) {
            Some(p) => p.clone(),
            None => return Err(false),
        };
        let Some((mut ctrl, mut knots)) = fit_one(row, &params, n, degree, closed) else {
            return Err(true);
        };
        let mut full = full_knots_from_sdk(&knots, closed);
        let mut err = max_sample_error(row, &params, &ctrl, &full, degree, closed);

        if err > target_tol && (allow_coarse_refine || err <= target_tol * 4.0) {
            for _ in 0..PARAM_REFINE_ITERS {
                refine_params_once(row, &mut params, &ctrl, &full, degree, closed);
                let Some((next_ctrl, next_knots)) = fit_one(row, &params, n, degree, closed) else {
                    break;
                };
                let next_full = full_knots_from_sdk(&next_knots, closed);
                let next_err =
                    max_sample_error(row, &params, &next_ctrl, &next_full, degree, closed);
                if next_err < err {
                    ctrl = next_ctrl;
                    knots = next_knots;
                    full = next_full;
                    err = next_err;
                    if err <= target_tol {
                        break;
                    }
                } else {
                    break;
                }
            }
        }

        if err > target_tol {
            return Err(false);
        }
        if shared_knots.is_none() {
            shared_knots = Some(knots);
        }
        ctrls.push(ctrl);
    }

    shared_knots.map(|knots| (ctrls, knots)).ok_or(false)
}

/// Core tween-then-refit pipeline shared by the C ABI and Rust unit tests.
///
/// Tweens `first` and `second` at `t = (k + 1) / (number + 1)` and fits all
/// `number` curves with the smallest shared uniform B-spline control-point
/// count of `degree` whose sample deviation is within `tolerance`.
pub(crate) fn tween_refit_core(
    first: &[P3],
    second: &[P3],
    number: usize,
    degree: usize,
    tolerance: f64,
    closed: bool,
) -> Result<(Vec<Vec<P3>>, Vec<f64>), i32> {
    let sample_count = first.len();
    if sample_count != second.len()
        || sample_count > MAX_REFIT_SAMPLES
        || number == 0
        || !(1..=MAX_REFIT_DEGREE).contains(&degree)
        || !tolerance.is_finite()
        || tolerance <= 0.0
    {
        return Err(ERR_INPUT);
    }
    let min_samples = if closed {
        degree.max(3) + 1
    } else {
        degree + 2
    };
    if sample_count < min_samples {
        return Err(ERR_INPUT);
    }
    let n_min = if closed { degree.max(3) } else { degree + 1 };
    let min_cv = n_min + if closed { degree } else { 0 };
    if number
        .checked_mul(sample_count.max(min_cv))
        .and_then(|v| v.checked_mul(3))
        .is_none_or(|v| v > MAX_VALUES)
    {
        return Err(-13);
    }
    if first.iter().chain(second).flatten().any(|v| !v.is_finite()) {
        return Err(-12);
    }

    let mut rows: Vec<Vec<P3>> = Vec::with_capacity(number);
    for k in 0..number {
        let t = (k + 1) as f64 / (number as f64 + 1.0);
        let mut row = Vec::with_capacity(sample_count);
        for (a, b) in first.iter().zip(second) {
            let p = [
                a[0] + t * (b[0] - a[0]),
                a[1] + t * (b[1] - a[1]),
                a[2] + t * (b[2] - a[2]),
            ];
            if p.iter().any(|v| !v.is_finite()) {
                return Err(-11);
            }
            row.push(p);
        }
        if closed && row.len() > degree.max(3) && dist_sq(row[0], row[row.len() - 1]) <= 1e-24 {
            row.pop();
        }
        rows.push(row);
    }

    let eff_samples = rows[0].len();
    let n_min = if closed { degree.max(3) } else { degree + 1 };
    let n_max = (eff_samples / 2).clamp(n_min, MAX_REFIT_CV);
    let base_params: Vec<Vec<f64>> = rows.iter().map(|r| chord_params(r, closed)).collect();

    let candidates = candidate_counts(n_min, n_max);
    let mut saw_singular = false;

    // Fast feasibility check at n_max so unrefittable inputs fail in one solve instead of 30+.
    let mut max_fit_cache: Option<(Vec<Vec<P3>>, Vec<f64>)> = None;
    if candidates.len() > 6 {
        match try_fit_count(&rows, &base_params, n_max, degree, closed, tolerance, true) {
            Ok(res) => max_fit_cache = Some(res),
            Err(true) => saw_singular = true,
            Err(false) => return Err(ERR_NOT_CONVERGED),
        }
    }

    for (idx, &n) in candidates.iter().enumerate() {
        if idx + 1 == candidates.len() {
            if let Some(res) = max_fit_cache.take() {
                return Ok(res);
            }
        }
        let target_tol = if n < n_max {
            tolerance * 0.5
        } else {
            tolerance
        };
        match try_fit_count(
            &rows,
            &base_params,
            n,
            degree,
            closed,
            target_tol,
            n == n_max,
        ) {
            Ok(res) => return Ok(res),
            Err(is_sing) => saw_singular |= is_sing,
        }
    }

    if saw_singular {
        Err(ERR_SINGULAR)
    } else {
        Err(ERR_NOT_CONVERGED)
    }
}

/// Owned Tween Refit v1: single-entry-point tween-then-fit pipeline.
///
/// Tweens `sample_count` corresponding 3D sample points (`first`, `second`) at
/// `t = (k + 1) / (number + 1)` for `k in 0..number`, then refits all `number`
/// tween curves using `crate::fit` (uniform knot vector of `degree`, clamped
/// for open curves and periodic for closed curves) within `tolerance`.
///
/// All errors leave `out_ctrl`, `out_knots`, `out_cv_count`, and
/// `out_knot_count` unchanged.
///
/// # Safety
/// Caller provides valid nonoverlapping spans for the declared sizes.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_tween_refit_v1(
    first: *const f64,
    second: *const f64,
    sample_count: usize,
    number: usize,
    degree: usize,
    tolerance: f64,
    closed: u8,
    out_ctrl: *mut f64,
    ctrl_capacity: usize,
    out_knots: *mut f64,
    knot_capacity: usize,
    out_cv_count: *mut usize,
    out_knot_count: *mut usize,
) -> i32 {
    let Some(out_cv_slot) = crate::checked_slice_mut(out_cv_count, 1) else {
        return ERR_NULL;
    };
    let Some(out_knot_slot) = crate::checked_slice_mut(out_knot_count, 1) else {
        return ERR_NULL;
    };
    if closed > 1
        || sample_count == 0
        || sample_count > MAX_REFIT_SAMPLES
        || number == 0
        || !(1..=MAX_REFIT_DEGREE).contains(&degree)
        || !tolerance.is_finite()
        || tolerance <= 0.0
    {
        return ERR_INPUT;
    }
    let is_closed = closed == 1;
    let min_samples = if is_closed {
        degree.max(3) + 1
    } else {
        degree + 2
    };
    if sample_count < min_samples {
        return ERR_INPUT;
    }
    let n_min = if is_closed { degree.max(3) } else { degree + 1 };
    let min_cv = n_min + if is_closed { degree } else { 0 };
    if number
        .checked_mul(sample_count.max(min_cv))
        .and_then(|v| v.checked_mul(3))
        .is_none_or(|v| v > MAX_VALUES)
    {
        return -13;
    }
    let Some(in_len) = sample_count.checked_mul(3) else {
        return -13;
    };
    let Some(a_flat) = crate::checked_slice(first, in_len) else {
        return ERR_NULL;
    };
    let Some(b_flat) = crate::checked_slice(second, in_len) else {
        return ERR_NULL;
    };
    let a: Vec<P3> = a_flat.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();
    let b: Vec<P3> = b_flat.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();

    let (ctrls, knots) = match tween_refit_core(&a, &b, number, degree, tolerance, is_closed) {
        Ok(res) => res,
        Err(code) => return code,
    };

    let cv_count = ctrls[0].len();
    let knot_count = knots.len();
    let Some(ctrl_total) = number
        .checked_mul(cv_count)
        .and_then(|v| v.checked_mul(3))
        .filter(|&v| v <= MAX_VALUES)
    else {
        return -13;
    };
    if ctrl_capacity < ctrl_total || knot_capacity < knot_count {
        return ERR_SIZE;
    }
    if ctrls
        .iter()
        .flatten()
        .flatten()
        .chain(&knots)
        .any(|v| !v.is_finite())
    {
        return -11;
    }
    let Some(out_c) = crate::checked_slice_mut(out_ctrl, ctrl_total) else {
        return ERR_NULL;
    };
    let Some(out_k) = crate::checked_slice_mut(out_knots, knot_count) else {
        return ERR_NULL;
    };

    let mut idx = 0;
    for curve_ctrl in &ctrls {
        for p in curve_ctrl {
            out_c[idx] = p[0];
            out_c[idx + 1] = p[1];
            out_c[idx + 2] = p[2];
            idx += 3;
        }
    }
    out_k.copy_from_slice(&knots);
    out_cv_slot[0] = cv_count;
    out_knot_slot[0] = knot_count;
    0
}

fn gauss_legendre_24() -> ([f64; 24], [f64; 24]) {
    let mut nodes = [0.0_f64; 24];
    let mut weights = [0.0_f64; 24];
    let n = 24usize;
    for (i, (node_slot, weight_slot)) in nodes.iter_mut().zip(&mut weights).enumerate() {
        let mut x = (std::f64::consts::PI * (i as f64 + 0.75) / (n as f64 + 0.5)).dcos();
        let mut dp = 1.0_f64;
        for _ in 0..100 {
            let mut p0 = 1.0_f64;
            let mut p1 = 0.0_f64;
            for k in 1..=n {
                let kf = k as f64;
                let next = ((2.0 * kf - 1.0) * x * p0 - (kf - 1.0) * p1) / kf;
                p1 = p0;
                p0 = next;
            }
            dp = (n as f64) * (x * p0 - p1) / (x * x - 1.0);
            let dx = p0 / dp;
            x -= dx;
            if dx.abs() <= 1e-15 {
                break;
            }
        }
        *node_slot = x;
        *weight_slot = 2.0 / ((1.0 - x * x) * dp * dp);
    }
    (nodes, weights)
}

fn nurbs_breaks(curve: &crate::nearest::Nurbs<'_>) -> Vec<f64> {
    let (t0, t1) = curve.domain();
    let (_, knots) = curve.degree_and_knots();
    let span = t1 - t0;
    let grain = span.abs() * 1e-12;
    let mut vals = vec![t0, t1];
    vals.extend(
        knots
            .iter()
            .copied()
            .filter(|&k| t0 + grain < k && k < t1 - grain),
    );
    vals.sort_by(f64::total_cmp);
    let mut out = Vec::with_capacity(vals.len());
    if let Some(&first) = vals.first() {
        out.push(first);
        for &v in vals.iter().skip(1) {
            if let Some(&prev) = out.last() {
                if v - prev > grain {
                    out.push(v);
                }
            }
        }
    }
    if out.len() < 2 {
        return vec![t0, t1];
    }
    out
}

struct CurveArcTable<'a> {
    curve: &'a crate::nearest::Nurbs<'a>,
    t0: f64,
    t1: f64,
    cuts: Vec<f64>,
    cum: Vec<f64>,
    total: f64,
    nodes: [f64; 24],
    weights: [f64; 24],
}

impl<'a> CurveArcTable<'a> {
    fn from_nurbs(curve: &'a crate::nearest::Nurbs<'a>) -> Result<Self, i32> {
        let (t0, t1) = curve.domain();
        if !t0.is_finite() || !t1.is_finite() || t1 < t0 {
            return Err(ERR_INPUT);
        }
        let cuts = nurbs_breaks(curve);
        if cuts.len().saturating_sub(1) > MAX_QUALIFY_SPANS {
            return Err(ERR_NOT_CONVERGED);
        }
        let (nodes, weights) = gauss_legendre_24();
        let mut table = Self {
            curve,
            t0,
            t1,
            cuts,
            cum: Vec::new(),
            total: 0.0,
            nodes,
            weights,
        };
        let mut cum = Vec::with_capacity(table.cuts.len());
        cum.push(0.0);
        for pair in table.cuts.windows(2) {
            let (Some(&lo), Some(&hi)) = (pair.first(), pair.get(1)) else {
                return Err(ERR_INPUT);
            };
            let span_len = table.gauss_span(lo, hi).ok_or(-12)?;
            let next = cum.last().copied().unwrap_or(0.0) + span_len;
            if !next.is_finite() {
                return Err(-12);
            }
            cum.push(next);
        }
        table.total = cum.last().copied().unwrap_or(0.0);
        table.cum = cum;
        Ok(table)
    }

    fn speed(&self, t: f64) -> Option<f64> {
        let [_, v] = self.curve.point_and_tangent(t);
        let s = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        s.is_finite().then_some(s)
    }

    fn gauss_span(&self, lo: f64, hi: f64) -> Option<f64> {
        if hi <= lo {
            return Some(0.0);
        }
        let half = 0.5 * (hi - lo);
        let mid = 0.5 * (hi + lo);
        let mut acc = 0.0;
        for (&x, &w) in self.nodes.iter().zip(&self.weights) {
            acc += w * self.speed(mid + half * x)?;
        }
        let len = half * acc;
        len.is_finite().then_some(len)
    }

    fn point_at_fraction(&self, u: f64) -> Option<P3> {
        let u = u.clamp(0.0, 1.0);
        let t = if self.total <= 1e-15 || self.cuts.len() < 2 || u <= 0.0 {
            self.t0
        } else if u >= 1.0 {
            self.t1
        } else {
            let s = u * self.total;
            let idx = self
                .cum
                .partition_point(|&c| c < s)
                .clamp(1, self.cum.len().saturating_sub(1));
            let k = idx - 1;
            let (Some(&cut_lo), Some(&cut_hi), Some(&lo_s), Some(&hi_s)) = (
                self.cuts.get(k),
                self.cuts.get(k + 1),
                self.cum.get(k),
                self.cum.get(k + 1),
            ) else {
                return None;
            };
            let span_s = hi_s - lo_s;
            if span_s <= 1e-15 {
                0.5 * (cut_lo + cut_hi)
            } else {
                let mut lo = cut_lo;
                let mut hi = cut_hi;
                let mut t = lo + (hi - lo) * ((s - lo_s) / span_s).clamp(0.0, 1.0);
                let tol = 1e-13 * self.total.max(1.0);
                for _ in 0..48 {
                    let f = lo_s + self.gauss_span(cut_lo, t)? - s;
                    if f.abs() <= tol {
                        break;
                    }
                    if f > 0.0 {
                        hi = t;
                    } else {
                        lo = t;
                    }
                    let spd = self.speed(t)?;
                    let step = if spd > 1e-15 {
                        t - f / spd
                    } else {
                        0.5 * (lo + hi)
                    };
                    t = if step > lo && step < hi {
                        step
                    } else {
                        0.5 * (lo + hi)
                    };
                }
                t
            }
        };
        let p = self.curve.point(t);
        p.iter().all(|v| v.is_finite()).then_some(p)
    }

    fn span_sample_fractions(&self, per_span: usize, out: &mut Vec<f64>) -> Result<(), i32> {
        if self.total <= 1e-15 {
            return Ok(());
        }
        for (k, pair) in self.cuts.windows(2).enumerate() {
            let (Some(&lo_t), Some(&hi_t), Some(&lo_s)) =
                (pair.first(), pair.get(1), self.cum.get(k))
            else {
                return Err(ERR_INPUT);
            };
            for r in 1..=per_span {
                let frac = r as f64 / (per_span + 1) as f64;
                let t = lo_t + (hi_t - lo_t) * frac;
                let s = lo_s + self.gauss_span(lo_t, t).ok_or(-12)?;
                out.push((s / self.total).clamp(0.0, 1.0));
            }
        }
        Ok(())
    }
}

fn push_sorted_dedup(values: &mut Vec<f64>) {
    values.sort_by(f64::total_cmp);
    values.dedup_by(|a, b| (*a - *b).abs() <= 1e-12);
    if values.first().is_none_or(|&v| v > 1e-12) {
        values.insert(0, 0.0);
    } else if let Some(first) = values.first_mut() {
        *first = 0.0;
    }
    if values.last().is_none_or(|&v| v < 1.0 - 1e-12) {
        values.push(1.0);
    } else if let Some(last) = values.last_mut() {
        *last = 1.0;
    }
}

fn local_newton_distance(
    curve: &crate::nearest::Nurbs<'_>,
    target: P3,
    mut t: f64,
    lo: f64,
    hi: f64,
    closed: bool,
) -> (f64, f64) {
    let span = hi - lo;
    if !t.is_finite() || span <= 0.0 {
        return (f64::INFINITY, lo);
    }
    t = t.clamp(lo, hi);
    let stop = 1e-12 * span.max(1.0);
    for _ in 0..6 {
        let [c, c1, c2] = curve.derivatives(t);
        if c.iter().chain(&c1).chain(&c2).any(|v| !v.is_finite()) {
            return (f64::INFINITY, t);
        }
        let w = [c[0] - target[0], c[1] - target[1], c[2] - target[2]];
        let g = w[0] * c1[0] + w[1] * c1[1] + w[2] * c1[2];
        let gp = (c1[0] * c1[0] + c1[1] * c1[1] + c1[2] * c1[2])
            + (w[0] * c2[0] + w[1] * c2[1] + w[2] * c2[2]);
        if gp.abs() < 1e-300 {
            break;
        }
        let mut nt = t - g / gp;
        if closed {
            nt = lo + (nt - lo).rem_euclid(span);
        } else {
            nt = nt.clamp(lo, hi);
        }
        if (nt - t).abs() <= stop {
            t = nt;
            break;
        }
        t = nt;
    }
    let pt = curve.point(t);
    let d2 = dist_sq(pt, target);
    if d2.is_finite() {
        (d2.sqrt(), t)
    } else {
        (f64::INFINITY, t)
    }
}

#[derive(Clone, Copy)]
struct QualifySample {
    u: f64,
    pa: P3,
    pb: P3,
}

fn build_adaptive_samples(
    ta: &CurveArcTable<'_>,
    tb: &CurveArcTable<'_>,
    tolerance: f64,
    initial_samples: usize,
) -> Result<(Vec<QualifySample>, bool), i32> {
    let m_base = (initial_samples.max(200).saturating_sub(1)).saturating_mul(2);
    let mut u_grid = Vec::with_capacity(m_base + 16);
    for i in 0..=m_base {
        u_grid.push(i as f64 / m_base as f64);
    }
    ta.span_sample_fractions(SPAN_SUB_SAMPLES, &mut u_grid)?;
    tb.span_sample_fractions(SPAN_SUB_SAMPLES, &mut u_grid)?;
    push_sorted_dedup(&mut u_grid);
    if u_grid.len() > MAX_QUALIFY_SAMPLES {
        return Err(ERR_NOT_CONVERGED);
    }

    let mut base = Vec::with_capacity(u_grid.len());
    for u in u_grid {
        let pa = ta.point_at_fraction(u).ok_or(-12)?;
        let pb = tb.point_at_fraction(u).ok_or(-12)?;
        base.push(QualifySample { u, pa, pb });
    }

    // Adaptive chord-sagitta subdivision per interval so excursions within a single
    // knot span cannot hide between uniform or span-interior samples.
    let mut out = Vec::with_capacity(base.len() * 2);
    let mut bounded = true;
    let sag_limit = 0.25 * tolerance;
    let mut stack: Vec<(QualifySample, QualifySample, usize)> = Vec::new();
    for pair in base.windows(2).rev() {
        if let (Some(&left), Some(&right)) = (pair.first(), pair.get(1)) {
            stack.push((left, right, 0));
        }
    }
    if let Some(&first) = base.first() {
        out.push(first);
    }
    while let Some((left, right, depth)) = stack.pop() {
        let du = right.u - left.u;
        if du > 1e-7
            && depth < MAX_SUBDIV_DEPTH
            && out.len() + stack.len() + 2 < MAX_QUALIFY_SAMPLES
        {
            let u_mid = 0.5 * (left.u + right.u);
            let pa_mid = ta.point_at_fraction(u_mid).ok_or(-12)?;
            let pb_mid = tb.point_at_fraction(u_mid).ok_or(-12)?;
            let chord_a = [
                0.5 * (left.pa[0] + right.pa[0]),
                0.5 * (left.pa[1] + right.pa[1]),
                0.5 * (left.pa[2] + right.pa[2]),
            ];
            let chord_b = [
                0.5 * (left.pb[0] + right.pb[0]),
                0.5 * (left.pb[1] + right.pb[1]),
                0.5 * (left.pb[2] + right.pb[2]),
            ];
            let sag_a = dist_sq(pa_mid, chord_a).sqrt();
            let sag_b = dist_sq(pb_mid, chord_b).sqrt();
            if sag_a.max(sag_b) > sag_limit {
                let mid = QualifySample {
                    u: u_mid,
                    pa: pa_mid,
                    pb: pb_mid,
                };
                stack.push((mid, right, depth + 1));
                stack.push((left, mid, depth + 1));
                continue;
            }
        } else if du > 1e-7 && depth >= MAX_SUBDIV_DEPTH {
            let u_mid = 0.5 * (left.u + right.u);
            if let (Some(pa_mid), Some(pb_mid)) =
                (ta.point_at_fraction(u_mid), tb.point_at_fraction(u_mid))
            {
                let chord_a = [
                    0.5 * (left.pa[0] + right.pa[0]),
                    0.5 * (left.pa[1] + right.pa[1]),
                    0.5 * (left.pa[2] + right.pa[2]),
                ];
                let chord_b = [
                    0.5 * (left.pb[0] + right.pb[0]),
                    0.5 * (left.pb[1] + right.pb[1]),
                    0.5 * (left.pb[2] + right.pb[2]),
                ];
                if dist_sq(pa_mid, chord_a)
                    .sqrt()
                    .max(dist_sq(pb_mid, chord_b).sqrt())
                    > tolerance
                {
                    bounded = false;
                }
            }
        } else if out.len() + stack.len() + 2 >= MAX_QUALIFY_SAMPLES {
            bounded = false;
        }
        out.push(right);
    }
    Ok((out, bounded))
}

fn refine_exact_tween_distance(
    ta: &CurveArcTable<'_>,
    tb: &CurveArcTable<'_>,
    alpha: f64,
    target: P3,
    mut u_lo: f64,
    mut u_hi: f64,
) -> Option<f64> {
    let eval_d = |u: f64| -> Option<f64> {
        let a = ta.point_at_fraction(u)?;
        let b = tb.point_at_fraction(u)?;
        let q = [
            a[0] + alpha * (b[0] - a[0]),
            a[1] + alpha * (b[1] - a[1]),
            a[2] + alpha * (b[2] - a[2]),
        ];
        let d2 = dist_sq(q, target);
        d2.is_finite().then(|| d2.sqrt())
    };
    if u_hi <= u_lo {
        return eval_d(u_lo);
    }
    let inv_phi = 0.618_033_988_749_894_9_f64;
    let mut x1 = u_hi - inv_phi * (u_hi - u_lo);
    let mut x2 = u_lo + inv_phi * (u_hi - u_lo);
    let mut f1 = eval_d(x1)?;
    let mut f2 = eval_d(x2)?;
    let mut best = f1.min(f2);
    for _ in 0..16 {
        if f1 < f2 {
            u_hi = x2;
            x2 = x1;
            f2 = f1;
            x1 = u_hi - inv_phi * (u_hi - u_lo);
            f1 = eval_d(x1)?;
            best = best.min(f1);
        } else {
            u_lo = x1;
            x1 = x2;
            f1 = f2;
            x2 = u_lo + inv_phi * (u_hi - u_lo);
            f2 = eval_d(x2)?;
            best = best.min(f2);
        }
    }
    Some(best)
}

enum QualifyOutcome {
    Pass,
    Fail {
        refined_u: Vec<f64>,
        saw_reverse_failure: bool,
    },
}

#[derive(Clone, Copy)]
pub(crate) struct RefitSpec {
    pub(crate) number: usize,
    pub(crate) degree: usize,
    pub(crate) tolerance: f64,
    pub(crate) closed: bool,
    pub(crate) initial_samples: usize,
}

fn qualify_refit_against_nurbs(
    ta: &CurveArcTable<'_>,
    tb: &CurveArcTable<'_>,
    samples: &[QualifySample],
    samples_bounded: bool,
    ctrls: &[Vec<P3>],
    knots: &[f64],
    spec: RefitSpec,
) -> Result<QualifyOutcome, i32> {
    let (degree, closed, tolerance) = (spec.degree, spec.closed, spec.tolerance);
    if !samples_bounded || samples.len() < 2 {
        return Err(ERR_NOT_CONVERGED);
    }
    let order = degree + 1;
    let mut fit_cvs: Vec<Vec<f64>> = Vec::with_capacity(ctrls.len());
    for ctrl in ctrls {
        if ctrl.len() < order || knots.len() != ctrl.len() + degree - 1 {
            return Err(ERR_INPUT);
        }
        let mut flat = Vec::with_capacity(ctrl.len() * 4);
        for p in ctrl {
            flat.extend_from_slice(&[p[0], p[1], p[2], 1.0]);
        }
        fit_cvs.push(flat);
    }
    let mut fit_curves = Vec::with_capacity(fit_cvs.len());
    for cvs in &fit_cvs {
        let nurbs = crate::nearest::Nurbs::new(order, knots, cvs, false).ok_or(ERR_INPUT)?;
        fit_curves.push(nurbs);
    }

    let number = ctrls.len();
    let mut extra_u = Vec::new();
    let mut failed = false;
    let mut saw_reverse_failure = false;

    for (k, fit_nurbs) in fit_curves.iter().enumerate() {
        let alpha = (k + 1) as f64 / (number as f64 + 1.0);
        let (t0_f, t1_f) = fit_nurbs.domain();
        let mut hint_t = t0_f;
        let mut q_all = Vec::with_capacity(samples.len());

        // Forward qualification: every adaptive sample on exact T_k must lie within
        // tolerance of the fitted curve.
        for (idx, s) in samples.iter().enumerate() {
            let q = [
                s.pa[0] + alpha * (s.pb[0] - s.pa[0]),
                s.pa[1] + alpha * (s.pb[1] - s.pa[1]),
                s.pa[2] + alpha * (s.pb[2] - s.pa[2]),
            ];
            q_all.push(q);
            let (d_local, t_local) =
                local_newton_distance(fit_nurbs, q, hint_t, t0_f, t1_f, closed);
            if d_local <= tolerance {
                hint_t = t_local;
                continue;
            }
            let closest = crate::nearest::search(fit_nurbs, q, closed);
            if closest.t.is_finite() {
                hint_t = closest.t;
            }
            if !closest.distance.is_finite() || closest.distance > tolerance {
                failed = true;
                if idx > 0 {
                    if let Some(prev) = samples.get(idx - 1) {
                        extra_u.push(0.5 * (prev.u + s.u));
                    }
                }
                if let Some(next) = samples.get(idx + 1) {
                    extra_u.push(0.5 * (s.u + next.u));
                }
            }
        }

        // Endpoint qualification for open curves.
        if !closed {
            if let (Some(&q0), Some(&q1)) = (q_all.first(), q_all.last()) {
                let d0 = dist_sq(fit_nurbs.point(t0_f), q0).sqrt();
                let d1 = dist_sq(fit_nurbs.point(t1_f), q1).sqrt();
                if !d0.is_finite() || !d1.is_finite() || d0 > tolerance || d1 > tolerance {
                    failed = true;
                    if let Some(s1) = samples.get(1) {
                        extra_u.push(0.5 * s1.u);
                    }
                    if let (Some(sn2), Some(sn1)) =
                        (samples.get(samples.len().saturating_sub(2)), samples.last())
                    {
                        extra_u.push(0.5 * (sn2.u + sn1.u));
                    }
                }
            }
        }

        // Reverse qualification: every knot span of the fitted curve must stay within
        // tolerance of the exact tween curve T_k (catches overshoot loops).
        let f_breaks = nurbs_breaks(fit_nurbs);
        let mut hint_idx = 0usize;
        for pair in f_breaks.windows(2) {
            let (Some(&f_lo), Some(&f_hi)) = (pair.first(), pair.get(1)) else {
                continue;
            };
            for r in 1..=SPAN_SUB_SAMPLES {
                let v = f_lo + (f_hi - f_lo) * (r as f64 / (SPAN_SUB_SAMPLES + 1) as f64);
                let p = fit_nurbs.point(v);
                if p.iter().any(|x| !x.is_finite()) {
                    failed = true;
                    saw_reverse_failure = true;
                    continue;
                }
                let win_lo = hint_idx.saturating_sub(12);
                let win_hi = (hint_idx + 13).min(q_all.len());
                let mut best_idx = hint_idx.min(q_all.len().saturating_sub(1));
                let mut best_d2 = f64::INFINITY;
                for (j, &q) in q_all.iter().enumerate().take(win_hi).skip(win_lo) {
                    let d2 = dist_sq(p, q);
                    if d2 < best_d2 {
                        best_d2 = d2;
                        best_idx = j;
                    }
                }
                if !best_d2.is_finite() || best_d2.sqrt() > tolerance {
                    for (j, &q) in q_all.iter().enumerate() {
                        let d2 = dist_sq(p, q);
                        if d2 < best_d2 {
                            best_d2 = d2;
                            best_idx = j;
                        }
                    }
                }
                hint_idx = best_idx;
                if !best_d2.is_finite() || best_d2.sqrt() > tolerance {
                    let u_lo = samples.get(best_idx.saturating_sub(1)).map_or(0.0, |s| s.u);
                    let u_hi = samples
                        .get((best_idx + 1).min(samples.len().saturating_sub(1)))
                        .map_or(1.0, |s| s.u);
                    let mut refined_d = refine_exact_tween_distance(ta, tb, alpha, p, u_lo, u_hi)
                        .unwrap_or(f64::INFINITY);
                    if closed && (best_idx == 0 || best_idx + 1 == samples.len()) {
                        let wrap_hi = samples.get(1).map_or(0.0, |s| s.u);
                        let wrap_lo = samples
                            .get(samples.len().saturating_sub(2))
                            .map_or(1.0, |s| s.u);
                        if let Some(d_a) =
                            refine_exact_tween_distance(ta, tb, alpha, p, 0.0, wrap_hi)
                        {
                            refined_d = refined_d.min(d_a);
                        }
                        if let Some(d_b) =
                            refine_exact_tween_distance(ta, tb, alpha, p, wrap_lo, 1.0)
                        {
                            refined_d = refined_d.min(d_b);
                        }
                    }
                    if !refined_d.is_finite() || refined_d > tolerance {
                        failed = true;
                        saw_reverse_failure = true;
                        if let Some(s_best) = samples.get(best_idx) {
                            extra_u.push(0.5 * (u_lo + s_best.u));
                            extra_u.push(0.5 * (s_best.u + u_hi));
                        }
                    }
                }
            }
        }
    }

    if !failed {
        return Ok(QualifyOutcome::Pass);
    }

    let mut next_u: Vec<f64> = if samples.len() <= MAX_ADAPTIVE_FIT_SAMPLES {
        samples.iter().map(|s| s.u).collect()
    } else {
        let step = (samples.len() - 1) as f64 / (MAX_ADAPTIVE_FIT_SAMPLES - 1) as f64;
        (0..MAX_ADAPTIVE_FIT_SAMPLES)
            .filter_map(|i| {
                let idx = ((i as f64) * step).round() as usize;
                samples.get(idx.min(samples.len() - 1)).map(|s| s.u)
            })
            .collect()
    };
    next_u.extend(extra_u);
    push_sorted_dedup(&mut next_u);
    if next_u.len() > MAX_ADAPTIVE_FIT_SAMPLES {
        let step = (next_u.len() - 1) as f64 / (MAX_ADAPTIVE_FIT_SAMPLES - 1) as f64;
        next_u = (0..MAX_ADAPTIVE_FIT_SAMPLES)
            .filter_map(|i| {
                let idx = ((i as f64) * step).round() as usize;
                next_u.get(idx.min(next_u.len() - 1)).copied()
            })
            .collect();
        push_sorted_dedup(&mut next_u);
    }
    Ok(QualifyOutcome::Fail {
        refined_u: next_u,
        saw_reverse_failure,
    })
}

pub(crate) fn tween_refit_nurbs_core(
    curve_a: &crate::nearest::Nurbs<'_>,
    curve_b: &crate::nearest::Nurbs<'_>,
    spec: RefitSpec,
    candidate: Option<(Vec<Vec<P3>>, Vec<f64>)>,
) -> Result<(Vec<Vec<P3>>, Vec<f64>), i32> {
    let RefitSpec {
        number,
        degree,
        tolerance,
        closed,
        initial_samples,
    } = spec;
    if number == 0
        || !(1..=MAX_REFIT_DEGREE).contains(&degree)
        || !tolerance.is_finite()
        || tolerance <= 0.0
        || initial_samples < 2
    {
        return Err(ERR_INPUT);
    }
    let ta = CurveArcTable::from_nurbs(curve_a)?;
    let tb = CurveArcTable::from_nurbs(curve_b)?;
    let (samples, bounded) = build_adaptive_samples(&ta, &tb, tolerance, initial_samples)?;

    let mut u_fit: Vec<f64>;
    let mut fit_tol = tolerance;

    if let Some((cand_ctrls, cand_knots)) = candidate {
        if cand_ctrls.len() == number {
            match qualify_refit_against_nurbs(
                &ta,
                &tb,
                &samples,
                bounded,
                &cand_ctrls,
                &cand_knots,
                spec,
            )? {
                QualifyOutcome::Pass => return Ok((cand_ctrls, cand_knots)),
                QualifyOutcome::Fail {
                    refined_u,
                    saw_reverse_failure,
                } => {
                    u_fit = refined_u;
                    if saw_reverse_failure {
                        fit_tol = (tolerance * 0.6).max(tolerance * 0.05);
                    }
                }
            }
        } else {
            return Err(ERR_INPUT);
        }
    } else {
        u_fit = if samples.len() <= MAX_ADAPTIVE_FIT_SAMPLES {
            samples.iter().map(|s| s.u).collect()
        } else {
            let step = (samples.len() - 1) as f64 / (MAX_ADAPTIVE_FIT_SAMPLES - 1) as f64;
            (0..MAX_ADAPTIVE_FIT_SAMPLES)
                .filter_map(|i| {
                    let idx = ((i as f64) * step).round() as usize;
                    samples.get(idx.min(samples.len() - 1)).map(|s| s.u)
                })
                .collect()
        };
        push_sorted_dedup(&mut u_fit);
    }

    let max_cv_limit = MAX_REFIT_CV + if closed { degree } else { 0 };
    for _round in 0..MAX_ADAPTIVE_ROUNDS {
        let mut pa = Vec::with_capacity(u_fit.len());
        let mut pb = Vec::with_capacity(u_fit.len());
        for &u in &u_fit {
            pa.push(ta.point_at_fraction(u).ok_or(-12)?);
            pb.push(tb.point_at_fraction(u).ok_or(-12)?);
        }
        let (ctrls, knots) = tween_refit_core(&pa, &pb, number, degree, fit_tol, closed)?;
        match qualify_refit_against_nurbs(&ta, &tb, &samples, bounded, &ctrls, &knots, spec)? {
            QualifyOutcome::Pass => return Ok((ctrls, knots)),
            QualifyOutcome::Fail {
                refined_u,
                saw_reverse_failure,
            } => {
                let cv_len = ctrls.first().map_or(0, Vec::len);
                if cv_len >= max_cv_limit && !saw_reverse_failure && refined_u.len() <= u_fit.len()
                {
                    return Err(ERR_NOT_CONVERGED);
                }
                if refined_u.len() > u_fit.len() {
                    u_fit = refined_u;
                } else {
                    // Add midpoints between existing fit samples when capacity allows.
                    let mut dense =
                        Vec::with_capacity((u_fit.len() * 2).min(MAX_ADAPTIVE_FIT_SAMPLES));
                    for pair in u_fit.windows(2) {
                        if let (Some(&a), Some(&b)) = (pair.first(), pair.get(1)) {
                            dense.push(a);
                            if dense.len() + 2 < MAX_ADAPTIVE_FIT_SAMPLES {
                                dense.push(0.5 * (a + b));
                            }
                        }
                    }
                    if let Some(&last) = u_fit.last() {
                        dense.push(last);
                    }
                    push_sorted_dedup(&mut dense);
                    u_fit = dense;
                }
                if saw_reverse_failure {
                    fit_tol = (fit_tol * 0.6).max(tolerance * 0.05);
                }
            }
        }
    }

    Err(ERR_NOT_CONVERGED)
}

/// Sample counts the TweenCurves command accepts.
const SAMPLE_RANGE: std::ops::RangeInclusive<usize> = 2..=9999;

/// A curve handed over in openNURBS form.
///
/// # Safety
/// Both pointers are readable for their counts.
unsafe fn source_nurbs<'a>(
    order: usize,
    rational: u8,
    knots: *const f64,
    knot_count: usize,
    cvs: *const f64,
    cv_doubles: usize,
) -> Result<crate::nearest::Nurbs<'a>, i32> {
    let (Some(knots), Some(cvs)) = (
        crate::checked_slice(knots, knot_count),
        crate::checked_slice(cvs, cv_doubles),
    ) else {
        return Err(ERR_NULL);
    };
    if knots.iter().chain(cvs).any(|v| !v.is_finite()) {
        return Err(-12);
    }
    crate::nearest::Nurbs::new(order, knots, cvs, rational == 1).ok_or(ERR_INPUT)
}

/// `count` points of `curve` at equal arc lengths from its start to its end, each length
/// met to `tolerance` as `arclength.PreparedLength.parameters_at` meets it.
fn equal_arc_samples(
    curve: &crate::nearest::Nurbs<'_>,
    count: usize,
    tolerance: f64,
) -> Result<Vec<P3>, i32> {
    let table = crate::arclength::ArcLengthTable::new(curve).ok_or(-12)?;
    (0..count)
        .map(|i| {
            let length = table.total() * i as f64 / (count - 1) as f64;
            let point = curve.point(table.param_at(curve, length, tolerance).ok_or(ERR_INPUT)?);
            let finite = point.iter().all(|v| v.is_finite());
            finite.then_some(point).ok_or(-12)
        })
        .collect()
}

/// Owned Tween Samples v1: for each of `number` tweens, `samples` points blended between
/// the equal-arc-length points of two exact NURBS curves (xyz, curve-major).
///
/// -23: number or samples out of range. All errors leave the outputs untouched.
///
/// # Safety
/// Input spans are readable for their declared counts; `output` is writable for
/// `capacity` values and `out_values` for one, apart from the inputs and each other.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_tween_samples_v1(
    order_a: usize,
    rational_a: u8,
    knots_a: *const f64,
    knot_count_a: usize,
    cvs_a: *const f64,
    cv_count_a: usize,
    order_b: usize,
    rational_b: u8,
    knots_b: *const f64,
    knot_count_b: usize,
    cvs_b: *const f64,
    cv_count_b: usize,
    number: usize,
    samples: usize,
    length_tolerance: f64,
    output: *mut f64,
    capacity: usize,
    out_values: *mut u64,
) -> i32 {
    if !crate::raw_span_is_valid(out_values, 1) || !crate::raw_span_is_valid(output, capacity) {
        return ERR_NULL;
    }
    let (Some(doubles_a), Some(doubles_b)) = (cv_count_a.checked_mul(4), cv_count_b.checked_mul(4))
    else {
        return -13;
    };
    let (Some(ka), Some(ca), Some(kb), Some(cb), Some(out), Some(used)) = (
        crate::nearest::region(knots_a, knot_count_a),
        crate::nearest::region(cvs_a, doubles_a),
        crate::nearest::region(knots_b, knot_count_b),
        crate::nearest::region(cvs_b, doubles_b),
        crate::nearest::region(output.cast_const(), capacity),
        crate::nearest::region(out_values.cast_const(), 1),
    ) else {
        return ERR_NULL;
    };
    if !crate::nearest::separate(&[ka, ca, kb, cb], &[out, used]) {
        return ERR_NULL;
    }
    if rational_a > 1 || rational_b > 1 {
        return ERR_INPUT;
    }
    if number == 0 || !SAMPLE_RANGE.contains(&samples) {
        return ERR_SAMPLES;
    }
    let Some(total) = number
        .checked_mul(samples * 3)
        .filter(|&total| total <= MAX_VALUES)
    else {
        return -13;
    };
    if capacity < total {
        return ERR_SIZE;
    }
    let (a, b) = match (
        source_nurbs(order_a, rational_a, knots_a, knot_count_a, cvs_a, doubles_a),
        source_nurbs(order_b, rational_b, knots_b, knot_count_b, cvs_b, doubles_b),
    ) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(code), _) | (_, Err(code)) => return code,
    };
    let (a, b) = match (
        equal_arc_samples(&a, samples, length_tolerance),
        equal_arc_samples(&b, samples, length_tolerance),
    ) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(code), _) | (_, Err(code)) => return code,
    };
    let mut rows = Vec::with_capacity(total);
    for curve in 0..number {
        let t = (curve + 1) as f64 / (number as f64 + 1.0);
        for (p, q) in a.iter().zip(&b) {
            rows.extend((0..3).map(|i| p[i] + t * (q[i] - p[i])));
        }
    }
    if rows.iter().any(|v| !v.is_finite()) {
        return -11;
    }
    std::ptr::copy_nonoverlapping(rows.as_ptr(), output, total);
    std::ptr::write(out_values, total as u64);
    0
}

/// Owned Tween Refit NURBS v2: refits the tweens of two exact NURBS curves.
///
/// First fits `samples` equal-arc-length points of each curve (see [`equal_arc_samples`]),
/// then qualifies that fit against the exact equal-arc-length tween of the curves (across
/// span interiors and adaptive sagitta subdivisions). A fit that passes within `tolerance`
/// is returned; otherwise, or when the points cannot be fitted, adaptively refines samples
/// on the exact curves and refits until qualification passes or refuses with
/// `ERR_NOT_CONVERGED`. -24: number, samples or tolerance out of range.
///
/// All errors leave `out_ctrl`, `out_knots`, `out_cv_count`, and `out_knot_count`
/// untouched. Caller-owned output buffers may be uninitialized.
///
/// # Safety
/// Input spans are readable for their declared counts; output spans are writable for
/// their declared capacities and non-overlapping with inputs and each other.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_tween_refit_nurbs_v2(
    order_a: usize,
    rational_a: u8,
    knots_a: *const f64,
    knot_count_a: usize,
    cvs_a: *const f64,
    cv_count_a: usize,
    order_b: usize,
    rational_b: u8,
    knots_b: *const f64,
    knot_count_b: usize,
    cvs_b: *const f64,
    cv_count_b: usize,
    number: usize,
    degree: usize,
    tolerance: f64,
    closed: u8,
    samples: usize,
    length_tolerance: f64,
    out_ctrl: *mut f64,
    ctrl_capacity: usize,
    out_knots: *mut f64,
    knot_capacity: usize,
    out_cv_count: *mut usize,
    out_knot_count: *mut usize,
) -> i32 {
    if out_cv_count.is_null()
        || out_knot_count.is_null()
        || !crate::raw_span_is_valid(out_cv_count, 1)
        || !crate::raw_span_is_valid(out_knot_count, 1)
        || !crate::raw_span_is_valid(out_ctrl, ctrl_capacity)
        || !crate::raw_span_is_valid(out_knots, knot_capacity)
    {
        return ERR_NULL;
    }
    let Some(cv_doubles_a) = cv_count_a.checked_mul(4) else {
        return -13;
    };
    let Some(cv_doubles_b) = cv_count_b.checked_mul(4) else {
        return -13;
    };
    let (
        Some(ra_k),
        Some(ra_c),
        Some(rb_k),
        Some(rb_c),
        Some(ro_c),
        Some(ro_k),
        Some(ro_cv),
        Some(ro_kn),
    ) = (
        crate::nearest::region(knots_a, knot_count_a),
        crate::nearest::region(cvs_a, cv_doubles_a),
        crate::nearest::region(knots_b, knot_count_b),
        crate::nearest::region(cvs_b, cv_doubles_b),
        crate::nearest::region(out_ctrl.cast_const(), ctrl_capacity),
        crate::nearest::region(out_knots.cast_const(), knot_capacity),
        crate::nearest::region(out_cv_count.cast_const(), 1),
        crate::nearest::region(out_knot_count.cast_const(), 1),
    )
    else {
        return ERR_NULL;
    };
    if !crate::nearest::separate(&[ra_k, ra_c, rb_k, rb_c], &[ro_c, ro_k, ro_cv, ro_kn]) {
        return ERR_NULL;
    }

    if rational_a > 1 || rational_b > 1 || closed > 1 || !(1..=MAX_REFIT_DEGREE).contains(&degree) {
        return ERR_INPUT;
    }
    if number == 0 || !SAMPLE_RANGE.contains(&samples) || !tolerance.is_finite() || tolerance <= 0.0
    {
        return ERR_REFIT_REQUEST;
    }

    let (na, nb) = match (
        source_nurbs(
            order_a,
            rational_a,
            knots_a,
            knot_count_a,
            cvs_a,
            cv_doubles_a,
        ),
        source_nurbs(
            order_b,
            rational_b,
            knots_b,
            knot_count_b,
            cvs_b,
            cv_doubles_b,
        ),
    ) {
        (Ok(na), Ok(nb)) => (na, nb),
        (Err(code), _) | (_, Err(code)) => return code,
    };
    let (pa, pb) = match (
        equal_arc_samples(&na, samples, length_tolerance),
        equal_arc_samples(&nb, samples, length_tolerance),
    ) {
        (Ok(pa), Ok(pb)) => (pa, pb),
        (Err(code), _) | (_, Err(code)) => return code,
    };
    let candidate = tween_refit_core(&pa, &pb, number, degree, tolerance, closed == 1).ok();

    let spec = RefitSpec {
        number,
        degree,
        tolerance,
        closed: closed == 1,
        initial_samples: samples,
    };
    let (ctrls, knots) = match tween_refit_nurbs_core(&na, &nb, spec, candidate) {
        Ok(res) => res,
        Err(code) => return code,
    };

    let cv_count = ctrls.first().map_or(0, Vec::len);
    let knot_count = knots.len();
    let Some(ctrl_total) = number
        .checked_mul(cv_count)
        .and_then(|v| v.checked_mul(3))
        .filter(|&v| v <= MAX_VALUES)
    else {
        return -13;
    };
    if ctrl_capacity < ctrl_total || knot_capacity < knot_count {
        return ERR_SIZE;
    }
    if ctrls
        .iter()
        .flatten()
        .flatten()
        .chain(&knots)
        .any(|v| !v.is_finite())
    {
        return -11;
    }

    let mut packed_ctrl = Vec::with_capacity(ctrl_total);
    for row in &ctrls {
        for p in row {
            packed_ctrl.extend_from_slice(p);
        }
    }
    unsafe {
        std::ptr::copy_nonoverlapping(packed_ctrl.as_ptr(), out_ctrl, ctrl_total);
        std::ptr::copy_nonoverlapping(knots.as_ptr(), out_knots, knot_count);
        std::ptr::write(out_cv_count, cv_count);
        std::ptr::write(out_knot_count, knot_count);
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fractions_are_strictly_interior() {
        let a = [0., 0., 0., 1.];
        let b = [0., 10., 0., 1.];
        let mut out = [0.; 12];
        let mut used = 0;
        let rc = unsafe {
            narwhal_pure_core_tween_controls(
                a.as_ptr(),
                b.as_ptr(),
                1,
                3,
                out.as_mut_ptr(),
                out.len(),
                &mut used,
            )
        };
        assert_eq!(rc, 0);
        assert_eq!(used, 12);
        assert_eq!([out[1], out[5], out[9]], [2.5, 5., 7.5]);
    }

    fn eval_open_nurbs(ctrl: &[P3], knots: &[f64], degree: usize, u: f64) -> P3 {
        let full = full_knots_from_sdk(knots, false);
        eval_bspline(ctrl, &full, degree, u)
    }

    fn is_clamped_uniform_knots(knots: &[f64], cv_count: usize, degree: usize) -> bool {
        if knots.len() != cv_count + degree - 1 {
            return false;
        }
        let inner = cv_count - degree - 1;
        for &k in &knots[..degree] {
            if k.abs() > 1e-12 {
                return false;
            }
        }
        for i in 0..inner {
            let expected = (i + 1) as f64 / (inner + 1) as f64;
            if (knots[degree + i] - expected).abs() > 1e-12 {
                return false;
            }
        }
        for &k in &knots[degree + inner..] {
            if (k - 1.0).abs() > 1e-12 {
                return false;
            }
        }
        true
    }

    #[test]
    fn refit_incompatible_curves_within_tolerance_and_uniform_knots() {
        // Curve A: degree-3 NURBS with 6 control points (clamped uniform knots).
        let ctrl_a: Vec<P3> = vec![
            [0.0, 0.0, 0.0],
            [2.0, 1.5, 0.2],
            [4.0, -1.0, 0.5],
            [6.0, 2.0, -0.3],
            [8.0, 0.5, 0.4],
            [10.0, 0.0, 0.0],
        ];
        let knots_a = vec![0.0, 0.0, 0.0, 1.0 / 3.0, 2.0 / 3.0, 1.0, 1.0, 1.0];

        // Curve B: degree-3 NURBS with 9 control points and non-uniform knots.
        let ctrl_b: Vec<P3> = vec![
            [0.0, 10.0, 0.0],
            [1.0, 12.0, 1.0],
            [2.5, 8.5, -0.5],
            [4.0, 11.5, 0.8],
            [5.5, 9.0, 0.0],
            [6.5, 13.0, -0.6],
            [7.5, 9.5, 0.7],
            [9.0, 11.0, 0.2],
            [10.0, 10.0, 0.0],
        ];
        let knots_b = vec![0.0, 0.0, 0.0, 0.1, 0.25, 0.42, 0.65, 0.85, 1.0, 1.0, 1.0];

        let m = 200;
        let sa: Vec<P3> = (0..m)
            .map(|i| eval_open_nurbs(&ctrl_a, &knots_a, 3, i as f64 / (m - 1) as f64))
            .collect();
        let sb: Vec<P3> = (0..m)
            .map(|i| eval_open_nurbs(&ctrl_b, &knots_b, 3, i as f64 / (m - 1) as f64))
            .collect();

        let tol = 0.01;
        let (ctrls, knots) = tween_refit_core(&sa, &sb, 1, 3, tol, false).expect("refit ok");
        assert_eq!(ctrls.len(), 1);
        let cv_count = ctrls[0].len();
        assert!(cv_count >= 4 && cv_count < m, "cv_count={cv_count}");
        assert!(
            is_clamped_uniform_knots(&knots, cv_count, 3),
            "knots must be clamped uniform: {knots:?}"
        );

        // Check deviation from midpoint tween samples is <= tolerance.
        let full = full_knots_from_sdk(&knots, false);
        let mid: Vec<P3> = sa
            .iter()
            .zip(&sb)
            .map(|(a, b)| {
                [
                    0.5 * (a[0] + b[0]),
                    0.5 * (a[1] + b[1]),
                    0.5 * (a[2] + b[2]),
                ]
            })
            .collect();
        // Dense evaluation of fitted curve to measure closest-point deviation.
        let dense: Vec<P3> = (0..=800)
            .map(|i| eval_bspline(&ctrls[0], &full, 3, i as f64 / 800.0))
            .collect();
        let max_dev = mid
            .iter()
            .map(|&q| {
                dense
                    .iter()
                    .map(|&c| dist_sq(c, q))
                    .fold(f64::INFINITY, f64::min)
                    .sqrt()
            })
            .fold(0.0_f64, f64::max);
        assert!(max_dev <= tol, "max_dev={max_dev} exceeded tol={tol}");
    }

    #[test]
    fn refit_three_tweens_monotone_in_blend_parameter() {
        let m = 200;
        let sa: Vec<P3> = (0..m)
            .map(|i| {
                let u = i as f64 / (m - 1) as f64;
                [10.0 * u, (u * std::f64::consts::PI).dsin(), 0.0]
            })
            .collect();
        let sb: Vec<P3> = (0..m)
            .map(|i| {
                let u = i as f64 / (m - 1) as f64;
                [
                    10.0 * u,
                    10.0 + 1.5 * (2.0 * u * std::f64::consts::PI).dsin(),
                    0.5 * (u * std::f64::consts::PI).dsin(),
                ]
            })
            .collect();

        let tol = 0.01;
        let (ctrls, knots) = tween_refit_core(&sa, &sb, 3, 3, tol, false).expect("refit 3 ok");
        assert_eq!(ctrls.len(), 3);
        let full = full_knots_from_sdk(&knots, false);
        assert!(is_clamped_uniform_knots(&knots, ctrls[0].len(), 3));

        for i in 0..50 {
            let u = i as f64 / 49.0;
            let p0 = eval_bspline(&ctrls[0], &full, 3, u);
            let p1 = eval_bspline(&ctrls[1], &full, 3, u);
            let p2 = eval_bspline(&ctrls[2], &full, 3, u);
            let dist_to_a = |p: P3| {
                sa.iter()
                    .map(|&a| dist_sq(p, a))
                    .fold(f64::INFINITY, f64::min)
                    .sqrt()
            };
            let d0 = dist_to_a(p0);
            let d1 = dist_to_a(p1);
            let d2 = dist_to_a(p2);
            assert!(
                d0 < d1 && d1 < d2,
                "sample {i} not strictly monotone: d0={d0}, d1={d1}, d2={d2}"
            );
        }
    }

    #[test]
    fn refit_c_abi_is_atomic_on_errors_and_roundtrips() {
        let m = 40;
        let a: Vec<f64> = (0..m)
            .flat_map(|i| [i as f64 / (m - 1) as f64 * 10.0, 0.0, 0.0])
            .collect();
        let b: Vec<f64> = (0..m)
            .flat_map(|i| [i as f64 / (m - 1) as f64 * 10.0, 4.0, 0.0])
            .collect();
        let mut out_c = [13.0; 24];
        let mut out_k = [17.0; 10];
        let mut cv_count = 777;
        let mut knot_count = 888;

        // Invalid tolerance leaves all outputs untouched.
        let rc = unsafe {
            narwhal_pure_core_tween_refit_v1(
                a.as_ptr(),
                b.as_ptr(),
                m,
                1,
                3,
                0.0,
                0,
                out_c.as_mut_ptr(),
                out_c.len(),
                out_k.as_mut_ptr(),
                out_k.len(),
                &mut cv_count,
                &mut knot_count,
            )
        };
        assert_eq!(rc, ERR_INPUT);
        assert_eq!(out_c, [13.0; 24]);
        assert_eq!(out_k, [17.0; 10]);
        assert_eq!(cv_count, 777);
        assert_eq!(knot_count, 888);

        // Too-small ctrl buffer returns ERR_SIZE atomically.
        let rc = unsafe {
            narwhal_pure_core_tween_refit_v1(
                a.as_ptr(),
                b.as_ptr(),
                m,
                1,
                3,
                0.01,
                0,
                out_c.as_mut_ptr(),
                3,
                out_k.as_mut_ptr(),
                out_k.len(),
                &mut cv_count,
                &mut knot_count,
            )
        };
        assert_eq!(rc, ERR_SIZE);
        assert_eq!(cv_count, 777);
        assert_eq!(knot_count, 888);

        // Valid straight-line tween fits at minimal 4 CVs, uniform knots, y=2.0.
        let rc = unsafe {
            narwhal_pure_core_tween_refit_v1(
                a.as_ptr(),
                b.as_ptr(),
                m,
                1,
                3,
                0.01,
                0,
                out_c.as_mut_ptr(),
                out_c.len(),
                out_k.as_mut_ptr(),
                out_k.len(),
                &mut cv_count,
                &mut knot_count,
            )
        };
        assert_eq!(rc, 0);
        assert_eq!(cv_count, 4);
        assert_eq!(knot_count, 6);
        assert!(is_clamped_uniform_knots(&out_k[..knot_count], cv_count, 3));
        for i in 0..cv_count {
            assert!((out_c[i * 3 + 1] - 2.0).abs() < 1e-12);
        }
    }

    #[test]
    fn refit_closed_curves_and_unconverged_refusal() {
        let m = 120;
        let sa: Vec<P3> = (0..m)
            .map(|i| {
                let a = 2.0 * std::f64::consts::PI * i as f64 / (m - 1) as f64;
                [2.0 * a.dcos(), 2.0 * a.dsin(), 0.0]
            })
            .collect();
        let sb: Vec<P3> = (0..m)
            .map(|i| {
                let a = 2.0 * std::f64::consts::PI * i as f64 / (m - 1) as f64;
                [4.0 * a.dcos(), 3.0 * a.dsin(), 2.0]
            })
            .collect();
        let (ctrls, knots) = tween_refit_core(&sa, &sb, 1, 3, 0.01, true).expect("closed refit ok");
        assert_eq!(ctrls.len(), 1);
        let ncp = ctrls[0].len();
        assert_eq!(knots.len(), ncp + 2);
        // Periodic uniform knots have unit spacing.
        for w in knots.windows(2) {
            assert!((w[1] - w[0] - 1.0).abs() < 1e-12);
        }
        // Unconverged tight tolerance on high-frequency zigzag returns ERR_NOT_CONVERGED.
        let zig_a: Vec<P3> = (0..20)
            .map(|i| [i as f64, if i % 2 == 0 { 0.0 } else { 5.0 }, 0.0])
            .collect();
        let zig_b: Vec<P3> = (0..20)
            .map(|i| [i as f64, if i % 2 == 0 { 10.0 } else { 15.0 }, 0.0])
            .collect();
        assert_eq!(
            tween_refit_core(&zig_a, &zig_b, 1, 3, 1e-6, false),
            Err(ERR_NOT_CONVERGED)
        );
    }

    #[test]
    fn refit_c_abi_rejects_oversized_samples_before_alloc_and_handles_closed_deg1_n4() {
        let mut out_c = [9.0; 12];
        let mut out_k = [9.0; 4];
        let mut cv_count = 111;
        let mut knot_count = 222;
        // sample_count > MAX_REFIT_SAMPLES rejected before reading input pointers or allocating.
        let rc = unsafe {
            narwhal_pure_core_tween_refit_v1(
                std::ptr::null(),
                std::ptr::null(),
                MAX_REFIT_SAMPLES + 1,
                1,
                3,
                0.01,
                0,
                out_c.as_mut_ptr(),
                out_c.len(),
                out_k.as_mut_ptr(),
                out_k.len(),
                &mut cv_count,
                &mut knot_count,
            )
        };
        assert_eq!(rc, ERR_INPUT);
        assert_eq!(cv_count, 111);
        assert_eq!(knot_count, 222);

        // number = usize::MAX with valid sample_count = 10 returns -13 before any allocation.
        let ten_pts = [0.0_f64; 30];
        let rc = unsafe {
            narwhal_pure_core_tween_refit_v1(
                ten_pts.as_ptr(),
                ten_pts.as_ptr(),
                10,
                usize::MAX,
                3,
                0.01,
                0,
                out_c.as_mut_ptr(),
                out_c.len(),
                out_k.as_mut_ptr(),
                out_k.len(),
                &mut cv_count,
                &mut knot_count,
            )
        };
        assert_eq!(rc, -13);
        assert_eq!(out_c, [9.0; 12]);
        assert_eq!(out_k, [9.0; 4]);
        assert_eq!(cv_count, 111);
        assert_eq!(knot_count, 222);

        // degree=1, closed=true, n=4 (distinct triangle + repeated seam point -> 3 distinct, cv=4).
        let a = [0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 1.0, 2.0, 0.0, 0.0, 0.0, 0.0];
        let b = [0.0, 0.0, 2.0, 2.0, 0.0, 2.0, 1.0, 2.0, 2.0, 0.0, 0.0, 2.0];
        let rc = unsafe {
            narwhal_pure_core_tween_refit_v1(
                a.as_ptr(),
                b.as_ptr(),
                4,
                1,
                1,
                0.01,
                1,
                out_c.as_mut_ptr(),
                out_c.len(),
                out_k.as_mut_ptr(),
                out_k.len(),
                &mut cv_count,
                &mut knot_count,
            )
        };
        assert_eq!(rc, 0);
        assert_eq!(cv_count, 4);
        assert_eq!(knot_count, 4);
        for i in 0..cv_count {
            assert!((out_c[i * 3 + 2] - 1.0).abs() < 1e-10);
        }
    }

    fn build_translated_spline_lobes(
        lobe_count: usize,
        y_base: f64,
        amp: f64,
    ) -> (Vec<f64>, Vec<f64>) {
        // Concatenated C1-smooth cubic lobes (two Bezier halves per lobe with horizontal
        // tangents at troughs x=k and peaks x=k+0.5): every lobe [k, k+1] is an exact
        // rigid translation of lobe [0, 1] with y(k)=y_base and identical arc length.
        let mut cvs = Vec::with_capacity((lobe_count * 6 + 1) * 4);
        cvs.extend_from_slice(&[0.0, y_base, 0.0, 1.0]);
        for k in 0..lobe_count {
            let x0 = k as f64;
            cvs.extend_from_slice(&[x0 + 0.15, y_base, 0.0, 1.0]);
            cvs.extend_from_slice(&[x0 + 0.35, y_base + amp, 0.0, 1.0]);
            cvs.extend_from_slice(&[x0 + 0.5, y_base + amp, 0.0, 1.0]);
            cvs.extend_from_slice(&[x0 + 0.65, y_base + amp, 0.0, 1.0]);
            cvs.extend_from_slice(&[x0 + 0.85, y_base, 0.0, 1.0]);
            cvs.extend_from_slice(&[x0 + 1.0, y_base, 0.0, 1.0]);
        }
        let mut knots = vec![0.0; 3];
        for k in 0..lobe_count {
            let kf = k as f64;
            if k > 0 {
                knots.extend_from_slice(&[kf, kf, kf]);
            }
            let mid = kf + 0.5;
            knots.extend_from_slice(&[mid, mid, mid]);
        }
        let end_k = lobe_count as f64;
        knots.extend_from_slice(&[end_k, end_k, end_k]);
        (knots, cvs)
    }

    #[test]
    fn between_samples_excursion_199_lobes_never_accepts_straight_line() {
        // Counterexample: 199 translated cubic lobes at sample_number=200 (one interval per lobe).
        // Every equal-arc-length sample lands at y=0 (curve A) and y=10 (curve B), so sample-only
        // fitting sees zero sampled error and accepts a straight line y=5.0.
        let lobes = 199;
        let (ka, ca) = build_translated_spline_lobes(lobes, 0.0, 1.5);
        let (kb, cb) = build_translated_spline_lobes(lobes, 10.0, 1.5);
        let na = crate::nearest::Nurbs::new(4, &ka, &ca, false).unwrap();
        let nb = crate::nearest::Nurbs::new(4, &kb, &cb, false).unwrap();
        let ta = CurveArcTable::from_nurbs(&na).unwrap();
        let tb = CurveArcTable::from_nurbs(&nb).unwrap();

        // Confirm the 200 equal-length samples miss every lobe peak and yield a straight-line candidate.
        let m = 200;
        let sa: Vec<P3> = (0..m)
            .map(|i| ta.point_at_fraction(i as f64 / (m - 1) as f64).unwrap())
            .collect();
        let sb: Vec<P3> = (0..m)
            .map(|i| tb.point_at_fraction(i as f64 / (m - 1) as f64).unwrap())
            .collect();
        for (pa, pb) in sa.iter().zip(&sb) {
            assert!(pa[1].abs() < 1e-10, "sample missed baseline: {pa:?}");
            assert!(
                (pb[1] - 10.0).abs() < 1e-10,
                "sample missed baseline: {pb:?}"
            );
        }
        let cand =
            tween_refit_core(&sa, &sb, 1, 3, 0.01, false).expect("sample-only fits straight line");
        assert_eq!(cand.0[0].len(), 4);

        // Exact-curve qualification rejects the straight-line candidate and refuses when 256 CVs
        // cannot capture 199 lobes within tolerance=0.01.
        let spec = RefitSpec {
            number: 1,
            degree: 3,
            tolerance: 0.01,
            closed: false,
            initial_samples: 200,
        };
        let res = tween_refit_nurbs_core(&na, &nb, spec, Some(cand));
        assert_eq!(res, Err(ERR_NOT_CONVERGED));
    }

    #[test]
    fn between_samples_excursion_adaptive_refit_captures_missed_lobes_within_tolerance() {
        // 19 translated cubic lobes sampled at 20 equal-length points (one interval per lobe):
        // sample-only fitting produces a 4-CV straight line with zero sampled error, whereas
        // adaptive qualification against the exact curves detects the 0.8-unit excursions (80x tol),
        // refines, and produces a degree-3 NURBS that tracks every lobe peak within tolerance.
        let lobes = 19;
        let (ka, ca) = build_translated_spline_lobes(lobes, 0.0, 0.8);
        let (kb, cb) = build_translated_spline_lobes(lobes, 10.0, 0.8);
        let na = crate::nearest::Nurbs::new(4, &ka, &ca, false).unwrap();
        let nb = crate::nearest::Nurbs::new(4, &kb, &cb, false).unwrap();
        let ta = CurveArcTable::from_nurbs(&na).unwrap();
        let tb = CurveArcTable::from_nurbs(&nb).unwrap();

        let m = 20;
        let sa: Vec<P3> = (0..m)
            .map(|i| ta.point_at_fraction(i as f64 / (m - 1) as f64).unwrap())
            .collect();
        let sb: Vec<P3> = (0..m)
            .map(|i| tb.point_at_fraction(i as f64 / (m - 1) as f64).unwrap())
            .collect();
        let cand =
            tween_refit_core(&sa, &sb, 1, 3, 0.01, false).expect("sample-only fits straight line");
        assert_eq!(cand.0[0].len(), 4);

        let tol = 0.01;
        let spec = RefitSpec {
            number: 1,
            degree: 3,
            tolerance: tol,
            closed: false,
            initial_samples: m,
        };
        let (ctrls, knots) =
            tween_refit_nurbs_core(&na, &nb, spec, Some(cand)).expect("adaptive refit succeeds");
        assert!(
            ctrls[0].len() > 4,
            "must refine beyond straight line: {}",
            ctrls[0].len()
        );
        assert!(is_clamped_uniform_knots(&knots, ctrls[0].len(), 3));

        let fit_cvs: Vec<f64> = ctrls[0]
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], 1.0])
            .collect();
        let fit_nurbs = crate::nearest::Nurbs::new(4, &knots, &fit_cvs, false).unwrap();
        // Verify at every lobe peak (u = (k + 0.5) / lobes) that the fitted curve stays within tol.
        for k in 0..lobes {
            let u_peak = (k as f64 + 0.5) / lobes as f64;
            let pa = ta.point_at_fraction(u_peak).unwrap();
            let pb = tb.point_at_fraction(u_peak).unwrap();
            let q = [
                0.5 * (pa[0] + pb[0]),
                0.5 * (pa[1] + pb[1]),
                0.5 * (pa[2] + pb[2]),
            ];
            let closest = crate::nearest::search(&fit_nurbs, q, false);
            assert!(
                closest.distance <= tol,
                "lobe {k} peak error {} > tol {tol}",
                closest.distance
            );
        }
    }

    #[test]
    fn refit_nurbs_c_abi_maybe_uninit_err_size_ok_and_overlap_guard() {
        use std::mem::MaybeUninit;

        let ka = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let ca = [
            0.0, 0.0, 0.0, 1.0, 3.0, 2.0, 0.0, 1.0, 7.0, 2.0, 0.0, 1.0, 10.0, 0.0, 0.0, 1.0,
        ];
        let kb = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let cb = [
            0.0, 10.0, 0.0, 1.0, 3.0, 12.0, 0.0, 1.0, 7.0, 12.0, 0.0, 1.0, 10.0, 10.0, 0.0, 1.0,
        ];

        // ERR_SIZE on MaybeUninit buffers must leave out_cv_count / out_knot_count untouched.
        let mut small_c = [MaybeUninit::<f64>::uninit(); 3];
        let mut big_k = [MaybeUninit::<f64>::uninit(); 16];
        let mut cv_count = MaybeUninit::<usize>::new(777);
        let mut knot_count = MaybeUninit::<usize>::new(888);
        let rc = unsafe {
            narwhal_pure_core_tween_refit_nurbs_v2(
                4,
                0,
                ka.as_ptr(),
                ka.len(),
                ca.as_ptr(),
                4,
                4,
                0,
                kb.as_ptr(),
                kb.len(),
                cb.as_ptr(),
                4,
                1,
                3,
                0.01,
                0,
                200,
                0.01,
                small_c.as_mut_ptr().cast::<f64>(),
                small_c.len(),
                big_k.as_mut_ptr().cast::<f64>(),
                big_k.len(),
                cv_count.as_mut_ptr(),
                knot_count.as_mut_ptr(),
            )
        };
        assert_eq!(rc, ERR_SIZE);
        assert_eq!(unsafe { cv_count.assume_init() }, 777);
        assert_eq!(unsafe { knot_count.assume_init() }, 888);

        // Overlapping output aliases out_cv_count -> ERR_NULL before reading/writing.
        let mut out_c = [MaybeUninit::<f64>::uninit(); 256 * 3];
        let mut out_k = [MaybeUninit::<f64>::uninit(); 260];
        let rc_overlap = unsafe {
            narwhal_pure_core_tween_refit_nurbs_v2(
                4,
                0,
                ka.as_ptr(),
                ka.len(),
                ca.as_ptr(),
                4,
                4,
                0,
                kb.as_ptr(),
                kb.len(),
                cb.as_ptr(),
                4,
                1,
                3,
                0.01,
                0,
                200,
                0.01,
                out_c.as_mut_ptr().cast::<f64>(),
                out_c.len(),
                out_k.as_mut_ptr().cast::<f64>(),
                out_k.len(),
                out_c.as_mut_ptr().cast::<usize>(),
                knot_count.as_mut_ptr(),
            )
        };
        assert_eq!(rc_overlap, ERR_NULL);

        // OK case writes valid initialized outputs into MaybeUninit buffers.
        let rc_ok = unsafe {
            narwhal_pure_core_tween_refit_nurbs_v2(
                4,
                0,
                ka.as_ptr(),
                ka.len(),
                ca.as_ptr(),
                4,
                4,
                0,
                kb.as_ptr(),
                kb.len(),
                cb.as_ptr(),
                4,
                1,
                3,
                0.01,
                0,
                200,
                0.01,
                out_c.as_mut_ptr().cast::<f64>(),
                out_c.len(),
                out_k.as_mut_ptr().cast::<f64>(),
                out_k.len(),
                cv_count.as_mut_ptr(),
                knot_count.as_mut_ptr(),
            )
        };
        assert_eq!(rc_ok, 0);
        let cv_n = unsafe { cv_count.assume_init() };
        let kn_n = unsafe { knot_count.assume_init() };
        assert!((4..=MAX_REFIT_CV).contains(&cv_n));
        assert_eq!(kn_n, cv_n + 2);
        let init_k: Vec<f64> = (0..kn_n)
            .map(|i| unsafe { out_k[i].assume_init() })
            .collect();
        assert!(is_clamped_uniform_knots(&init_k, cv_n, 3));
    }
}
