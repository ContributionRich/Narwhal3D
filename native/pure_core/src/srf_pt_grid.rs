// SPDX-License-Identifier: GPL-3.0-or-later
//! One exact NURBS surface through a rectangular grid of points (`SrfPtGrid`, #1371).
//!
//! OURS: a global tensor-product interpolation. The point of column `i` and row `j` is
//! `points[j * count_u + i]`, so a row runs along U. In each direction the parameter of
//! a point is the chord length averaged over every line of the grid in that direction.
//! An open direction is clamped with averaged knots. A closed direction is the periodic
//! interpolant of the same degree (knots at the parameters for an odd degree, midway
//! between them for an even degree), returned in the clamped form by exact knot
//! insertion, so its first and last control rows are equal. The points are never used as
//! control points and no tessellation is involved.

/// The most points accepted in one direction.
pub const MAX_COUNT: usize = 200;
/// The highest degree accepted.
pub const MAX_DEGREE: usize = 11;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GridError {
    /// A count outside 2..=[`MAX_COUNT`] (3 in a closed direction), or a point list of
    /// the wrong length.
    Count,
    /// A degree outside 1..=[`MAX_DEGREE`].
    Degree,
    /// A coordinate that is not finite.
    NotFinite,
    /// Neighbouring points coincide along a whole line of the grid (direction 0 = U).
    Coincident(usize),
    /// Every point lies on one line, so there is no surface.
    Collinear,
    /// The interpolation system has no usable solution.
    Singular,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GridSurface {
    pub degree: [usize; 2],
    /// Control points in U and in V.
    pub count: [usize; 2],
    /// Clamped knot vectors, `count + degree + 1` values each.
    pub knots: [Vec<f64>; 2],
    /// Control points, `(i * count[1] + j)` with `i` along U.
    pub poles: Vec<[f64; 3]>,
    /// The surface parameter of each input column (U) and row (V).
    pub params: [Vec<f64>; 2],
}

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    let d = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}

/// The averaged chord-length parameters of the lines of one direction: `n` values, plus
/// the closing value when `closed`.
fn parameters(lines: &[Vec<[f64; 3]>], closed: bool) -> Option<Vec<f64>> {
    let n = lines[0].len();
    let spans = if closed { n } else { n - 1 };
    let mut fraction = vec![0.0; spans];
    let (mut used, mut length) = (0usize, 0.0);
    for line in lines {
        let d: Vec<f64> = (0..spans)
            .map(|k| dist(line[k], line[(k + 1) % n]))
            .collect();
        let total: f64 = d.iter().sum();
        // A line collapsed to one point (a pole) says nothing about the spacing.
        if total > 0.0 && total.is_finite() {
            used += 1;
            length += total;
            for (sum, v) in fraction.iter_mut().zip(d) {
                *sum += v / total;
            }
        }
    }
    if used == 0 || fraction.iter().any(|f| *f <= 1e-12 * used as f64) {
        return None;
    }
    // Scaled to the mean length of the lines, so that the parameters are lengths.
    let scale = length / used as f64 / used as f64;
    let mut out = vec![0.0];
    let mut acc = 0.0;
    for f in fraction {
        acc += f * scale;
        out.push(acc);
    }
    Some(out)
}

/// The `degree + 1` basis values that are non-zero on `knots[span]..knots[span + 1]`.
fn basis(knot: impl Fn(isize) -> f64, span: isize, t: f64, degree: usize) -> Vec<f64> {
    let mut n = vec![0.0; degree + 1];
    let (mut left, mut right) = (vec![0.0; degree + 1], vec![0.0; degree + 1]);
    n[0] = 1.0;
    for j in 1..=degree {
        left[j] = t - knot(span + 1 - j as isize);
        right[j] = knot(span + j as isize) - t;
        let mut saved = 0.0;
        for r in 0..j {
            let v = n[r] / (right[r + 1] + left[j - r]);
            n[r] = saved + right[r + 1] * v;
            saved = left[j - r] * v;
        }
        n[j] = saved;
    }
    n
}

