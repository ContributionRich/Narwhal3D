//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! The line fit behind `LineThroughPt`: an orthogonal (total) least-squares line through
//! points, as one exact line segment.
//!
//! OURS (our own choice of extent and metric):
//! - the direction is the principal eigenvector of the points' covariance, through their
//!   centroid, found with cyclic Jacobi rotations (deterministic, no iteration limit surprises);
//! - the segment runs between the extreme projections of the points onto that axis;
//! - exactly repeated points count once, as `CurveThroughPt` does;
//! - the segment is oriented so that it runs from the side of the first point towards the side
//!   of the last distinct point (the sign of the eigenvector is arbitrary); when the two ends
//!   project to the same place the largest axis component is made positive.
//!
//! Refused: fewer than two distinct points, points that coincide within a relative `1e-12`,
//! and points with no dominant direction (the two largest covariance eigenvalues agree, as for
//! the corners of a square).

use crate::{checked_slice, raw_span_is_valid};

pub const OK: i32 = 0;
pub const ERR_INVALID: i32 = -1;
/// Fewer than two distinct points.
pub const ERR_TOO_FEW: i32 = -2;
/// Every point lies within a relative 1e-12 of the others.
pub const ERR_COINCIDENT: i32 = -3;
/// The points are as spread out in a second direction as in the first.
pub const ERR_NO_DIRECTION: i32 = -4;

/// Most points accepted across the ABI.
pub const MAX_POINTS: usize = 1_000_000;

/// Principal axis of a symmetric 3x3 matrix by cyclic Jacobi rotations: the eigenvalues sorted
/// in descending order and the unit eigenvector of the largest.
fn principal_axis(mut a: [[f64; 3]; 3]) -> ([f64; 3], [f64; 3]) {
    let mut v = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    for _ in 0..64 {
        let off = a[0][1] * a[0][1] + a[0][2] * a[0][2] + a[1][2] * a[1][2];
        let diag = a[0][0] * a[0][0] + a[1][1] * a[1][1] + a[2][2] * a[2][2];
        if off <= 1e-32 * diag.max(f64::MIN_POSITIVE) {
            break;
        }
        for (p, q) in [(0, 1), (0, 2), (1, 2)] {
            if a[p][q] == 0.0 {
                continue;
            }
            let theta = (a[q][q] - a[p][p]) / (2.0 * a[p][q]);
            let t = theta.signum() / (theta.abs() + (theta * theta + 1.0).sqrt());
            let t = if theta == 0.0 { 1.0 } else { t };
            let c = 1.0 / (t * t + 1.0).sqrt();
            let s = t * c;
            for row in a.iter_mut() {
                let (akp, akq) = (row[p], row[q]);
                row[p] = c * akp - s * akq;
                row[q] = s * akp + c * akq;
            }
            let (row_p, row_q) = (a[p], a[q]);
            for (k, (apk, aqk)) in row_p.into_iter().zip(row_q).enumerate() {
                a[p][k] = c * apk - s * aqk;
                a[q][k] = s * apk + c * aqk;
            }
            for row in &mut v {
                let (vp, vq) = (row[p], row[q]);
                row[p] = c * vp - s * vq;
                row[q] = s * vp + c * vq;
            }
        }
    }
    let mut order = [0usize, 1, 2];
    order.sort_by(|&i, &j| a[j][j].total_cmp(&a[i][i]));
    let values = [
        a[order[0]][order[0]],
        a[order[1]][order[1]],
        a[order[2]][order[2]],
    ];
    (values, [v[0][order[0]], v[1][order[0]], v[2][order[0]]])
}

/// The fitted segment through `points`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fit {
    pub start: [f64; 3],
    pub end: [f64; 3],
    /// The largest distance of any point from the line; `0.0` when it is within a relative
    /// `1e-12`, as for collinear points.
    pub max_deviation: f64,
}

