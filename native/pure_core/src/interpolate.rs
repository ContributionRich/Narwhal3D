//! Dense global point interpolation matching Narwhal's Python reference.

use crate::fit::{first_largest, py_sum};

/// Python `x ** 2` for a float: the correctly rounded square, which is the IEEE
/// product on every platform (portable math, see `detmath`).
fn py_square(x: f64) -> f64 {
    x * x
}

const ERR_NULL: i32 = -1;
const ERR_INPUT: i32 = -2;
const ERR_SIZE: i32 = -3;
const ERR_SINGULAR: i32 = -4;
const MAX_POINTS: usize = 2048;
pub type Interpolation = (Vec<[f64; 3]>, Vec<f64>, usize);

fn parameters(points: &[[f64; 3]], style: u8) -> Result<Vec<f64>, i32> {
    let n = points.len();
    if n < 2 || style > 2 {
        return Err(ERR_INPUT);
    }
    if style == 0 {
        return Ok((0..n).map(|i| i as f64 / (n - 1) as f64).collect());
    }
    let mut deltas = Vec::with_capacity(n - 1);
    for pair in points.windows(2) {
        let d = py_sum(pair[0].iter().zip(pair[1]).map(|(a, b)| py_square(b - a))).sqrt();
        if d <= 0.0 || !d.is_finite() {
            return Err(ERR_INPUT);
        }
        deltas.push(if style == 2 { d.sqrt() } else { d });
    }
    let total: f64 = py_sum(deltas.iter().copied());
    let mut out = vec![0.0];
    let mut acc = 0.0;
    for d in deltas {
        acc += d;
        out.push(acc / total);
    }
    *out.last_mut().unwrap() = 1.0;
    Ok(out)
}

fn knots(params: &[f64], p: usize) -> Vec<f64> {
    let n = params.len();
    let mut out = vec![0.0; p + 1];
    for j in 1..n - p {
        out.push(py_sum(params[j..j + p].iter().copied()) / p as f64);
    }
    out.extend(std::iter::repeat_n(1.0, p + 1));
    out
}
fn span(ncv: usize, p: usize, u: f64, k: &[f64]) -> usize {
    let n = ncv - 1;
    if u >= k[n + 1] {
        return n;
    }
    if u <= k[p] {
        return p;
    }
    let (mut lo, mut hi) = (p, n + 1);
    let mut m = (lo + hi) / 2;
    while u < k[m] || u >= k[m + 1] {
        if u < k[m] {
            hi = m
        } else {
            lo = m
        };
        m = (lo + hi) / 2;
    }
    m
}
pub(crate) fn basis(s: usize, u: f64, p: usize, k: &[f64]) -> Vec<f64> {
    let mut n = vec![0.0; p + 1];
    let mut l = vec![0.0; p + 1];
    let mut r = vec![0.0; p + 1];
    n[0] = 1.0;
    for j in 1..=p {
        l[j] = u - k[s + 1 - j];
        r[j] = k[s + j] - u;
        let mut saved = 0.0;
        for q in 0..j {
            let den = r[q + 1] + l[j - q];
            let tmp = if den != 0.0 { n[q] / den } else { 0.0 };
            n[q] = saved + r[q + 1] * tmp;
            saved = l[j - q] * tmp;
        }
        n[j] = saved;
    }
    n
}
#[allow(clippy::needless_range_loop)]
pub(crate) fn solve(points: &[[f64; 3]], degree: usize, style: u8) -> Result<Interpolation, i32> {
    let n = points.len();
    if !(2..=MAX_POINTS).contains(&n) || degree < 1 || degree.is_multiple_of(2) {
        return Err(ERR_INPUT);
    }
    let p = degree.min(n - 1);
    let params = parameters(points, style)?;
    if p == 1 {
        let mut k = vec![0.0];
        k.extend(params);
        k.push(1.0);
        return Ok((points.to_vec(), k, p));
    }
    let k = knots(&params, p);
    let mut a = vec![0.0; n * n];
    for (row, &u) in params.iter().enumerate() {
        let s = span(n, p, u, &k);
        for (j, v) in basis(s, u, p, &k).into_iter().enumerate() {
            a[row * n + s - p + j] = v;
        }
    }
    let mut perm: Vec<usize> = (0..n).collect();
    for col in 0..n {
        let pivot = col + first_largest((col..n).map(|i| a[i * n + col].abs()));
        if a[pivot * n + col].abs() < 1e-14 {
            return Err(ERR_SINGULAR);
        }
        if pivot != col {
            for j in 0..n {
                a.swap(col * n + j, pivot * n + j)
            }
            perm.swap(col, pivot);
        }
        let inv = 1.0 / a[col * n + col];
        for i in col + 1..n {
            let f = a[i * n + col] * inv;
            a[i * n + col] = f;
            if f != 0.0 {
                for j in col + 1..n {
                    a[i * n + j] -= f * a[col * n + j];
                }
            }
        }
    }
    let mut y: Vec<[f64; 3]> = perm.iter().map(|&i| points[i]).collect();
    for i in 1..n {
        for q in 0..i {
            let f = a[i * n + q];
            if f == 0.0 {
                continue;
            }
            for d in 0..3 {
                y[i][d] -= f * y[q][d];
            }
        }
    }
    for i in (0..n).rev() {
        for q in i + 1..n {
            let f = a[i * n + q];
            if f == 0.0 {
                continue;
            }
            for d in 0..3 {
                y[i][d] -= f * y[q][d];
            }
        }
        let inv = 1.0 / a[i * n + i];
        for d in 0..3 {
            y[i][d] *= inv;
        }
    }
    Ok((y, k, p))
}

/// Closed-polygon parameters: `n + 1` values on [0, 1], the closing segment included.
pub(crate) fn closed_parameters(points: &[[f64; 3]], style: u8) -> Result<Vec<f64>, i32> {
    let n = points.len();
    if n < 3 || style > 2 {
        return Err(ERR_INPUT);
    }
    let mut deltas = Vec::with_capacity(n);
    for k in 0..n {
        let (a, b) = (points[k], points[(k + 1) % n]);
        let d = py_sum(a.iter().zip(b).map(|(a, b)| py_square(b - a))).sqrt();
        if d <= 0.0 || !d.is_finite() {
            return Err(ERR_INPUT);
        }
        deltas.push(match style {
            0 => 1.0,
            2 => d.sqrt(),
            _ => d,
        });
    }
    let total: f64 = py_sum(deltas.iter().copied());
    let mut out = vec![0.0];
    let mut acc = 0.0;
    for d in deltas {
        acc += d;
        out.push(acc / total);
    }
    *out.last_mut().unwrap() = 1.0;
    Ok(out)
}

/// Thomas algorithm for one tridiagonal system; `None` on a vanishing pivot.
fn thomas(sub: &[f64], diag: &[f64], sup: &[f64], rhs: &[[f64; 3]]) -> Option<Vec<[f64; 3]>> {
    let n = diag.len();
    let mut cp = vec![0.0; n];
    let mut dp = vec![[0.0; 3]; n];
    for i in 0..n {
        let denom = if i == 0 {
            diag[0]
        } else {
            diag[i] - sub[i] * cp[i - 1]
        };
        if denom.abs() < 1e-14 {
            return None;
        }
        cp[i] = sup[i] / denom;
        for d in 0..3 {
            let prev = if i == 0 { 0.0 } else { sub[i] * dp[i - 1][d] };
            dp[i][d] = (rhs[i][d] - prev) / denom;
        }
    }
    for i in (0..n - 1).rev() {
        let next = dp[i + 1];
        for (value, below) in dp[i].iter_mut().zip(next) {
            *value -= cp[i] * below;
        }
    }
    Some(dp)
}