/// Solves `a x = b` for every right-hand side in `rows` (each `n` points long), by
/// elimination with partial pivoting.
fn solve(mut a: Vec<f64>, n: usize, rows: &mut [Vec<[f64; 3]>]) -> Option<()> {
    for col in 0..n {
        let pivot =
            (col..n).max_by(|&i, &j| a[i * n + col].abs().total_cmp(&a[j * n + col].abs()))?;
        if a[pivot * n + col].abs() < 1e-13 {
            return None;
        }
        if pivot != col {
            for j in 0..n {
                a.swap(col * n + j, pivot * n + j);
            }
            for row in rows.iter_mut() {
                row.swap(col, pivot);
            }
        }
        for i in col + 1..n {
            let f = a[i * n + col] / a[col * n + col];
            if f == 0.0 {
                continue;
            }
            for j in col..n {
                a[i * n + j] -= f * a[col * n + j];
            }
            for row in rows.iter_mut() {
                let top = row[col];
                for (v, t) in row[i].iter_mut().zip(top) {
                    *v -= f * t;
                }
            }
        }
    }
    for row in rows.iter_mut() {
        for i in (0..n).rev() {
            let mut v = row[i];
            for j in i + 1..n {
                for (v, known) in v.iter_mut().zip(row[j]) {
                    *v -= a[i * n + j] * known;
                }
            }
            row[i] = v.map(|v| v / a[i * n + i]);
        }
        if row.iter().flatten().any(|v| !v.is_finite()) {
            return None;
        }
    }
    Some(())
}

/// Inserts `t` once into the B-spline of `degree` with full `knots`; every line is one
/// control polygon over that knot vector (Boehm).
fn insert_knot(knots: &mut Vec<f64>, lines: &mut [Vec<[f64; 3]>], degree: usize, t: f64) {
    // The last span that starts at or before `t`.
    let k = knots.iter().rposition(|&u| u <= t).expect("t in range");
    for line in lines.iter_mut() {
        let mut out = Vec::with_capacity(line.len() + 1);
        for i in 0..=line.len() {
            if i + degree <= k {
                out.push(line[i]);
            } else if i > k {
                out.push(line[i - 1]);
            } else {
                let a = (t - knots[i]) / (knots[i + degree] - knots[i]);
                out.push([0, 1, 2].map(|d| (1.0 - a) * line[i - 1][d] + a * line[i][d]));
            }
        }
        *line = out;
    }
    knots.insert(k + 1, t);
}

/// Cuts the B-spline to `[a, b]` with clamped ends.
fn clamp(knots: &mut Vec<f64>, lines: &mut [Vec<[f64; 3]>], degree: usize, a: f64, b: f64) {
    for t in [a, b] {
        while knots.iter().filter(|&&u| u == t).count() < degree {
            insert_knot(knots, lines, degree, t);
        }
    }
    // The control points at the two ends of the segment from `a` to `b`.
    let after_a = knots.iter().rposition(|&u| u == a).expect("inserted");
    let at_b = knots.iter().position(|&u| u == b).expect("inserted");
    for line in lines.iter_mut() {
        *line = line[after_a - degree..at_b].to_vec();
    }
    let inner = knots[after_a + 1..at_b].to_vec();
    let mut out = vec![a; degree + 1];
    out.extend(inner);
    out.extend(std::iter::repeat_n(b, degree + 1));
    *knots = out;
}

/// Whether every point lies on one line (within 1e-9 of the extent).
fn collinear(points: &[[f64; 3]]) -> bool {
    let a = points[0];
    let Some(&b) = points
        .iter()
        .max_by(|p, q| dist(a, **p).total_cmp(&dist(a, **q)))
    else {
        return true;
    };
    let size = dist(a, b);
    let d = [0, 1, 2].map(|k| (b[k] - a[k]) / size);
    points.iter().all(|p| {
        let v = [0, 1, 2].map(|k| p[k] - a[k]);
        let t = v[0] * d[0] + v[1] * d[1] + v[2] * d[2];
        let off = [0, 1, 2].map(|k| v[k] - t * d[k]);
        dist(off, [0.0; 3]) <= 1e-9 * size
    })
}

/// The interpolants of every line at the shared parameters `t`: the full clamped knot
/// vector and one control polygon per line.
pub(crate) type Lines = (Vec<f64>, Vec<Vec<[f64; 3]>>);