/// The least-squares segment through `points`.
pub fn fit_line(points: &[[f64; 3]]) -> Result<Fit, i32> {
    if points.len() > MAX_POINTS || points.iter().flatten().any(|v| !v.is_finite()) {
        return Err(ERR_INVALID);
    }
    let mut distinct: Vec<[f64; 3]> = Vec::with_capacity(points.len());
    for p in points {
        if !distinct.contains(p) {
            distinct.push(*p);
        }
    }
    if distinct.len() < 2 {
        return Err(ERR_TOO_FEW);
    }
    let n = distinct.len() as f64;
    let centroid = [
        distinct.iter().map(|p| p[0]).sum::<f64>() / n,
        distinct.iter().map(|p| p[1]).sum::<f64>() / n,
        distinct.iter().map(|p| p[2]).sum::<f64>() / n,
    ];
    let offsets: Vec<[f64; 3]> = distinct
        .iter()
        .map(|p| [p[0] - centroid[0], p[1] - centroid[1], p[2] - centroid[2]])
        .collect();
    let extent = offsets
        .iter()
        .map(|o| (o[0] * o[0] + o[1] * o[1] + o[2] * o[2]).sqrt())
        .fold(0.0, f64::max);
    let scale = distinct
        .iter()
        .flatten()
        .fold(0.0f64, |m, v| m.max(v.abs()))
        .max(1.0);
    if extent <= 1e-12 * scale {
        return Err(ERR_COINCIDENT);
    }
    let mut covariance = [[0.0; 3]; 3];
    for o in &offsets {
        for i in 0..3 {
            for j in 0..3 {
                covariance[i][j] += o[i] * o[j];
            }
        }
    }
    if covariance.iter().flatten().any(|v| !v.is_finite()) {
        return Err(ERR_INVALID);
    }
    let (values, mut axis) = principal_axis(covariance);
    if values[0] - values[1] <= 1e-9 * values[0] {
        return Err(ERR_NO_DIRECTION);
    }
    let along = |p: [f64; 3], axis: [f64; 3]| {
        (p[0] - centroid[0]) * axis[0]
            + (p[1] - centroid[1]) * axis[1]
            + (p[2] - centroid[2]) * axis[2]
    };
    // Orient: from the first distinct point's side towards the last one's.
    let lean = along(distinct[distinct.len() - 1], axis) - along(distinct[0], axis);
    let flip = if lean != 0.0 {
        lean < 0.0
    } else {
        let big = (0..3)
            .max_by(|&i, &j| axis[i].abs().total_cmp(&axis[j].abs()))
            .unwrap_or(0);
        axis[big] < 0.0
    };
    if flip {
        axis = [-axis[0], -axis[1], -axis[2]];
    }
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    for &p in &distinct {
        let t = along(p, axis);
        lo = lo.min(t);
        hi = hi.max(t);
    }
    let at = |t: f64| {
        [
            centroid[0] + t * axis[0],
            centroid[1] + t * axis[1],
            centroid[2] + t * axis[2],
        ]
    };
    let (start, end) = (at(lo), at(hi));
    if start.iter().chain(&end).any(|v| !v.is_finite()) {
        return Err(ERR_INVALID);
    }
    let farthest = distinct
        .iter()
        .map(|&p| {
            let t = along(p, axis);
            let d = [0, 1, 2].map(|i| p[i] - centroid[i] - t * axis[i]);
            (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
        })
        .fold(0.0, f64::max);
    let max_deviation = if farthest <= 1e-12 * scale {
        0.0
    } else {
        farthest
    };
    Ok(Fit {
        start,
        end,
        max_deviation,
    })
}

/// Fit a line across the C ABI: `points` holds `3 * count` doubles, `out_line` receives
/// `[start.xyz, end.xyz, max_deviation]` (seven doubles). Returns `0`, or an `ERR_*` code with `out_line`
/// untouched.
///
/// # Safety
/// `points` must point to `3 * count` readable `f64` values and `out_line` to seven writable
/// ones, not overlapping.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_fit_line_v1(
    points: *const f64,
    count: usize,
    out_line: *mut f64,
) -> i32 {
    if count > MAX_POINTS || !raw_span_is_valid(out_line.cast_const(), 7) {
        return ERR_INVALID;
    }
    let Some(flat) = (unsafe { checked_slice(points, count * 3) }) else {
        return ERR_INVALID;
    };
    let (input, output) = (points as usize, out_line as usize);
    if input < output + 7 * 8 && output < input + count * 3 * 8 {
        return ERR_INVALID;
    }
    let rows: Vec<[f64; 3]> = flat.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();
    match fit_line(&rows) {
        Ok(Fit {
            start: s,
            end: e,
            max_deviation,
        }) => {
            let line = [s[0], s[1], s[2], e[0], e[1], e[2], max_deviation];
            unsafe { std::ptr::copy_nonoverlapping(line.as_ptr(), out_line, 7) };
            OK
        }
        Err(code) => code,
    }
}