/// The periodic cubic through `points`, as in `interpolate_points_periodic`:
/// `n + 3` wrapped controls and the full unclamped knot vector (`n + 7`).
pub(crate) fn solve_periodic(points: &[[f64; 3]], style: u8) -> Result<Interpolation, i32> {
    let n = points.len();
    if !(3..=MAX_POINTS).contains(&n) {
        return Err(ERR_INPUT);
    }
    let params = closed_parameters(points, style)?;
    let k: Vec<f64> = (-3..n as i64 + 4)
        .map(|i| params[i.rem_euclid(n as i64) as usize] + i.div_euclid(n as i64) as f64)
        .collect();
    let (mut sub, mut diag, mut sup) = (vec![0.0; n], vec![0.0; n], vec![0.0; n]);
    for row in 0..n {
        let v = basis(row + 3, params[row], 3, &k);
        (sub[row], diag[row], sup[row]) = (v[0], v[1], v[2]);
    }
    // Sherman-Morrison: corners are sub[0] (row 0, col n-1) and sup[n-1] (row n-1, col 0).
    let (alpha, beta, gamma) = (sup[n - 1], sub[0], -diag[0]);
    let mut bb = diag.clone();
    bb[0] = diag[0] - gamma;
    bb[n - 1] = diag[n - 1] - alpha * beta / gamma;
    let x = thomas(&sub, &bb, &sup, points).ok_or(ERR_SINGULAR)?;
    let mut u = vec![[0.0; 3]; n];
    u[0][0] = gamma;
    u[n - 1][0] = alpha;
    let z = thomas(&sub, &bb, &sup, &u).ok_or(ERR_SINGULAR)?;
    let denom = 1.0 + z[0][0] + beta * z[n - 1][0] / gamma;
    let mut shifted = x.clone();
    for d in 0..3 {
        let fact = (x[0][d] + beta * x[n - 1][d] / gamma) / denom;
        for i in 0..n {
            shifted[i][d] = x[i][d] - fact * z[i][0];
        }
    }
    let mut ctrl: Vec<[f64; 3]> = (0..n).map(|i| shifted[(i + n - 1) % n]).collect();
    ctrl.extend_from_within(0..3);
    if ctrl.iter().flatten().any(|v| !v.is_finite()) {
        return Err(ERR_SINGULAR);
    }
    Ok((ctrl, k, 3))
}

const CLOSED_ENDPOINT_TOL: f64 = 1e-12;

/// Drop one trailing closing endpoint when a closed polyline repeats its start
/// vertex within `1e-12`, leaving at least two points for downstream checks.
pub fn normalize_closed_polyline(points: &[[f64; 3]]) -> &[[f64; 3]] {
    if points.len() > 2 {
        let a = points[0];
        let b = points[points.len() - 1];
        let d2 = py_sum(a.iter().zip(b).map(|(x, y)| py_square(y - x)));
        if d2.is_finite() && d2.sqrt() <= CLOSED_ENDPOINT_TOL {
            return &points[..points.len() - 1];
        }
    }
    points
}

/// Periodic cubic interpolation for closed-polyline inputs, normalizing a
/// repeated closing endpoint before delegating to [`solve_periodic`].
/// The exact open interpolant through `points` (`interpolate.interpolate_points`): control
/// points, the FULL clamped knot vector and the degree. Errors are this module's codes.
pub fn solve_open(points: &[[f64; 3]], degree: usize, style: u8) -> Result<Interpolation, i32> {
    solve(points, degree, style)
}

/// The exact open interpolant through `points` whose derivative at the start and/or end
/// points along `start` / `end` (InterpCrv StartTangent / EndTangent, #1703): one extra
/// control point per given direction, the knots placed by averaging the parameters
/// (Piegl & Tiller eq. 9.68) and one dense system with the derivative rows. The curve
/// still passes through every point; the domain is [0, 1].
///
/// OURS: the end derivative's length is the polygon's chord length (Piegl & Tiller's
/// suggestion), so only the DIRECTION comes from the input. A degree under 3 or a zero
/// direction is refused (`ERR_INPUT`); with no direction this is [`solve_open`].
#[allow(clippy::needless_range_loop)]
pub fn solve_open_tangents(
    points: &[[f64; 3]],
    degree: usize,
    style: u8,
    start: Option<[f64; 3]>,
    end: Option<[f64; 3]>,
) -> Result<Interpolation, i32> {
    let e = usize::from(start.is_some()) + usize::from(end.is_some());
    if e == 0 {
        return solve(points, degree, style);
    }
    let n = points.len();
    if !(2..=MAX_POINTS).contains(&n) || degree < 3 || degree.is_multiple_of(2) {
        return Err(ERR_INPUT);
    }
    let unit = |d: [f64; 3]| -> Result<[f64; 3], i32> {
        let l = py_sum(d.iter().map(|x| py_square(*x))).sqrt();
        if !(l > 0.0 && l.is_finite()) {
            return Err(ERR_INPUT);
        }
        Ok([d[0] / l, d[1] / l, d[2] / l])
    };
    let (start, end) = (start.map(unit).transpose()?, end.map(unit).transpose()?);
    let params = parameters(points, style)?;
    let chord: f64 = py_sum(
        points
            .windows(2)
            .map(|w| py_sum(w[0].iter().zip(w[1]).map(|(a, b)| py_square(b - a))).sqrt()),
    );
    let m = n + e;
    let p = degree.min(m - 1);
    // Interior knots: m - p - 1 of them from the n parameters (P&T 9.68, d >= 1).
    let mut k = vec![0.0; p + 1];
    let d = n as f64 / (m - p) as f64;
    for j in 1..m - p {
        let jd = j as f64 * d;
        let i = (jd.floor() as usize).clamp(1, n - 1);
        let alpha = jd - i as f64;
        k.push((1.0 - alpha) * params[i - 1] + alpha * params[i]);
    }
    k.extend(std::iter::repeat_n(1.0, p + 1));
    let mut a = vec![0.0; m * m];
    let mut rhs: Vec<[f64; 3]> = Vec::with_capacity(m);
    let mut row = 0;
    for (i, &u) in params.iter().enumerate() {
        let s = span(m, p, u, &k);
        for (j, v) in basis(s, u, p, &k).into_iter().enumerate() {
            a[row * m + s - p + j] = v;
        }
        rhs.push(points[i]);
        row += 1;
    }
    if let Some(t) = start {
        let c = p as f64 / (k[p + 1] - k[1]);
        a[row * m] = -c;
        a[row * m + 1] = c;
        rhs.push(t.map(|x| x * chord));
        row += 1;
    }
    if let Some(t) = end {
        let c = p as f64 / (k[m - 1 + p] - k[m - 1]);
        a[row * m + m - 2] = -c;
        a[row * m + m - 1] = c;
        rhs.push(t.map(|x| x * chord));
    }
    // Gaussian elimination with partial pivoting.
    for col in 0..m {
        let pivot = col + first_largest((col..m).map(|i| a[i * m + col].abs()));
        if a[pivot * m + col].abs() < 1e-14 {
            return Err(ERR_SINGULAR);
        }
        if pivot != col {
            for j in 0..m {
                a.swap(col * m + j, pivot * m + j);
            }
            rhs.swap(col, pivot);
        }
        for i in col + 1..m {
            let f = a[i * m + col] / a[col * m + col];
            if f == 0.0 {
                continue;
            }
            for j in col..m {
                a[i * m + j] -= f * a[col * m + j];
            }
            let r = rhs[col];
            for q in 0..3 {
                rhs[i][q] -= f * r[q];
            }
        }
    }
    let mut x = vec![[0.0; 3]; m];
    for i in (0..m).rev() {
        let mut v = rhs[i];
        for j in i + 1..m {
            for q in 0..3 {
                v[q] -= a[i * m + j] * x[j][q];
            }
        }
        for q in 0..3 {
            x[i][q] = v[q] / a[i * m + i];
        }
    }
    if x.iter().flatten().any(|v| !v.is_finite()) {
        return Err(ERR_SINGULAR);
    }
    Ok((x, k, p))
}

/// The exact closed periodic cubic through `points`: controls, full knots, degree.
pub fn solve_closed(points: &[[f64; 3]], style: u8) -> Result<Interpolation, i32> {
    solve_periodic(points, style)
}

pub fn solve_closed_polyline(points: &[[f64; 3]], style: u8) -> Result<Interpolation, i32> {
    solve_periodic(normalize_closed_polyline(points), style)
}