pub(crate) fn open_lines(
    mut lines: Vec<Vec<[f64; 3]>>,
    t: &[f64],
    degree: usize,
) -> Result<Lines, GridError> {
    let n = t.len();
    let mut knots = vec![t[0]; degree + 1];
    for j in 1..n - degree {
        knots.push(t[j..j + degree].iter().sum::<f64>() / degree as f64);
    }
    knots.extend(std::iter::repeat_n(t[n - 1], degree + 1));
    let mut a = vec![0.0; n * n];
    for (row, &u) in t.iter().enumerate() {
        let span = (degree..n).rev().find(|&s| knots[s] <= u).unwrap_or(degree);
        for (j, v) in basis(|i| knots[i as usize], span as isize, u, degree)
            .into_iter()
            .enumerate()
        {
            a[row * n + span - degree + j] = v;
        }
    }
    solve(a, n, &mut lines).ok_or(GridError::Singular)?;
    Ok((knots, lines))
}

/// `t` holds `n + 1` values: the parameters and the closing one (the period).
fn closed_lines(
    mut lines: Vec<Vec<[f64; 3]>>,
    t: &[f64],
    degree: usize,
) -> Result<Lines, GridError> {
    let n = t.len() - 1;
    let period = t[n];
    let sites: Vec<f64> = (0..n)
        .map(|i| {
            if degree % 2 == 1 {
                t[i]
            } else {
                (t[i] + t[i + 1]) / 2.0
            }
        })
        .collect();
    let knot = |i: isize| {
        sites[i.rem_euclid(n as isize) as usize] + i.div_euclid(n as isize) as f64 * period
    };
    // The span `s` with `knot(s) <= u < knot(s + 1)`.
    let span_of = |u: f64| {
        let mut s = -1isize;
        while knot(s + 1) <= u {
            s += 1;
        }
        s
    };
    let mut a = vec![0.0; n * n];
    for (row, &u) in t[..n].iter().enumerate() {
        let span = span_of(u);
        for (j, v) in basis(knot, span, u, degree).into_iter().enumerate() {
            let col = (span - degree as isize + j as isize).rem_euclid(n as isize) as usize;
            a[row * n + col] += v;
        }
    }
    solve(a, n, &mut lines).ok_or(GridError::Singular)?;
    // The unclamped control polygon over every span that meets [0, period].
    let first = span_of(t[0]) - degree as isize;
    let mut last = first + degree as isize;
    // One span past the period, so that the cut at its end is an inner insertion.
    while knot(last + 1) <= period {
        last += 1;
    }
    let mut knots: Vec<f64> = (first..=last + degree as isize + 1).map(knot).collect();
    let mut wrapped: Vec<Vec<[f64; 3]>> = lines
        .iter()
        .map(|c| {
            (first..=last)
                .map(|i| c[i.rem_euclid(n as isize) as usize])
                .collect()
        })
        .collect();
    clamp(&mut knots, &mut wrapped, degree, t[0], period);
    // The same point from both ends: made bit equal, so the seam closes exactly.
    for line in &mut wrapped {
        let end = line.len() - 1;
        line[end] = line[0];
    }
    Ok((knots, wrapped))
}

fn transpose(lines: &[Vec<[f64; 3]>]) -> Vec<Vec<[f64; 3]>> {
    (0..lines[0].len())
        .map(|i| lines.iter().map(|l| l[i]).collect())
        .collect()
}

/// The surface through `count[0]` by `count[1]` points, a row (constant V) at a time.
/// A degree above `count - 1` in its direction is lowered to it.
pub fn interpolate_grid(
    points: &[[f64; 3]],
    count: [usize; 2],
    degree: [usize; 2],
    closed: [bool; 2],
) -> Result<GridSurface, GridError> {
    for d in 0..2 {
        let min = if closed[d] { 3 } else { 2 };
        if !(min..=MAX_COUNT).contains(&count[d]) {
            return Err(GridError::Count);
        }
        if !(1..=MAX_DEGREE).contains(&degree[d]) {
            return Err(GridError::Degree);
        }
    }
    if points.len() != count[0] * count[1] {
        return Err(GridError::Count);
    }
    if points.iter().flatten().any(|v| !v.is_finite()) {
        return Err(GridError::NotFinite);
    }
    if collinear(points) {
        return Err(GridError::Collinear);
    }
    let degree = [0, 1].map(|d| degree[d].min(count[d] - 1));
    let rows: Vec<Vec<[f64; 3]>> = points.chunks(count[0]).map(<[_]>::to_vec).collect();
    let columns = transpose(&rows);
    let tu = parameters(&rows, closed[0]).ok_or(GridError::Coincident(0))?;
    let tv = parameters(&columns, closed[1]).ok_or(GridError::Coincident(1))?;
    let run = |lines, t: &[f64], d: usize| {
        if closed[d] {
            closed_lines(lines, t, degree[d])
        } else {
            open_lines(lines, t, degree[d])
        }
    };
    // Along U for every row, then along V for every column of U controls.
    let (ku, along_u) = run(rows, &tu, 0)?;
    let (kv, poles) = run(transpose(&along_u), &tv, 1)?;
    let n = [poles.len(), poles[0].len()];
    Ok(GridSurface {
        degree,
        count: n,
        knots: [ku, kv],
        poles: poles.concat(),
        params: [tu[..count[0]].to_vec(), tv[..count[1]].to_vec()],
    })
}

