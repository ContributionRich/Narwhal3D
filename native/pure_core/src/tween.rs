//! Batched compatible NURBS control interpolation for TweenCurves.
const ERR_NULL: i32 = -1;
const ERR_INPUT: i32 = -2;
const ERR_SIZE: i32 = -3;
const ERR_SINGULAR: i32 = -4;
const ERR_NOT_CONVERGED: i32 = -21;
const MAX_VALUES: usize = 50_000_000;
const MAX_REFIT_SAMPLES: usize = 100_000;
const MAX_REFIT_CV: usize = 256;
const MAX_REFIT_DEGREE: usize = 11;
const PARAM_REFINE_ITERS: usize = 3;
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

fn fit_one(
    pts: &[P3],
    params: &[f64],
    n: usize,
    degree: usize,
    closed: bool,
) -> Option<(Vec<P3>, Vec<f64>)> {
    if closed {
        crate::fit::fit_closed(pts, params, n, degree)
    } else {
        let ends = crate::fit::Ends {
            start: pts[0],
            end: pts[pts.len() - 1],
            tangents: None,
        };
        crate::fit::fit_open(pts, params, n, degree, &ends)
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

    for &n in &candidates {
        let target_tol = if n < n_max {
            tolerance * 0.5
        } else {
            tolerance
        };
        let mut ctrls: Vec<Vec<P3>> = Vec::with_capacity(number);
        let mut shared_knots: Option<Vec<f64>> = None;
        let mut all_ok = true;

        for (k, row) in rows.iter().enumerate() {
            let mut params = base_params[k].clone();
            let Some((mut ctrl, mut knots)) = fit_one(row, &params, n, degree, closed) else {
                saw_singular = true;
                all_ok = false;
                break;
            };
            let mut full = full_knots_from_sdk(&knots, closed);
            let mut err = max_sample_error(row, &params, &ctrl, &full, degree, closed);

            if err > target_tol {
                for _ in 0..PARAM_REFINE_ITERS {
                    refine_params_once(row, &mut params, &ctrl, &full, degree, closed);
                    let Some((next_ctrl, next_knots)) = fit_one(row, &params, n, degree, closed)
                    else {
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
                all_ok = false;
                break;
            }
            if shared_knots.is_none() {
                shared_knots = Some(knots);
            }
            ctrls.push(ctrl);
        }

        if all_ok {
            if let Some(knots) = shared_knots {
                return Ok((ctrls, knots));
            }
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
                [10.0 * u, (u * std::f64::consts::PI).sin(), 0.0]
            })
            .collect();
        let sb: Vec<P3> = (0..m)
            .map(|i| {
                let u = i as f64 / (m - 1) as f64;
                [
                    10.0 * u,
                    10.0 + 1.5 * (2.0 * u * std::f64::consts::PI).sin(),
                    0.5 * (u * std::f64::consts::PI).sin(),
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
                [2.0 * a.cos(), 2.0 * a.sin(), 0.0]
            })
            .collect();
        let sb: Vec<P3> = (0..m)
            .map(|i| {
                let a = 2.0 * std::f64::consts::PI * i as f64 / (m - 1) as f64;
                [4.0 * a.cos(), 3.0 * a.sin(), 2.0]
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
}