#[allow(clippy::needless_range_loop)]
fn skin(
    sections: &[[f64; 3]],
    k: usize,
    width: usize,
    degree: usize,
    style: u8,
) -> Result<Interpolation, i32> {
    if k < 2 || width == 0 || sections.len() != k * width || style > 2 {
        return Err(ERR_INPUT);
    }
    let q = degree.min(k - 1).max(1);
    let params = if style == 0 || q == 1 {
        (0..k)
            .map(|j| j as f64 / (k - 1) as f64)
            .collect::<Vec<_>>()
    } else {
        let mut acc = vec![0.0; k];
        let mut used = 0usize;
        for i in 0..width {
            let col: Vec<[f64; 3]> = (0..k).map(|j| sections[j * width + i]).collect();
            if let Ok(p) = parameters(&col, style) {
                used += 1;
                for j in 0..k {
                    acc[j] += p[j];
                }
            }
        }
        if used == 0 {
            (0..k).map(|j| j as f64 / (k - 1) as f64).collect()
        } else {
            for v in &mut acc {
                *v /= used as f64
            }
            acc[0] = 0.0;
            acc[k - 1] = 1.0;
            acc
        }
    };
    if q == 1 {
        let mut knots = vec![0.0];
        knots.extend(&params);
        knots.push(1.0);
        let mut out = Vec::with_capacity(k * width);
        for i in 0..width {
            for j in 0..k {
                out.push(sections[j * width + i]);
            }
        }
        return Ok((out, knots, q));
    }
    let knot = knots(&params, q);
    let mut a = vec![0.0; k * k];
    for (row, &u) in params.iter().enumerate() {
        let s = span(k, q, u, &knot);
        for (j, v) in basis(s, u, q, &knot).into_iter().enumerate() {
            a[row * k + s - q + j] = v;
        }
    }
    let mut perm: Vec<usize> = (0..k).collect();
    for col in 0..k {
        let pivot = col + first_largest((col..k).map(|i| a[i * k + col].abs()));
        if a[pivot * k + col].abs() < 1e-14 {
            return Err(ERR_SINGULAR);
        }
        if pivot != col {
            for j in 0..k {
                a.swap(col * k + j, pivot * k + j)
            }
            perm.swap(col, pivot)
        }
        let inv = 1.0 / a[col * k + col];
        for i in col + 1..k {
            let f = a[i * k + col] * inv;
            a[i * k + col] = f;
            if f != 0.0 {
                for j in col + 1..k {
                    a[i * k + j] -= f * a[col * k + j];
                }
            }
        }
    }
    let mut out = Vec::with_capacity(k * width);
    for column in 0..width {
        let mut y: Vec<[f64; 3]> = perm.iter().map(|&j| sections[j * width + column]).collect();
        for i in 1..k {
            for p in 0..i {
                let f = a[i * k + p];
                if f == 0.0 {
                    continue;
                }
                for d in 0..3 {
                    y[i][d] -= f * y[p][d];
                }
            }
        }
        for i in (0..k).rev() {
            for p in i + 1..k {
                let f = a[i * k + p];
                if f == 0.0 {
                    continue;
                }
                for d in 0..3 {
                    y[i][d] -= f * y[p][d];
                }
            }
            let inv = 1.0 / a[i * k + i];
            for d in 0..3 {
                y[i][d] *= inv;
            }
        }
        out.extend(y);
    }
    Ok((out, knot, q))
}

/// Skin section-major xyz control rows into width-major output columns.
/// # Safety
/// Input/output spans are valid for declared capacities and do not overlap.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_skin_control_net(
    sections: *const f64,
    section_count: usize,
    width: usize,
    degree: i64,
    style: u8,
    output: *mut f64,
    output_capacity: usize,
    out_knots: *mut f64,
    knot_capacity: usize,
    out_degree: *mut u64,
    out_values: *mut u64,
    out_knot_count: *mut u64,
) -> i32 {
    if out_degree.is_null() || out_values.is_null() || out_knot_count.is_null() {
        return ERR_NULL;
    }
    *out_degree = 0;
    *out_values = 0;
    *out_knot_count = 0;
    let point_count = match section_count.checked_mul(width) {
        Some(v) if v <= 2_000_000 => v,
        _ => return ERR_SIZE,
    };
    let coords = match point_count.checked_mul(3) {
        Some(v) => v,
        None => return ERR_SIZE,
    };
    let flat = match crate::checked_slice(sections, coords) {
        Some(v) => v,
        None => return ERR_NULL,
    };
    if flat.iter().any(|v| !v.is_finite()) {
        return ERR_INPUT;
    }
    let pts: Vec<[f64; 3]> = flat.chunks_exact(3).map(|v| [v[0], v[1], v[2]]).collect();
    let degree = match usize::try_from(degree) {
        Ok(v) => v,
        Err(_) => return ERR_INPUT,
    };
    let (net, k, q) = match skin(&pts, section_count, width, degree, style) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if output_capacity < coords || knot_capacity < k.len() {
        return ERR_SIZE;
    }
    let out = match crate::checked_slice_mut(output, output_capacity) {
        Some(v) => v,
        None => return ERR_NULL,
    };
    let ko = match crate::checked_slice_mut(out_knots, knot_capacity) {
        Some(v) => v,
        None => return ERR_NULL,
    };
    for (i, p) in net.iter().enumerate() {
        out[3 * i..3 * i + 3].copy_from_slice(p)
    }
    ko[..k.len()].copy_from_slice(&k);
    *out_degree = q as u64;
    *out_values = coords as u64;
    *out_knot_count = k.len() as u64;
    0
}

/// Interpolate packed xyz points into caller-owned controls and full knots.
/// # Safety
/// Input/output spans are valid for declared capacities and do not overlap.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_interpolate(
    points: *const f64,
    point_count: usize,
    degree: i64,
    style: u8,
    controls: *mut f64,
    control_capacity: usize,
    out_knots: *mut f64,
    knot_capacity: usize,
    out_degree: *mut u64,
    out_control_count: *mut u64,
    out_knot_count: *mut u64,
) -> i32 {
    if out_degree.is_null() || out_control_count.is_null() || out_knot_count.is_null() {
        return ERR_NULL;
    }
    *out_degree = 0;
    *out_control_count = 0;
    *out_knot_count = 0;
    let p = match usize::try_from(degree) {
        Ok(v) => v,
        Err(_) => return ERR_INPUT,
    };
    if point_count > MAX_POINTS {
        return ERR_SIZE;
    }
    let coord_count = match point_count.checked_mul(3) {
        Some(value) => value,
        None => return ERR_SIZE,
    };
    let flat = match crate::checked_slice(points, coord_count) {
        Some(v) => v,
        None => return ERR_NULL,
    };
    if flat.len() != coord_count || flat.iter().any(|v| !v.is_finite()) {
        return ERR_INPUT;
    }
    let pts: Vec<[f64; 3]> = flat.chunks_exact(3).map(|v| [v[0], v[1], v[2]]).collect();
    let (ctrl, k, actual) = match solve(&pts, p, style) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if control_capacity < ctrl.len() * 3 || knot_capacity < k.len() {
        return ERR_SIZE;
    }
    let co = match crate::checked_slice_mut(controls, control_capacity) {
        Some(v) => v,
        None => return ERR_NULL,
    };
    let ko = match crate::checked_slice_mut(out_knots, knot_capacity) {
        Some(v) => v,
        None => return ERR_NULL,
    };
    for (i, p) in ctrl.iter().enumerate() {
        co[3 * i..3 * i + 3].copy_from_slice(p)
    }
    ko[..k.len()].copy_from_slice(&k);
    *out_degree = actual as u64;
    *out_control_count = ctrl.len() as u64;
    *out_knot_count = k.len() as u64;
    0
}

/// Closed (periodic) cubic interpolation of packed distinct xyz points into
/// caller-owned controls (`n + 3`, the last three repeating the first) and the full
/// unclamped knot vector (`n + 7`).
/// # Safety
/// Input/output spans are valid for declared capacities and do not overlap.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_interpolate_periodic(
    points: *const f64,
    point_count: usize,
    style: u8,
    controls: *mut f64,
    control_capacity: usize,
    out_knots: *mut f64,
    knot_capacity: usize,
    out_control_count: *mut u64,
    out_knot_count: *mut u64,
) -> i32 {
    if out_control_count.is_null() || out_knot_count.is_null() {
        return ERR_NULL;
    }
    *out_control_count = 0;
    *out_knot_count = 0;
    if point_count > MAX_POINTS {
        return ERR_SIZE;
    }
    let coord_count = match point_count.checked_mul(3) {
        Some(value) => value,
        None => return ERR_SIZE,
    };
    let flat = match crate::checked_slice(points, coord_count) {
        Some(v) => v,
        None => return ERR_NULL,
    };
    if flat.len() != coord_count || flat.iter().any(|v| !v.is_finite()) {
        return ERR_INPUT;
    }
    let pts: Vec<[f64; 3]> = flat.chunks_exact(3).map(|v| [v[0], v[1], v[2]]).collect();
    let (ctrl, k, _) = match solve_periodic(&pts, style) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if control_capacity < ctrl.len() * 3 || knot_capacity < k.len() {
        return ERR_SIZE;
    }
    let co = match crate::checked_slice_mut(controls, control_capacity) {
        Some(v) => v,
        None => return ERR_NULL,
    };
    let ko = match crate::checked_slice_mut(out_knots, knot_capacity) {
        Some(v) => v,
        None => return ERR_NULL,
    };
    for (i, p) in ctrl.iter().enumerate() {
        co[3 * i..3 * i + 3].copy_from_slice(p)
    }
    ko[..k.len()].copy_from_slice(&k);
    *out_control_count = ctrl.len() as u64;
    *out_knot_count = k.len() as u64;
    0
}