impl GridSurface {
    /// The surface point at (u, v).
    pub fn point(&self, u: f64, v: f64) -> [f64; 3] {
        let along = |d: usize, t: f64| {
            let (k, p, n) = (&self.knots[d], self.degree[d], self.count[d]);
            // The last span of non-zero length that starts at or before `t`.
            let span = (p..n)
                .rev()
                .find(|&s| k[s] <= t && k[s] < k[s + 1])
                .unwrap_or(p);
            (span - p, basis(|i| k[i as usize], span as isize, t, p))
        };
        let ((i0, bu), (j0, bv)) = (along(0, u), along(1, v));
        let mut out = [0.0; 3];
        for (i, a) in bu.iter().enumerate() {
            for (j, b) in bv.iter().enumerate() {
                let pole = self.poles[(i0 + i) * self.count[1] + j0 + j];
                for d in 0..3 {
                    out[d] += a * b * pole[d];
                }
            }
        }
        out
    }
}

/// C ABI of [`interpolate_grid`]. `points` holds `count_u * count_v * 3` values, a row at
/// a time. `meta` receives `[degree_u, degree_v, poles_u, poles_v]`; `output` receives
/// the U knots (`poles_u + degree_u + 1`), the V knots, then the poles (xyz, U major).
/// `needed` receives the number of values. Returns 0, -1 (null pointer), -2 (count),
/// -3 (degree), -4 (not finite), -5 (coincident points in U), -6 (in V), -7 (singular),
/// -9 (every point on one line) or -8 (`output` too small; nothing written to it).
///
/// # Safety
/// `points` is readable for its declared length, `output` is writable for `capacity`
/// values (it may be null when `capacity` is 0), `meta` for 4 values and `needed` for 1.
#[cfg_attr(feature = "c-abi", no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn narwhal_pure_core_srf_pt_grid_v1(
    points: *const f64,
    count_u: usize,
    count_v: usize,
    degree_u: usize,
    degree_v: usize,
    closed_u: u8,
    closed_v: u8,
    output: *mut f64,
    capacity: usize,
    meta: *mut u64,
    needed: *mut usize,
) -> i32 {
    if points.is_null() || meta.is_null() || needed.is_null() {
        return -1;
    }
    if count_u > MAX_COUNT || count_v > MAX_COUNT {
        return -2;
    }
    let Some(flat) = (unsafe { crate::checked_slice(points, count_u * count_v * 3) }) else {
        return -1;
    };
    let pts: Vec<[f64; 3]> = flat.chunks_exact(3).map(|p| [p[0], p[1], p[2]]).collect();
    let s = match interpolate_grid(
        &pts,
        [count_u, count_v],
        [degree_u, degree_v],
        [closed_u != 0, closed_v != 0],
    ) {
        Ok(s) => s,
        Err(e) => {
            return match e {
                GridError::Count => -2,
                GridError::Degree => -3,
                GridError::NotFinite => -4,
                GridError::Coincident(d) => -5 - d as i32,
                GridError::Singular => -7,
                GridError::Collinear => -9,
            }
        }
    };
    let values: Vec<f64> = s.knots[0]
        .iter()
        .chain(&s.knots[1])
        .copied()
        .chain(s.poles.iter().flatten().copied())
        .collect();
    unsafe {
        needed.write(values.len());
        for (i, v) in [s.degree[0], s.degree[1], s.count[0], s.count[1]]
            .into_iter()
            .enumerate()
        {
            meta.add(i).write(v as u64);
        }
    }
    if capacity < values.len() {
        return -8;
    }
    let Some(out) = (unsafe { crate::checked_slice_mut(output, capacity) }) else {
        return -1;
    };
    out[..values.len()].copy_from_slice(&values);
    0
}