/// A fair curve through points with fixed end control points: the CVs, the
/// clamped uniform knots it lives on, its degree and its bending energy
/// `∫|C''|²` over all three coordinates.
#[derive(Clone, Debug, PartialEq)]
pub struct FairThrough {
    pub cvs: Vec<[f64; 3]>,
    pub knots: Vec<f64>,
    pub degree: usize,
    pub energy: f64,
}

fn ft_uniform_knots(n_cv: usize, degree: usize) -> Vec<f64> {
    let spans = n_cv - degree;
    let mut out = vec![0.0; degree + 1];
    for j in 1..spans {
        out.push(j as f64 / spans as f64);
    }
    out.extend(std::iter::repeat_n(1.0, degree + 1));
    out
}

/// Solve `a x = b` (three right-hand sides) by Gaussian elimination with
/// partial pivoting. `None` on a vanishing pivot.
#[allow(clippy::needless_range_loop)]
fn ft_solve(a: &[Vec<f64>], b: &[[f64; 3]]) -> Option<Vec<[f64; 3]>> {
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
            for q in 0..3 {
                x[r][q] -= f * x[c][q];
            }
        }
    }
    let mut out = vec![[0.0; 3]; n];
    for i in (0..n).rev() {
        let mut s = x[i];
        for k in (i + 1)..n {
            for q in 0..3 {
                s[q] -= m[i][k] * out[k][q];
            }
        }
        out[i] = [s[0] / m[i][i], s[1] / m[i][i], s[2] / m[i][i]];
    }
    out.iter().flatten().all(|v| v.is_finite()).then_some(out)
}

/// The fairest curve of `degree` with `n_cv` control points through
/// `points` (chord-length parameters) whose first `fixed_start.len()` and
/// last `fixed_end.len()` control points are the given rows (the caller's
/// aligned ends: plain interpolation's end derivatives, or a neighbour's
/// layout). The free control points minimise the bending energy `∫|C''|²`
/// subject to passing through every inner point — one KKT system
/// ([[H, Aᵀ], [A, 0]]) with H the energy Gramian on clamped uniform knots,
/// so with the one extra free control point per curved end it does not
/// overshoot the way the square solve (free CVs merely interpolating) does.
///
/// The caller chooses `n_cv`: one more than the square count per curved end
/// gives the freedom the energy minimisation spends. Refused (`ERR_INPUT`)
/// for under 2 points, degree under 2, no free control points, or
/// non-finite input; `ERR_SINGULAR` when the KKT system cannot be solved.
#[allow(clippy::needless_range_loop)]
pub fn fair_through(
    points: &[[f64; 3]],
    degree: usize,
    fixed_start: &[[f64; 3]],
    fixed_end: &[[f64; 3]],
    n_cv: usize,
) -> Result<FairThrough, i32> {
    let n = points.len();
    let finite_rows = |rows: &[[f64; 3]]| rows.iter().flatten().all(|v| v.is_finite());
    if !(2..=MAX_POINTS).contains(&n)
        || !(2..=7).contains(&degree)
        || n_cv > 512
        || fixed_start.is_empty()
        || fixed_end.is_empty()
        || !finite_rows(points)
        || !finite_rows(fixed_start)
        || !finite_rows(fixed_end)
    {
        return Err(ERR_INPUT);
    }
    let fs = fixed_start.len();
    let fe = fixed_end.len();
    if fs + fe >= n_cv || n_cv <= degree {
        return Err(ERR_INPUT);
    }
    let knots = ft_uniform_knots(n_cv, degree);
    let params = parameters(points, 1)?;
    // Energy Gramian H[i][j] = ∫ B_i'' B_j'' (Gauss-Legendre per span, exact
    // for the polynomial pieces).
    const GL: [(f64, f64); 4] = [
        (-0.8611363115940526, 0.3478548451374539),
        (-0.3399810435848563, 0.6521451548625461),
        (0.3399810435848563, 0.6521451548625461),
        (0.8611363115940526, 0.3478548451374539),
    ];
    let mut bounds: Vec<f64> = knots[degree..=n_cv].to_vec();
    bounds.dedup();
    let mut h = vec![vec![0.0; n_cv]; n_cv];
    for w in bounds.windows(2) {
        for (gx, gw) in GL {
            let t = 0.5 * (w[0] + w[1]) + 0.5 * (w[1] - w[0]) * gx;
            let wt = 0.5 * (w[1] - w[0]) * gw;
            let d2 = crate::fit_patch::basis_derivatives(degree, &knots, t).2;
            for i in 0..n_cv {
                if d2[i] == 0.0 {
                    continue;
                }
                for j in 0..n_cv {
                    h[i][j] += wt * d2[i] * d2[j];
                }
            }
        }
    }
    let fixed: Vec<usize> = (0..fs).chain(n_cv - fe..n_cv).collect();
    let free: Vec<usize> = (0..n_cv).filter(|i| !fixed.contains(i)).collect();
    let (f, m) = (free.len(), n - 2);
    if f == 0 {
        return Err(ERR_INPUT);
    }
    let qf: Vec<[f64; 3]> = fixed
        .iter()
        .map(|&i| {
            if i < fs {
                fixed_start[i]
            } else {
                fixed_end[i - (n_cv - fe)]
            }
        })
        .collect();
    // Interpolation rows at the inner points.
    let mut af = vec![vec![0.0; f]; m];
    let mut afixed = vec![vec![0.0; m]; fixed.len()];
    for (row, &t) in params[1..n - 1].iter().enumerate() {
        let b = crate::fit_patch::basis_derivatives(degree, &knots, t).0;
        for (j, &ci) in free.iter().enumerate() {
            af[row][j] = b[ci];
        }
        for (j, &ci) in fixed.iter().enumerate() {
            afixed[j][row] = b[ci];
        }
    }
    // Regularised free-free block and the fixed coupling block.
    let trace: f64 = free.iter().map(|&i| h[i][i]).sum();
    let reg = 1e-12 * if trace > 0.0 { trace } else { 1.0 };
    let s = f + m;
    let mut kkt = vec![vec![0.0; s]; s];
    for (a, &ia) in free.iter().enumerate() {
        for (b, &ib) in free.iter().enumerate() {
            kkt[a][b] = h[ia][ib] + if a == b { reg } else { 0.0 };
        }
        for (r, _) in (0..m).enumerate() {
            kkt[a][f + r] = af[r][a];
            kkt[f + r][a] = af[r][a];
        }
    }
    let mut rhs = vec![[0.0; 3]; s];
    for (a, &ia) in free.iter().enumerate() {
        for q in 0..3 {
            let mut v = 0.0;
            for (j, &ij) in fixed.iter().enumerate() {
                v += h[ia][ij] * qf[j][q];
            }
            rhs[a][q] = -v;
        }
    }
    for r in 0..m {
        for q in 0..3 {
            let mut v = points[r + 1][q];
            for (j, _) in fixed.iter().enumerate() {
                v -= afixed[j][r] * qf[j][q];
            }
            rhs[f + r][q] = v;
        }
    }
    let sol = ft_solve(&kkt, &rhs).ok_or(ERR_SINGULAR)?;
    let mut cvs = vec![[0.0; 3]; n_cv];
    for (j, &ci) in fixed.iter().enumerate() {
        cvs[ci] = qf[j];
    }
    for (a, &ci) in free.iter().enumerate() {
        cvs[ci] = sol[a];
    }
    let mut energy = 0.0;
    for q in 0..3 {
        for i in 0..n_cv {
            let mut v = 0.0;
            for j in 0..n_cv {
                v += h[i][j] * cvs[j][q];
            }
            energy += cvs[i][q] * v;
        }
    }
    if !energy.is_finite() || cvs.iter().flatten().any(|v| !v.is_finite()) {
        return Err(ERR_SINGULAR);
    }
    Ok(FairThrough {
        cvs,
        knots,
        degree,
        energy,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn python_knots_use_compensated_sum() {
        let k = knots(&[0., 0.1, 0.2, 0.3, 0.4, 0.6, 0.8, 1.], 5);
        assert_eq!(k[6].to_bits(), 0x3fd47ae147ae147b);
        assert_eq!(k[7].to_bits(), 0x3fdd70a3d70a3d70);
    }

    #[test]
    fn python_power_and_chord_bits() {
        // Portable math: the square is the correctly rounded product (glibc's pow gave
        // 24693.235622482985 for this x, one ulp off).
        let x = 157.14081462969125;
        assert_eq!(py_square(x).to_bits(), (x * x).to_bits());
        assert_eq!(py_square(x).to_bits(), 24693.23562248299_f64.to_bits());
        let p = [[0., 0., 0.], [x, 1., 0.], [158., 5., 1.], [170., 6., 2.]];
        let actual: Vec<_> = parameters(&p, 1)
            .unwrap()
            .iter()
            .map(|v| v.to_bits())
            .collect();
        assert_eq!(
            actual,
            [
                0,
                0x3fecfe5ab905881e,
                0x3fedc5489cca02ae,
                0x3ff0000000000000
            ]
        );
    }

    #[test]
    fn python_pivot_keeps_first_equal_maximum() {
        assert_eq!(
            first_largest([0.25, 0.5, -0.5, 0.5].into_iter().map(f64::abs)),
            1
        );
        assert_eq!(first_largest([-0.0, 0.0].into_iter().map(f64::abs)), 0);
    }

    #[test]
    fn python_lu_skips_zero_factors_preserving_sign() {
        let p: Vec<_> = (0..8).map(|i| [i as f64, -0.0, 0.0]).collect();
        let (c, _, _) = solve(&p, 3, 0).unwrap();
        let signs: Vec<_> = c.iter().map(|v| v[1].to_bits()).collect();
        assert_eq!(
            signs,
            [
                1_u64 << 63,
                0,
                1_u64 << 63,
                0,
                1_u64 << 63,
                0,
                0,
                1_u64 << 63
            ]
        );
        let (net, _, _) = skin(&p, 8, 1, 3, 0).unwrap();
        assert_eq!(
            net.iter().map(|v| v[1].to_bits()).collect::<Vec<_>>(),
            signs
        );
    }

    #[test]
    fn cubic_hits_fixture() {
        let p = [[0., 0., 0.], [1., 2., 0.], [4., 1., 0.], [7., 3., 0.]];
        let (c, k, d) = solve(&p, 3, 1).unwrap();
        assert_eq!(d, 3);
        assert_eq!(c.len(), 4);
        assert_eq!(k.len(), 8);
        assert_eq!(c[0], p[0]);
        assert_eq!(c[3], p[3]);
    }
    #[test]
    fn skinning_preserves_width_major_shape() {
        let sections = vec![
            [0., 0., 0.],
            [1., 0., 0.],
            [0., 1., 1.],
            [1., 1., 1.],
            [0., 2., 0.],
            [1., 2., 0.],
        ];
        let (net, k, q) = skin(&sections, 3, 2, 3, 1).unwrap();
        assert_eq!(q, 2);
        assert_eq!(net.len(), 6);
        assert_eq!(k.len(), 6);
        assert_eq!(net[0], sections[0]);
        assert_eq!(net[2], sections[4]);
    }

    #[test]
    fn duplicate_chord_rejects() {
        assert_eq!(
            solve(&[[0., 0., 0.], [0., 0., 0.]], 3, 1).err(),
            Some(ERR_INPUT)
        );
    }

    fn eval(ctrl: &[[f64; 3]], k: &[f64], u: f64) -> [f64; 3] {
        let s = span(ctrl.len(), 3, u, k);
        let b = basis(s, u, 3, k);
        let mut out = [0.0; 3];
        for (j, v) in b.iter().enumerate() {
            for d in 0..3 {
                out[d] += v * ctrl[s - 3 + j][d];
            }
        }
        out
    }

    #[test]
    fn periodic_passes_through_irregular_points() {
        let p = [
            [0., 0., 0.],
            [4., 1., 0.],
            [7., 5., 1.],
            [3., 9., 0.],
            [-2., 6., 2.],
            [-3., 2., 0.],
        ];
        for style in 0..3 {
            let (c, k, d) = solve_periodic(&p, style).unwrap();
            assert_eq!((d, c.len(), k.len()), (3, 9, 13));
            assert_eq!(&c[6..], &c[..3]);
            let params = closed_parameters(&p, style).unwrap();
            for (u, q) in params.iter().zip(p.iter()) {
                let e = eval(&c, &k, *u);
                for dim in 0..3 {
                    assert!((e[dim] - q[dim]).abs() < 1e-12, "{e:?} vs {q:?}");
                }
            }
        }
    }

    #[test]
    fn periodic_rejects_short_and_duplicate_input() {
        let p = [[0., 0., 0.], [1., 0., 0.]];
        assert_eq!(solve_periodic(&p, 1).err(), Some(ERR_INPUT));
        let q = [[0., 0., 0.], [1., 0., 0.], [0., 1., 0.], [0., 0., 0.]];
        assert_eq!(solve_periodic(&q, 1).err(), Some(ERR_INPUT));
    }

    fn eval_derivative_order(ctrl: &[[f64; 3]], k: &[f64], u: f64, order: usize) -> [f64; 3] {
        // Exact Cox-de Boor derivative via control-point differencing for degree 3.
        let mut p = 3usize;
        let mut q = ctrl.to_vec();
        let mut kv = k.to_vec();
        for _ in 0..order {
            let mut next = Vec::with_capacity(q.len() - 1);
            for i in 0..q.len() - 1 {
                let den = kv[i + p + 1] - kv[i + 1];
                let scale = if den != 0.0 { p as f64 / den } else { 0.0 };
                next.push([
                    scale * (q[i + 1][0] - q[i][0]),
                    scale * (q[i + 1][1] - q[i][1]),
                    scale * (q[i + 1][2] - q[i][2]),
                ]);
            }
            q = next;
            kv = kv[1..kv.len() - 1].to_vec();
            p -= 1;
        }
        let s = span(q.len(), p, u, &kv);
        let b = basis(s, u, p, &kv);
        let mut out = [0.0; 3];
        for (j, v) in b.iter().enumerate() {
            for d in 0..3 {
                out[d] += v * q[s - p + j][d];
            }
        }
        out
    }

    #[test]
    fn closed_polyline_normalizes_repeated_endpoint_and_matches_seam() {
        let distinct = [
            [0., 0., 0.],
            [4., 1., 0.],
            [7., 5., 1.],
            [3., 9., 0.],
            [-2., 6., 2.],
            [-3., 2., 0.],
        ];
        let mut closed = distinct.to_vec();
        closed.push(distinct[0]);
        assert_eq!(normalize_closed_polyline(&closed), &distinct);

        let mut near_closed = distinct.to_vec();
        near_closed.push([distinct[0][0] + 5e-13, distinct[0][1], distinct[0][2]]);
        assert_eq!(normalize_closed_polyline(&near_closed), &distinct);

        for style in 0..3 {
            let (c, k, d) = solve_closed_polyline(&closed, style).unwrap();
            let (cp, kp, dp) = solve_periodic(&distinct, style).unwrap();
            assert_eq!((d, c.len(), k.len()), (dp, cp.len(), kp.len()));
            assert_eq!(c, cp);
            assert_eq!(k, kp);

            let params = closed_parameters(&distinct, style).unwrap();
            for (u, q) in params.iter().zip(distinct.iter()) {
                let e = eval(&c, &k, *u);
                for dim in 0..3 {
                    assert!((e[dim] - q[dim]).abs() < 1e-12, "{e:?} vs {q:?}");
                }
            }
            let start = eval(&c, &k, 0.0);
            let end = eval(&c, &k, 1.0);
            for dim in 0..3 {
                assert!((start[dim] - end[dim]).abs() < 1e-12);
            }
            for order in [1usize, 2usize] {
                let d0 = eval_derivative_order(&c, &k, 0.0, order);
                let d1 = eval_derivative_order(&c, &k, 1.0, order);
                for dim in 0..3 {
                    assert!(
                        (d0[dim] - d1[dim]).abs() < 1e-9,
                        "order {order}: {d0:?} vs {d1:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn closed_polyline_normalization_helper_abi_is_write_free_on_refusal() {
        let mut points = [0., 0., 0., 2., 0., 0., 0., 3., 0., 0., 0., 0.];
        let mut request = InterpolateHelperRequest {
            operation: 11,
            style: 0,
            rows: 4,
            columns: 0,
            degree: 0,
            index: 0,
            parameter: 0.,
            data: points.as_ptr(),
            data_len: points.len(),
        };
        let mut out = [99.];
        let (mut used, mut detail) = (9, 9);
        unsafe {
            assert_eq!(
                narwhal_pure_core_interpolate_helper_v1(
                    &request,
                    out.as_mut_ptr(),
                    1,
                    &mut used,
                    &mut detail
                ),
                0
            );
            assert_eq!((out[0], used, detail), (3., 1, 0));
            points[9] = 5e-13;
            assert_eq!(
                narwhal_pure_core_interpolate_helper_v1(
                    &request,
                    out.as_mut_ptr(),
                    1,
                    &mut used,
                    &mut detail
                ),
                0
            );
            assert_eq!(out, [3.]);
            points[9] = 2e-12;
            assert_eq!(
                narwhal_pure_core_interpolate_helper_v1(
                    &request,
                    out.as_mut_ptr(),
                    1,
                    &mut used,
                    &mut detail
                ),
                0
            );
            assert_eq!(out, [4.]);
            out[0] = 99.;
            request.data_len -= 1;
            assert_eq!(
                narwhal_pure_core_interpolate_helper_v1(
                    &request,
                    out.as_mut_ptr(),
                    1,
                    &mut used,
                    &mut detail
                ),
                ERR_INPUT
            );
            assert_eq!((out[0], used, detail), (99., 0, 0));
            request.data_len += 1;
            points[0] = f64::NAN;
            assert_eq!(
                narwhal_pure_core_interpolate_helper_v1(
                    &request,
                    out.as_mut_ptr(),
                    1,
                    &mut used,
                    &mut detail
                ),
                ERR_INPUT
            );
            assert_eq!((out[0], used, detail), (99., 0, 0));
            points[0] = 0.;
            request.data = points.as_ptr();
            assert_eq!(
                narwhal_pure_core_interpolate_helper_v1(
                    &request,
                    out.as_mut_ptr(),
                    0,
                    &mut used,
                    &mut detail
                ),
                ERR_SIZE
            );
            assert_eq!((out[0], used, detail), (99., 0, 0));
        }
    }

    #[test]
    fn closed_polyline_rejects_short_and_coincident_input() {
        let two_distinct = [[0., 0., 0.], [1., 0., 0.], [0., 0., 0.]];
        assert_eq!(
            solve_closed_polyline(&two_distinct, 1).err(),
            Some(ERR_INPUT)
        );

        let two_points = [[0., 0., 0.], [0., 0., 0.]];
        assert_eq!(normalize_closed_polyline(&two_points), &two_points);
        assert_eq!(solve_closed_polyline(&two_points, 1).err(), Some(ERR_INPUT));

        let coincident_interior = [
            [0., 0., 0.],
            [0., 0., 0.],
            [1., 0., 0.],
            [0., 1., 0.],
            [0., 0., 0.],
        ];
        assert_eq!(
            solve_closed_polyline(&coincident_interior, 1).err(),
            Some(ERR_INPUT)
        );

        let double_closing = [
            [0., 0., 0.],
            [1., 0., 0.],
            [0., 1., 0.],
            [0., 0., 0.],
            [0., 0., 0.],
        ];
        assert_eq!(
            solve_closed_polyline(&double_closing, 1).err(),
            Some(ERR_INPUT)
        );

        let open_gap = [[0., 0., 0.], [1., 0., 0.], [0., 1., 0.], [1e-9, 0., 0.]];
        assert_eq!(normalize_closed_polyline(&open_gap), &open_gap);
        assert_eq!(
            solve_closed_polyline(&open_gap, 1).unwrap(),
            solve_periodic(&open_gap, 1).unwrap()
        );
    }
    #[test]
    fn basis_matches_hand_computed_de_boor_values() {
        // `basis` is the local Cox-de Boor triangle. On CLAMPED knot vectors the
        // B-splines coincide with Bernstein polynomials, giving hand-computable values:
        //
        // Linear, k = [0, 0, 1, 1], p = 1, s = 1 (u in [k1, k2) = [0, 1)):
        //   B0(u) = 1 - u, B1(u) = u.
        //   u = 0.25 -> [1 - 0.25, 0.25] = [0.75, 0.25]
        //   u = 0.50 -> [0.5, 0.5]
        //   u = 0.75 -> [0.25, 0.75]
        // The triangle trace agrees: l[1] = u - k[1] = u, r[1] = k[2] - u = 1 - u,
        // den = r[1] + l[1] = 1, so n[0] = r[1] = 1 - u and n[1] = l[1] = u.
        let k_lin = [0.0_f64, 0.0, 1.0, 1.0];
        for (u, expect) in [
            (0.25_f64, [0.75_f64, 0.25_f64]),
            (0.5, [0.5, 0.5]),
            (0.75, [0.25, 0.75]),
        ] {
            let b = basis(1, u, 1, &k_lin);
            for j in 0..2 {
                assert!((b[j] - expect[j]).abs() < 1e-12, "linear u={u}: {b:?}");
            }
            assert!((b[0] + b[1] - 1.0).abs() < 1e-12);
        }

        // Quadratic, k = [0, 0, 0, 1, 1, 1], p = 2, s = 2:
        //   B0(u) = (1 - u)^2, B1(u) = 2 u (1 - u), B2(u) = u^2.
        //   u = 0.5  -> [0.5^2, 2*0.5*0.5, 0.5^2] = [0.25, 0.5, 0.25]  (sum = 1)
        //   u = 0.25 -> [0.75^2, 2*0.25*0.75, 0.25^2] = [0.5625, 0.375, 0.0625]
        // The triangle trace for u = 0.25: degree-1 values [0.75, 0.25] (as linear
        // above), then every denominator is 1, so n = [0.75*0.75, 0.25*0.75 +
        // 0.75*0.25, 0.25*0.25] = [0.5625, 0.375, 0.0625].
        let k_quad = [0.0_f64, 0.0, 0.0, 1.0, 1.0, 1.0];
        let b = basis(2, 0.5, 2, &k_quad);
        for (j, expect) in [0.25_f64, 0.5, 0.25].into_iter().enumerate() {
            assert!((b[j] - expect).abs() < 1e-12, "quad u=0.5: {b:?}");
        }
        let b = basis(2, 0.25, 2, &k_quad);
        for (j, expect) in [0.5625_f64, 0.375, 0.0625].into_iter().enumerate() {
            assert!((b[j] - expect).abs() < 1e-12, "quad u=0.25: {b:?}");
        }
    }
}

/// Bounded helper ABI v1; layouts/statuses are specified in tests/interpolate_helpers.h.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct InterpolateHelperRequest {
    pub operation: u32,
    pub style: u32,
    pub rows: u64,
    pub columns: u64,
    pub degree: i64,
    pub index: i64,
    pub parameter: f64,
    pub data: *const f64,
    pub data_len: usize,
}
const ERR_DUPLICATE: i32 = -5;
const ERR_DIVISION: i32 = -6;
const HELPER_MAX_VALUES: usize = 4_200_000;

fn helper_lu(mut a: Vec<f64>, n: usize) -> Result<Vec<f64>, i32> {
    let mut perm: Vec<usize> = (0..n).collect();
    for k in 0..n {
        let pivot = k + first_largest((k..n).map(|i| a[i * n + k].abs()));
        if a[pivot * n + k].abs() < 1e-14 {
            return Err(ERR_SINGULAR);
        }
        if pivot != k {
            for j in 0..n {
                a.swap(k * n + j, pivot * n + j);
            }
            perm.swap(k, pivot);
        }
        let inv = 1.0 / a[k * n + k];
        for i in k + 1..n {
            let f = a[i * n + k] * inv;
            a[i * n + k] = f;
            if f != 0.0 {
                for j in k + 1..n {
                    a[i * n + j] -= f * a[k * n + j];
                }
            }
        }
    }
    a.extend(perm.into_iter().map(|i| i as f64));
    Ok(a)
}

fn helper_lu_solve(
    a: &[f64],
    perm: &[f64],
    rhs: &[f64],
    n: usize,
    dim: usize,
) -> Result<Vec<f64>, i32> {
    if perm
        .iter()
        .any(|&v| v < 0.0 || v >= n as f64 || v.fract() != 0.0)
    {
        return Err(ERR_INPUT);
    }
    let mut y = Vec::with_capacity(n * dim);
    for &i in perm {
        y.extend_from_slice(&rhs[i as usize * dim..(i as usize + 1) * dim]);
    }
    for i in 1..n {
        for k in 0..i {
            let f = a[i * n + k];
            if f != 0.0 {
                for d in 0..dim {
                    y[i * dim + d] -= f * y[k * dim + d];
                }
            }
        }
    }
    for i in (0..n).rev() {
        for k in i + 1..n {
            let f = a[i * n + k];
            if f != 0.0 {
                for d in 0..dim {
                    y[i * dim + d] -= f * y[k * dim + d];
                }
            }
        }
        if a[i * n + i] == 0.0 {
            return Err(ERR_DIVISION);
        }
        let inv = 1.0 / a[i * n + i];
        for d in 0..dim {
            y[i * dim + d] *= inv;
        }
    }
    Ok(y)
}

fn helper_thomas(
    sub: &[f64],
    diag: &[f64],
    sup: &[f64],
    rhs: &[f64],
    dim: usize,
) -> Result<Vec<f64>, i32> {
    let n = diag.len();
    let mut cp = vec![0.0; n];
    let mut dp = vec![0.0; n * dim];
    for i in 0..n {
        let den = if i == 0 {
            diag[0]
        } else {
            diag[i] - sub[i] * cp[i - 1]
        };
        if den.abs() < 1e-14 {
            return Err(ERR_SINGULAR);
        }
        cp[i] = sup[i] / den;
        for d in 0..dim {
            let prev = if i == 0 {
                0.0
            } else {
                sub[i] * dp[(i - 1) * dim + d]
            };
            dp[i * dim + d] = (rhs[i * dim + d] - prev) / den;
        }
    }
    for i in (0..n - 1).rev() {
        for d in 0..dim {
            dp[i * dim + d] -= cp[i] * dp[(i + 1) * dim + d];
        }
    }
    Ok(dp)
}

fn helper_cyclic(v: &[f64], n: usize, dim: usize) -> Result<Vec<f64>, i32> {
    let (sub, rest) = v.split_at(n);
    let (diag, rest) = rest.split_at(n);
    let (sup, rhs) = rest.split_at(n);
    let (alpha, beta, gamma) = (sup[n - 1], sub[0], -diag[0]);
    if gamma == 0.0 {
        return Err(ERR_DIVISION);
    }
    let mut bb = diag.to_vec();
    bb[0] = diag[0] - gamma;
    bb[n - 1] = diag[n - 1] - alpha * beta / gamma;
    let x = helper_thomas(sub, &bb, sup, rhs, dim)?;
    let mut u = vec![0.0; n];
    u[0] = gamma;
    u[n - 1] = alpha;
    let z = helper_thomas(sub, &bb, sup, &u, 1)?;
    let den = 1.0 + z[0] + beta * z[n - 1] / gamma;
    if den == 0.0 {
        return Err(ERR_DIVISION);
    }
    let mut out = x.clone();
    for d in 0..dim {
        let fact = (x[d] + beta * x[(n - 1) * dim + d] / gamma) / den;
        for i in 0..n {
            out[i * dim + d] = x[i * dim + d] - fact * z[i];
        }
    }
    Ok(out)
}

fn helper_compute(
    r: &InterpolateHelperRequest,
    v: &[f64],
    detail: &mut u64,
) -> Result<Vec<f64>, i32> {
    let (n, dim, p) = (r.rows as usize, r.columns as usize, r.degree as usize);
    let valid_knots = |k: &[f64]| k.windows(2).all(|w| w[0] <= w[1]);
    match r.operation {
        1 | 8 => {
            let closed = r.operation == 8;
            if n < if closed { 3 } else { 2 } || v.len() != n * 3 || r.style > 2 {
                return Err(ERR_INPUT);
            }
            let pts: Vec<[f64; 3]> = v.chunks_exact(3).map(|v| [v[0], v[1], v[2]]).collect();
            // Preserve which adjacent pair failed without replaying math in Python.
            if closed || r.style != 0 {
                for i in 0..if closed { n } else { n - 1 } {
                    let d =
                        py_sum((0..3).map(|j| py_square(pts[(i + 1) % n][j] - pts[i][j]))).sqrt();
                    if d <= 0.0 {
                        *detail = i as u64;
                        return Err(ERR_DUPLICATE);
                    }
                }
            }
            if closed {
                closed_parameters(&pts, r.style as u8)
            } else {
                parameters(&pts, r.style as u8)
            }
        }
        2 => {
            if v.len() != n || n < p + 1 {
                return Err(ERR_INPUT);
            }
            if p == 0 && n > 1 {
                return Err(ERR_DIVISION);
            }
            Ok(knots(v, p))
        }
        3 | 4 => {
            if !r.parameter.is_finite() || !valid_knots(v) {
                return Err(ERR_INPUT);
            }
            if r.operation == 3 {
                if n <= p || v.len() != n + p + 1 {
                    return Err(ERR_INPUT);
                }
                Ok(vec![span(n, p, r.parameter, v) as f64])
            } else {
                let s = usize::try_from(r.index).map_err(|_| ERR_INPUT)?;
                if s < p || s.checked_add(p).is_none_or(|i| i >= v.len()) {
                    return Err(ERR_INPUT);
                }
                Ok(basis(s, r.parameter, p, v))
            }
        }
        5 => {
            if dim <= p || v.len() != n + dim + p + 1 || !valid_knots(&v[n..]) {
                return Err(ERR_INPUT);
            }
            let k = &v[n..];
            let mut out = vec![0.0; n * dim];
            for (row, &u) in v[..n].iter().enumerate() {
                let s = span(dim, p, u, k);
                for (j, b) in basis(s, u, p, k).into_iter().enumerate() {
                    out[row * dim + s - p + j] = b;
                }
            }
            Ok(out)
        }
        6 => {
            if v.len() != n * n {
                return Err(ERR_INPUT);
            }
            helper_lu(v.to_vec(), n)
        }
        7 => {
            if n == 0 || v.len() != n * n + n + n * dim {
                return Err(ERR_INPUT);
            }
            helper_lu_solve(&v[..n * n], &v[n * n..n * n + n], &v[n * n + n..], n, dim)
        }
        9 => {
            if n < 2 || v.len() != n {
                return Err(ERR_INPUT);
            }
            let period = n as i64 - 1;
            Ok((-(p as i64)..period + p as i64 + 1)
                .map(|i| v[i.rem_euclid(period) as usize] + i.div_euclid(period) as f64)
                .collect())
        }
        11 => {
            if v.len() != n * 3 {
                return Err(ERR_INPUT);
            }
            let pts: Vec<[f64; 3]> = v.chunks_exact(3).map(|v| [v[0], v[1], v[2]]).collect();
            Ok(vec![normalize_closed_polyline(&pts).len() as f64])
        }
        10 => {
            if n < 3 || v.len() != 3 * n + n * dim {
                return Err(ERR_INPUT);
            }
            helper_cyclic(v, n, dim)
        }
        _ => Err(ERR_INPUT),
    }
}

fn helper_range<T>(ptr: *const T, count: usize) -> Option<(usize, usize)> {
    if ptr.is_null() || !(ptr as usize).is_multiple_of(std::mem::align_of::<T>()) {
        return None;
    }
    let start = ptr as usize;
    let bytes = count.checked_mul(std::mem::size_of::<T>())?;
    if bytes > isize::MAX as usize {
        return None;
    }
    Some((start, start.checked_add(bytes)?))
}
fn helper_overlap(a: (usize, usize), b: (usize, usize)) -> bool {
    a.0 < b.1 && b.0 < a.1
}

/// Evaluate one helper transaction. Refusals never change the output payload.
/// Counts/detail are cleared on valid, nonoverlapping metadata; duplicate detail
/// is the zero-based first endpoint. Invalid/aliased metadata is untouched.
/// # Safety
/// Non-null pointers must reference live allocations of their declared size.
/// Numeric address/alignment/alias checks cannot establish allocation validity.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_interpolate_helper_v1(
    request: *const InterpolateHelperRequest,
    output: *mut f64,
    capacity: usize,
    used: *mut u64,
    detail: *mut u64,
) -> i32 {
    let Some(rr) = helper_range(request, 1) else {
        return ERR_NULL;
    };
    let Some(ur) = helper_range(used, 1) else {
        return ERR_NULL;
    };
    let Some(dr) = helper_range(detail, 1) else {
        return ERR_NULL;
    };
    if helper_overlap(rr, ur) || helper_overlap(rr, dr) || helper_overlap(ur, dr) {
        return ERR_INPUT;
    }
    let r = *request;
    // Validate declared spans before making any references or clearing metadata.
    let ir = if r.data_len == 0 {
        (0, 0)
    } else {
        let Some(range) = helper_range(r.data, r.data_len) else {
            return ERR_NULL;
        };
        range
    };
    let or = if capacity == 0 {
        (0, 0)
    } else {
        let Some(range) = helper_range(output, capacity) else {
            return ERR_NULL;
        };
        range
    };
    if [ur, dr]
        .iter()
        .any(|&m| helper_overlap(m, ir) || helper_overlap(m, or))
        || helper_overlap(rr, or)
        || helper_overlap(ir, or)
    {
        return ERR_INPUT;
    }
    *used = 0;
    *detail = 0;
    if r.data_len > HELPER_MAX_VALUES || capacity > HELPER_MAX_VALUES {
        return ERR_SIZE;
    }
    if r.rows > (MAX_POINTS + usize::from(matches!(r.operation, 9 | 11))) as u64
        || r.columns > MAX_POINTS as u64
        || r.degree < 0
        || r.degree > MAX_POINTS as i64
    {
        return ERR_SIZE;
    }
    let Some(input) = crate::checked_slice(r.data, r.data_len) else {
        return ERR_NULL;
    };
    if input.iter().any(|v| !v.is_finite()) {
        return ERR_INPUT;
    }
    let mut diagnostic = 0;
    let result = match helper_compute(&r, input, &mut diagnostic) {
        Ok(v) => v,
        Err(code) => {
            *detail = diagnostic;
            return code;
        }
    };
    if result.len() > capacity {
        return ERR_SIZE;
    }
    if result.iter().any(|v| !v.is_finite()) {
        return ERR_INPUT;
    }
    if !result.is_empty() {
        let Some(out) = crate::checked_slice_mut(output, capacity) else {
            return ERR_NULL;
        };
        out[..result.len()].copy_from_slice(&result);
    }
    *used = result.len() as u64;
    0
}

#[cfg(test)]
mod tangent_tests {
    use super::*;

    fn eval(c: &Interpolation, u: f64) -> [f64; 3] {
        let (x, k, p) = c;
        let s = span(x.len(), *p, u, k);
        let mut out = [0.0; 3];
        for (j, b) in basis(s, u, *p, k).into_iter().enumerate() {
            for q in 0..3 {
                out[q] += b * x[s - p + j][q];
            }
        }
        out
    }

    fn passes(c: &Interpolation, pts: &[[f64; 3]]) {
        // Every point lies on the curve at its own parameter.
        let params = parameters(pts, 1).unwrap();
        for (p, &u) in pts.iter().zip(&params) {
            let q = eval(c, u);
            assert!((0..3).all(|i| (q[i] - p[i]).abs() < 1e-9), "{p:?} vs {q:?}");
        }
    }

    /// #1703 acceptance: (0,0),(5,0),(10,0) with StartTangent towards (0,5) leave the start
    /// along +Y: the first leg P1 - P0 of a clamped curve IS the start derivative's line.
    #[test]
    fn start_tangent_sets_the_start_direction_exactly() {
        let pts = [[0., 0., 0.], [5., 0., 0.], [10., 0., 0.]];
        let c = solve_open_tangents(&pts, 3, 1, Some([0., 5., 0.]), None).unwrap();
        assert_eq!(c.0.len(), 4);
        let d = [c.0[1][0] - c.0[0][0], c.0[1][1] - c.0[0][1]];
        assert!(d[0].abs() < 1e-12 && d[1] > 0.0, "{d:?}");
        passes(&c, &pts);
        let free = solve_open(&pts, 3, 1).unwrap();
        assert!(
            free.0.iter().all(|p| p[1].abs() < 1e-12),
            "no tangent: a straight line"
        );
    }

    #[test]
    fn both_tangents_and_the_end_only() {
        let pts = [[0., 0., 0.], [4., 3., 0.], [8., -1., 0.], [12., 2., 0.]];
        let c = solve_open_tangents(&pts, 3, 1, Some([1., 1., 0.]), Some([0., -1., 0.])).unwrap();
        assert_eq!(c.0.len(), 6);
        passes(&c, &pts);
        let s = [c.0[1][0] - c.0[0][0], c.0[1][1] - c.0[0][1]];
        assert!((s[0] - s[1]).abs() < 1e-9 && s[0] > 0.0, "{s:?}");
        let n = c.0.len();
        let t = [c.0[n - 1][0] - c.0[n - 2][0], c.0[n - 1][1] - c.0[n - 2][1]];
        assert!(t[0].abs() < 1e-9 && t[1] < 0.0, "{t:?}");
        let e = solve_open_tangents(&pts, 3, 1, None, Some([0., 0., 1.])).unwrap();
        passes(&e, &pts);
        let n = e.0.len();
        assert!(e.0[n - 1][2] - e.0[n - 2][2] > 0.0);
        assert_eq!(
            solve_open_tangents(&pts, 1, 1, Some([1., 0., 0.]), None),
            Err(ERR_INPUT)
        );
        assert_eq!(
            solve_open_tangents(&pts, 3, 1, Some([0.; 3]), None),
            Err(ERR_INPUT)
        );
    }
}

#[cfg(test)]
mod fair_tests {
    use super::*;

    fn eval(f: &FairThrough, t: f64) -> [f64; 3] {
        let b = crate::fit_patch::basis_derivatives(f.degree, &f.knots, t).0;
        let mut out = [0.0; 3];
        for (w, c) in b.iter().zip(&f.cvs) {
            for q in 0..3 {
                out[q] += w * c[q];
            }
        }
        out
    }

    #[allow(clippy::type_complexity)]
    fn case() -> (Vec<[f64; 3]>, Vec<[f64; 3]>, Vec<[f64; 3]>) {
        let s: Vec<[f64; 3]> = vec![
            [0., 0., 0.],
            [1.7, 0.2, 0.],
            [3.3, 0.5, 0.],
            [5., 0.8, 0.],
            [6.7, 0.5, 0.],
            [8.3, 0.2, 0.],
            [10., 0., 0.],
        ];
        let unit = |v: [f64; 3]| {
            let l = (v[0] * v[0] + v[1] * v[1]).sqrt();
            [v[0] / l, v[1] / l, 0.]
        };
        let d1 = unit([1., 0.35, 0.]);
        let d2 = unit([1., 1.1, 0.]);
        let fs = vec![
            s[0],
            [s[0][0] + 0.9 * d1[0], 0.9 * d1[1], 0.],
            [
                s[0][0] + 0.9 * d1[0] + 0.9 * d2[0],
                0.9 * d1[1] + 0.9 * d2[1],
                0.,
            ],
        ];
        let e1 = unit([-1., 0.35, 0.]);
        let e2 = unit([-1., 1.1, 0.]);
        let last = s[s.len() - 1];
        let mut fe = vec![
            last,
            [last[0] + 0.9 * e1[0], 0.9 * e1[1], 0.],
            [
                last[0] + 0.9 * e1[0] + 0.9 * e2[0],
                0.9 * e1[1] + 0.9 * e2[1],
                0.,
            ],
        ];
        fe.reverse();
        (s, fs, fe)
    }

    #[test]
    fn fair_through_holds_ends_and_points_without_the_overshoot() {
        let (s, fs, fe) = case();
        let fair = fair_through(&s, 3, &fs, &fe, 13).unwrap();
        assert_eq!(fair.cvs.len(), 13);
        assert_eq!(&fair.cvs[..3], fs.as_slice());
        assert_eq!(&fair.cvs[10..], fe.as_slice());
        let params = parameters(&s, 1).unwrap();
        for (i, t) in params.iter().enumerate() {
            let p = eval(&fair, *t);
            for q in 0..3 {
                assert!(
                    (p[q] - s[i][q]).abs() < 1e-9,
                    "point {i}: {p:?} vs {:?}",
                    s[i]
                );
            }
        }
        // The square solve (11 CVs: free CVs merely interpolating) dips to
        // y = -0.215 past the points and bends more; the energy solution
        // with one extra free CV per end stays in range and bends less.
        let square = fair_through(&s, 3, &fs, &fe, 11).unwrap();
        assert!(
            fair.energy < square.energy,
            "{} vs {}",
            fair.energy,
            square.energy
        );
        let ymin = |f: &FairThrough| {
            (0..=400)
                .map(|i| eval(f, i as f64 / 400.0)[1])
                .fold(f64::INFINITY, f64::min)
        };
        assert!(ymin(&square) < -0.15, "square ymin {}", ymin(&square));
        assert!(ymin(&fair) > -0.01, "fair ymin {}", ymin(&fair));
    }

    #[test]
    fn fair_through_refuses_bad_input() {
        let (s, fs, fe) = case();
        assert_eq!(fair_through(&s[..1], 3, &fs, &fe, 13), Err(ERR_INPUT));
        assert_eq!(fair_through(&s, 1, &fs, &fe, 13), Err(ERR_INPUT));
        assert_eq!(fair_through(&s, 3, &[], &fe, 13), Err(ERR_INPUT));
        assert_eq!(fair_through(&s, 3, &fs, &fe, 6), Err(ERR_INPUT));
        let mut bad = s.clone();
        bad[3][1] = f64::NAN;
        assert_eq!(fair_through(&bad, 3, &fs, &fe, 13), Err(ERR_INPUT));
    }
}
