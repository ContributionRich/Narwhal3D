//! Exact equal-chord-length division parameters on a NURBS curve (`Divide` with
//! `Split=Yes` + `EqualChordLength`).
//!
//! Walks forward from the curve's start parameter `t0`, finding each next parameter
//! `t_k > t_{k-1}` where `||C(t_k) - C(t_{k-1})|| == chord` using knot-span-aware
//! bracketing and bisection-guarded Newton-Raphson refinement with the exact openNURBS
//! evaluator (`crate::nearest::Nurbs`).
//!
//! Error codes:
//! - `DIVIDE_CHORD_OK` (0): succeeded; `out_count` and `out_has_remainder` are written,
//!   and `out_params[0..out_count]` holds the strictly increasing interior split parameters.
//! - `DIVIDE_CHORD_ERR_NULL` (-1): null pointer for a required input or output.
//! - `DIVIDE_CHORD_ERR_INPUT` (-2): invalid scalar/array input, non-finite values,
//!   malformed NURBS data, misaligned pointer, or exceeded max cut count.
//! - `DIVIDE_CHORD_ERR_CAPACITY` (-3): `out_capacity` is smaller than the required count;
//!   `out_count` and `out_has_remainder` are still written so the caller can resize (two-pass).
//! - `DIVIDE_CHORD_ERR_CHORD_TOO_LONG` (-4): no point on the curve reaches `chord` distance
//!   from the curve start.
//! - `DIVIDE_CHORD_ERR_ZERO_LENGTH` (-5): degenerate zero-length curve.
//! - `DIVIDE_CHORD_ERR_OVERLAP` (-6): an output buffer overlaps an input or another output.

use std::mem::size_of;
use std::ptr;

use crate::nearest::Nurbs;

pub const DIVIDE_CHORD_OK: i32 = 0;
pub const DIVIDE_CHORD_ERR_NULL: i32 = -1;
pub const DIVIDE_CHORD_ERR_INPUT: i32 = -2;
pub const DIVIDE_CHORD_ERR_CAPACITY: i32 = -3;
pub const DIVIDE_CHORD_ERR_CHORD_TOO_LONG: i32 = -4;
pub const DIVIDE_CHORD_ERR_ZERO_LENGTH: i32 = -5;
pub const DIVIDE_CHORD_ERR_OVERLAP: i32 = -6;

const MAX_CVS: usize = 1 << 20;
const CV_STRIDE: usize = 4;
const MAX_CUTS: usize = 100_000;
const NEWTON_STEPS: usize = 60;
const ZERO_LEN_TOL: f64 = 1e-12;
const END_TOL_BASE: f64 = 1e-9;

#[inline]
fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

#[inline]
fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn span_bytes<T>(len: usize) -> Option<usize> {
    let bytes = len.checked_mul(size_of::<T>())?;
    (bytes <= isize::MAX as usize).then_some(bytes)
}

#[inline]
fn byte_ranges_overlap(a_addr: usize, a_bytes: usize, b_addr: usize, b_bytes: usize) -> bool {
    if a_bytes == 0 || b_bytes == 0 {
        return false;
    }
    let a_end = a_addr.saturating_add(a_bytes);
    let b_end = b_addr.saturating_add(b_bytes);
    a_addr < b_end && b_addr < a_end
}

fn any_output_pair_overlaps(outputs: &[(usize, usize)]) -> bool {
    for i in 0..outputs.len() {
        for j in (i + 1)..outputs.len() {
            if byte_ranges_overlap(outputs[i].0, outputs[i].1, outputs[j].0, outputs[j].1) {
                return true;
            }
        }
    }
    false
}

/// Strictly increasing knot breakpoints covering `[t0, t1]`.
fn knot_breakpoints(curve: &Nurbs<'_>, t0: f64, t1: f64) -> Vec<f64> {
    let (_, knots) = curve.degree_and_knots();
    let grain = (t1 - t0).abs() * 1e-12;
    let mut vals = Vec::with_capacity(knots.len() + 2);
    vals.push(t0);
    for &k in knots {
        if t0 + grain < k && k < t1 - grain {
            vals.push(k);
        }
    }
    vals.push(t1);
    vals.sort_by(f64::total_cmp);
    let mut out = Vec::with_capacity(vals.len());
    out.push(vals[0]);
    for &v in &vals[1..] {
        if v - out[out.len() - 1] > grain {
            out.push(v);
        }
    }
    if out.len() < 2 {
        out = vec![t0, t1];
    } else if let Some(last) = out.last_mut() {
        *last = t1;
    }
    out
}

/// Coarse polyline length estimate on `[a, b]` using `samples` sub-segments.
fn span_length_estimate(curve: &Nurbs<'_>, a: f64, b: f64, samples: usize) -> Option<f64> {
    let mut prev = curve.point(a);
    if !prev.iter().all(|v| v.is_finite()) {
        return None;
    }
    let mut total = 0.0;
    let inv = 1.0 / (samples as f64);
    for k in 1..=samples {
        let t = if k == samples {
            b
        } else {
            a + (b - a) * (k as f64 * inv)
        };
        let p = curve.point(t);
        if !p.iter().all(|v| v.is_finite()) {
            return None;
        }
        total += dist3(prev, p);
        prev = p;
    }
    total.is_finite().then_some(total)
}

/// Refine a root of `||C(t) - anchor|| - chord = 0` inside `[lo, hi]` where
/// `f(lo) <= 0 <= f(hi)` using bisection-guarded Newton-Raphson.
fn refine_chord_root(
    curve: &Nurbs<'_>,
    anchor: [f64; 3],
    chord: f64,
    lo_pair: (f64, f64),
    hi_pair: (f64, f64),
    domain_span: f64,
) -> Option<f64> {
    let (mut lo, f_lo) = lo_pair;
    let (mut hi, f_hi) = hi_pair;
    let f_tol = 1e-13 * chord.max(1.0);
    let t_tol = 1e-14 * domain_span.max(1.0);
    let denom = f_hi - f_lo;
    let seed = if denom > 1e-15 {
        lo + (hi - lo) * (-f_lo / denom)
    } else {
        0.5 * (lo + hi)
    };
    let mut t = if lo < seed && seed < hi {
        seed
    } else {
        0.5 * (lo + hi)
    };

    for _ in 0..NEWTON_STEPS {
        let [p, dp] = curve.point_and_tangent(t);
        if !p.iter().chain(&dp).all(|v| v.is_finite()) {
            return None;
        }
        let dx = [p[0] - anchor[0], p[1] - anchor[1], p[2] - anchor[2]];
        let d = (dx[0] * dx[0] + dx[1] * dx[1] + dx[2] * dx[2]).sqrt();
        let f = d - chord;
        if f.abs() <= f_tol || (hi - lo) <= t_tol {
            return Some(t);
        }
        if f > 0.0 {
            hi = t;
        } else {
            lo = t;
        }
        let df = if d > 1e-15 { dot3(dx, dp) / d } else { 0.0 };
        let step = if df.abs() > 1e-15 {
            t - f / df
        } else {
            0.5 * (lo + hi)
        };
        t = if lo < step && step < hi {
            step
        } else {
            0.5 * (lo + hi)
        };
    }
    Some(0.5 * (lo + hi))
}

/// Find the first parameter `t > t_anchor` in `(t_anchor, t1]` where
/// `||C(t) - p_anchor|| == chord`, starting from knot span `span_idx`.
#[allow(clippy::too_many_arguments)]
fn find_next_chord(
    curve: &Nurbs<'_>,
    breaks: &[f64],
    span_lens: &[f64],
    span_idx: &mut usize,
    t_anchor: f64,
    p_anchor: [f64; 3],
    chord: f64,
    t1: f64,
    domain_span: f64,
    end_tol: f64,
) -> Result<Option<f64>, i32> {
    let mut t_lo = t_anchor;
    let mut f_lo = -chord;

    for idx in *span_idx..(breaks.len() - 1) {
        let a = breaks[idx];
        let b = breaks[idx + 1];
        if b <= t_anchor {
            continue;
        }
        let seg_start = if t_anchor > a { t_anchor } else { a };
        let full_span = b - a;
        if full_span <= 0.0 {
            continue;
        }
        let frac = ((b - seg_start) / full_span).clamp(0.0, 1.0);
        let est_len = span_lens[idx] * frac;
        let sub_steps = ((est_len / (0.25 * chord)).ceil() as usize).clamp(16, 2048);
        let inv = 1.0 / (sub_steps as f64);

        for k in 1..=sub_steps {
            let t_hi = if k == sub_steps {
                b
            } else {
                seg_start + (b - seg_start) * (k as f64 * inv)
            };
            let p_hi = curve.point(t_hi);
            if !p_hi.iter().all(|v| v.is_finite()) {
                return Err(DIVIDE_CHORD_ERR_INPUT);
            }
            let f_hi = dist3(p_hi, p_anchor) - chord;
            if f_hi >= 0.0 {
                let root = refine_chord_root(
                    curve,
                    p_anchor,
                    chord,
                    (t_lo, f_lo),
                    (t_hi, f_hi),
                    domain_span,
                )
                .ok_or(DIVIDE_CHORD_ERR_INPUT)?;
                *span_idx = idx;
                return Ok(Some(root));
            }
            t_lo = t_hi;
            f_lo = f_hi;
        }
    }

    // No crossing reached >= chord; check if the curve end itself is within tolerance of chord.
    let p_end = curve.point(t1);
    if !p_end.iter().all(|v| v.is_finite()) {
        return Err(DIVIDE_CHORD_ERR_INPUT);
    }
    if (dist3(p_end, p_anchor) - chord).abs() <= end_tol {
        return Ok(Some(t1));
    }
    Ok(None)
}

/// Pure Rust equal-chord-length parameter solver.
///
/// Returns `(interior_split_params, has_remainder)`.
pub fn solve_equal_chord_params(curve: &Nurbs<'_>, chord: f64) -> Result<(Vec<f64>, bool), i32> {
    if !chord.is_finite() || chord <= 0.0 {
        return Err(DIVIDE_CHORD_ERR_INPUT);
    }
    let (t0, t1) = curve.domain();
    let domain_span = t1 - t0;
    if !t0.is_finite() || !t1.is_finite() || domain_span <= 0.0 {
        return Err(DIVIDE_CHORD_ERR_ZERO_LENGTH);
    }

    let breaks = knot_breakpoints(curve, t0, t1);
    let mut span_lens = Vec::with_capacity(breaks.len() - 1);
    let mut total_est = 0.0;
    for w in breaks.windows(2) {
        let len = span_length_estimate(curve, w[0], w[1], 8).ok_or(DIVIDE_CHORD_ERR_INPUT)?;
        span_lens.push(len);
        total_est += len;
    }
    if !total_est.is_finite() || total_est <= ZERO_LEN_TOL {
        return Err(DIVIDE_CHORD_ERR_ZERO_LENGTH);
    }

    let p_end = curve.point(t1);
    let mut t_anchor = t0;
    let mut p_anchor = curve.point(t0);
    if !p_anchor.iter().chain(&p_end).all(|v| v.is_finite()) {
        return Err(DIVIDE_CHORD_ERR_INPUT);
    }

    let end_tol = END_TOL_BASE * chord.max(1e-15);
    let param_end_tol = 1e-12 * domain_span;
    let mut cuts = Vec::new();
    let mut span_idx = 0usize;

    loop {
        match find_next_chord(
            curve,
            &breaks,
            &span_lens,
            &mut span_idx,
            t_anchor,
            p_anchor,
            chord,
            t1,
            domain_span,
            end_tol,
        )? {
            None => {
                if cuts.is_empty() {
                    return Err(DIVIDE_CHORD_ERR_CHORD_TOO_LONG);
                }
                return Ok((cuts, true));
            }
            Some(t_next) => {
                let p_next = curve.point(t_next);
                let p_mid = curve.point(0.5 * (t_next + t1));
                if !p_next.iter().chain(&p_mid).all(|v| v.is_finite()) {
                    return Err(DIVIDE_CHORD_ERR_INPUT);
                }
                let at_end = (t1 - t_next) <= param_end_tol
                    || (dist3(p_next, p_end) <= end_tol && dist3(p_mid, p_end) <= end_tol);
                if at_end {
                    return Ok((cuts, false));
                }
                if cuts.len() >= MAX_CUTS {
                    return Err(DIVIDE_CHORD_ERR_INPUT);
                }
                cuts.push(t_next);
                t_anchor = t_next;
                p_anchor = p_next;
            }
        }
    }
}

/// C ABI: compute exact interior split parameters for `Divide` with `Split=Yes` and
/// `EqualChordLength`.
///
/// Supports a two-pass capacity protocol: when `out_capacity` is smaller than the
/// number of interior cuts (including `out_params == NULL, out_capacity == 0`),
/// `*out_count` and `*out_has_remainder` are written and `DIVIDE_CHORD_ERR_CAPACITY` (-3)
/// is returned without writing to `out_params`.
///
/// # Safety
/// - `knots` must be readable for `knot_count` `f64` values.
/// - `cvs` must be readable for `cv_count * 4` `f64` values (homogeneous `x*w, y*w, z*w, w`).
/// - `out_count` and `out_has_remainder` must each be non-null, aligned, and writable
///   for one value (may be uninitialized).
/// - When `out_capacity > 0`, `out_params` must be non-null, aligned, and writable for
///   `out_capacity` `f64` values (may be uninitialized).
/// - No output buffer may overlap any input buffer or another output buffer.
#[allow(clippy::too_many_arguments)]
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_divide_equal_chord_params(
    order: usize,
    knots: *const f64,
    knot_count: usize,
    cvs: *const f64,
    cv_count: usize,
    rational: u8,
    chord: f64,
    out_params: *mut f64,
    out_capacity: usize,
    out_count: *mut usize,
    out_has_remainder: *mut u8,
) -> i32 {
    if out_count.is_null() || out_has_remainder.is_null() {
        return DIVIDE_CHORD_ERR_NULL;
    }
    if out_capacity > 0 && out_params.is_null() {
        return DIVIDE_CHORD_ERR_NULL;
    }
    if !crate::raw_span_is_valid(out_count.cast_const(), 1)
        || !crate::raw_span_is_valid(out_has_remainder.cast_const(), 1)
        || !crate::raw_span_is_valid(out_params.cast_const(), out_capacity)
    {
        return DIVIDE_CHORD_ERR_INPUT;
    }
    if cv_count > MAX_CVS || rational > 1 || !chord.is_finite() || chord <= 0.0 {
        return DIVIDE_CHORD_ERR_INPUT;
    }
    let Some(cv_doubles) = cv_count.checked_mul(CV_STRIDE) else {
        return DIVIDE_CHORD_ERR_INPUT;
    };
    if (knot_count > 0 && knots.is_null()) || (cv_doubles > 0 && cvs.is_null()) {
        return DIVIDE_CHORD_ERR_NULL;
    }
    if !crate::raw_span_is_valid(knots, knot_count) || !crate::raw_span_is_valid(cvs, cv_doubles) {
        return DIVIDE_CHORD_ERR_INPUT;
    }

    let Some(knot_bytes) = span_bytes::<f64>(knot_count) else {
        return DIVIDE_CHORD_ERR_INPUT;
    };
    let Some(cv_bytes) = span_bytes::<f64>(cv_doubles) else {
        return DIVIDE_CHORD_ERR_INPUT;
    };
    let Some(out_params_bytes) = span_bytes::<f64>(out_capacity) else {
        return DIVIDE_CHORD_ERR_INPUT;
    };
    let outputs = [
        (out_params as usize, out_params_bytes),
        (out_count as usize, size_of::<usize>()),
        (out_has_remainder as usize, size_of::<u8>()),
    ];
    if any_output_pair_overlaps(&outputs) {
        return DIVIDE_CHORD_ERR_OVERLAP;
    }
    for &(o_addr, o_bytes) in &outputs {
        if byte_ranges_overlap(knots as usize, knot_bytes, o_addr, o_bytes)
            || byte_ranges_overlap(cvs as usize, cv_bytes, o_addr, o_bytes)
        {
            return DIVIDE_CHORD_ERR_OVERLAP;
        }
    }

    let (Some(curve_knots), Some(cv_values)) =
        (unsafe { crate::checked_slice(knots, knot_count) }, unsafe {
            crate::checked_slice(cvs, cv_doubles)
        })
    else {
        return DIVIDE_CHORD_ERR_NULL;
    };
    if !curve_knots.iter().chain(cv_values).all(|v| v.is_finite()) {
        return DIVIDE_CHORD_ERR_INPUT;
    }
    let Some(curve) = Nurbs::new(order, curve_knots, cv_values, rational == 1) else {
        return DIVIDE_CHORD_ERR_INPUT;
    };

    let (params, has_remainder) = match solve_equal_chord_params(&curve, chord) {
        Ok(res) => res,
        Err(code) => return code,
    };

    unsafe {
        ptr::write(out_count, params.len());
        ptr::write(out_has_remainder, u8::from(has_remainder));
    }
    if out_capacity < params.len() {
        return DIVIDE_CHORD_ERR_CAPACITY;
    }
    if !params.is_empty() {
        unsafe {
            ptr::copy_nonoverlapping(params.as_ptr(), out_params, params.len());
        }
    }
    DIVIDE_CHORD_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;
    use std::mem::MaybeUninit;

    /// Exact rational degree-2 semicircle of radius `r` on `[0, PI]` in the XY plane.
    fn semicircle_nurbs(r: f64) -> (Vec<f64>, Vec<f64>) {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let knots = vec![0.0, 0.0, 0.5 * PI, 0.5 * PI, PI, PI];
        let cvs = vec![
            r,
            0.0,
            0.0,
            1.0, // CV0
            r * w,
            r * w,
            0.0,
            w, // CV1
            0.0,
            r,
            0.0,
            1.0, // CV2
            -r * w,
            r * w,
            0.0,
            w, // CV3
            -r,
            0.0,
            0.0,
            1.0, // CV4
        ];
        (knots, cvs)
    }

    /// Exact rational degree-2 full circle of radius `r` on `[0, 2*PI]` in the XY plane.
    fn circle_nurbs(r: f64) -> (Vec<f64>, Vec<f64>) {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let knots = vec![
            0.0,
            0.0,
            0.5 * PI,
            0.5 * PI,
            PI,
            PI,
            1.5 * PI,
            1.5 * PI,
            2.0 * PI,
            2.0 * PI,
        ];
        let cvs = vec![
            r,
            0.0,
            0.0,
            1.0, // 0
            r * w,
            r * w,
            0.0,
            w, // 1
            0.0,
            r,
            0.0,
            1.0, // 2
            -r * w,
            r * w,
            0.0,
            w, // 3
            -r,
            0.0,
            0.0,
            1.0, // 4
            -r * w,
            -r * w,
            0.0,
            w, // 5
            0.0,
            -r,
            0.0,
            1.0, // 6
            r * w,
            -r * w,
            0.0,
            w, // 7
            r,
            0.0,
            0.0,
            1.0, // 8
        ];
        (knots, cvs)
    }

    /// Straight line from `(0, 0, 0)` to `(length, 0, 0)` on `[0, length]`.
    fn line_nurbs(length: f64) -> (Vec<f64>, Vec<f64>) {
        let knots = vec![0.0, length];
        let cvs = vec![0.0, 0.0, 0.0, 1.0, length, 0.0, 0.0, 1.0];
        (knots, cvs)
    }

    #[test]
    fn semicircle_r10_chord5_exact_chords_and_remainder() {
        let (knots, cvs) = semicircle_nurbs(10.0);
        let curve = Nurbs::new(3, &knots, &cvs, true).unwrap();
        let (params, has_rem) = solve_equal_chord_params(&curve, 5.0).unwrap();

        // 2 * asin(5 / 20) = 0.5053605102841573 rad; floor(pi / dtheta) = 6 full chords + remainder.
        assert_eq!(params.len(), 6);
        assert!(has_rem);

        let mut prev = curve.point(0.0);
        for &t in &params {
            let p = curve.point(t);
            let chord = dist3(prev, p);
            assert!(
                (chord - 5.0).abs() < 1e-11,
                "expected chord 5.0, got {chord}"
            );
            // Every split point must lie on the circle of radius 10.
            let rad = (p[0] * p[0] + p[1] * p[1]).sqrt();
            assert!((rad - 10.0).abs() < 1e-11, "off circle: r={rad}");
            prev = p;
        }
        // Remainder piece is strictly shorter than 5.0.
        let rem_chord = dist3(prev, curve.point(PI));
        assert!(rem_chord > 1.0 && rem_chord < 1.2, "rem_chord={rem_chord}");
    }

    #[test]
    fn closed_circle_hexagon_exact_no_remainder() {
        // Radius 10, chord 10 => exact regular hexagon: 5 interior cuts, 6 pieces, no remainder.
        let (knots, cvs) = circle_nurbs(10.0);
        let curve = Nurbs::new(3, &knots, &cvs, true).unwrap();
        let (params, has_rem) = solve_equal_chord_params(&curve, 10.0).unwrap();
        assert_eq!(params.len(), 5);
        assert!(!has_rem);

        let mut prev = curve.point(0.0);
        for &t in &params {
            let p = curve.point(t);
            assert!((dist3(prev, p) - 10.0).abs() < 1e-11);
            prev = p;
        }
        assert!((dist3(prev, curve.point(2.0 * PI)) - 10.0).abs() < 1e-11);
    }

    #[test]
    fn straight_line_exact_and_remainder_and_whole_curve() {
        let (knots, cvs) = line_nurbs(10.0);
        let curve = Nurbs::new(2, &knots, &cvs, false).unwrap();

        let (p_rem, has_rem) = solve_equal_chord_params(&curve, 3.0).unwrap();
        assert!(has_rem);
        assert_eq!(p_rem.len(), 3);
        assert!((p_rem[0] - 3.0).abs() < 1e-12);
        assert!((p_rem[1] - 6.0).abs() < 1e-12);
        assert!((p_rem[2] - 9.0).abs() < 1e-12);

        let (p_exact, has_rem2) = solve_equal_chord_params(&curve, 2.5).unwrap();
        assert!(!has_rem2);
        assert_eq!(p_exact.len(), 3);
        assert!((p_exact[2] - 7.5).abs() < 1e-12);

        // Chord == full curve length => 0 interior cuts, no remainder.
        let (p_whole, has_rem3) = solve_equal_chord_params(&curve, 10.0).unwrap();
        assert!(!has_rem3);
        assert!(p_whole.is_empty());

        // Chord > curve length => ERR_CHORD_TOO_LONG.
        assert_eq!(
            solve_equal_chord_params(&curve, 10.5),
            Err(DIVIDE_CHORD_ERR_CHORD_TOO_LONG)
        );
    }

    #[test]
    fn zero_length_curve_and_bad_chord_refused() {
        let knots = [0.0, 1.0];
        let cvs = [1.0, 2.0, 3.0, 1.0, 1.0, 2.0, 3.0, 1.0];
        let curve = Nurbs::new(2, &knots, &cvs, false).unwrap();
        assert_eq!(
            solve_equal_chord_params(&curve, 1.0),
            Err(DIVIDE_CHORD_ERR_ZERO_LENGTH)
        );
        assert_eq!(
            solve_equal_chord_params(&curve, 0.0),
            Err(DIVIDE_CHORD_ERR_INPUT)
        );
        assert_eq!(
            solve_equal_chord_params(&curve, -2.0),
            Err(DIVIDE_CHORD_ERR_INPUT)
        );
        assert_eq!(
            solve_equal_chord_params(&curve, f64::NAN),
            Err(DIVIDE_CHORD_ERR_INPUT)
        );
    }

    #[test]
    fn ffi_maybe_uninit_two_pass_capacity_and_safety_checks() {
        let (knots, cvs) = semicircle_nurbs(10.0);

        // 1. Two-pass query with null out_params and capacity 0, using MaybeUninit outputs.
        let mut count = MaybeUninit::<usize>::uninit();
        let mut rem = MaybeUninit::<u8>::uninit();
        let code = unsafe {
            narwhal_pure_core_divide_equal_chord_params(
                3,
                knots.as_ptr(),
                knots.len(),
                cvs.as_ptr(),
                cvs.len() / 4,
                1,
                5.0,
                ptr::null_mut(),
                0,
                count.as_mut_ptr(),
                rem.as_mut_ptr(),
            )
        };
        assert_eq!(code, DIVIDE_CHORD_ERR_CAPACITY);
        let needed = unsafe { count.assume_init() };
        let has_rem = unsafe { rem.assume_init() };
        assert_eq!(needed, 6);
        assert_eq!(has_rem, 1);

        // 2. Short non-null buffer still reports ERR_CAPACITY and exact count.
        let mut short_buf = [MaybeUninit::<f64>::uninit(); 3];
        let mut count2 = MaybeUninit::<usize>::uninit();
        let mut rem2 = MaybeUninit::<u8>::uninit();
        let code_short = unsafe {
            narwhal_pure_core_divide_equal_chord_params(
                3,
                knots.as_ptr(),
                knots.len(),
                cvs.as_ptr(),
                cvs.len() / 4,
                1,
                5.0,
                short_buf.as_mut_ptr().cast::<f64>(),
                short_buf.len(),
                count2.as_mut_ptr(),
                rem2.as_mut_ptr(),
            )
        };
        assert_eq!(code_short, DIVIDE_CHORD_ERR_CAPACITY);
        assert_eq!(unsafe { count2.assume_init() }, 6);

        // 3. Full MaybeUninit buffer succeeds and writes exact split parameters.
        let mut full_buf = [MaybeUninit::<f64>::uninit(); 6];
        let mut count3 = MaybeUninit::<usize>::uninit();
        let mut rem3 = MaybeUninit::<u8>::uninit();
        let code_ok = unsafe {
            narwhal_pure_core_divide_equal_chord_params(
                3,
                knots.as_ptr(),
                knots.len(),
                cvs.as_ptr(),
                cvs.len() / 4,
                1,
                5.0,
                full_buf.as_mut_ptr().cast::<f64>(),
                full_buf.len(),
                count3.as_mut_ptr(),
                rem3.as_mut_ptr(),
            )
        };
        assert_eq!(code_ok, DIVIDE_CHORD_OK);
        assert_eq!(unsafe { count3.assume_init() }, 6);
        assert_eq!(unsafe { rem3.assume_init() }, 1);
        let written: Vec<f64> = full_buf
            .iter()
            .map(|slot| unsafe { slot.assume_init() })
            .collect();
        assert!(written.windows(2).all(|w| w[1] > w[0]));

        // 4. Null pointer refusals.
        let mut out_ok = [0.0_f64; 6];
        let mut c = 0usize;
        let mut r = 0u8;
        assert_eq!(
            unsafe {
                narwhal_pure_core_divide_equal_chord_params(
                    3,
                    ptr::null(),
                    knots.len(),
                    cvs.as_ptr(),
                    cvs.len() / 4,
                    1,
                    5.0,
                    out_ok.as_mut_ptr(),
                    out_ok.len(),
                    &mut c,
                    &mut r,
                )
            },
            DIVIDE_CHORD_ERR_NULL
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_divide_equal_chord_params(
                    3,
                    knots.as_ptr(),
                    knots.len(),
                    cvs.as_ptr(),
                    cvs.len() / 4,
                    1,
                    5.0,
                    ptr::null_mut(),
                    4,
                    &mut c,
                    &mut r,
                )
            },
            DIVIDE_CHORD_ERR_NULL
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_divide_equal_chord_params(
                    3,
                    knots.as_ptr(),
                    knots.len(),
                    cvs.as_ptr(),
                    cvs.len() / 4,
                    1,
                    5.0,
                    out_ok.as_mut_ptr(),
                    out_ok.len(),
                    ptr::null_mut(),
                    &mut r,
                )
            },
            DIVIDE_CHORD_ERR_NULL
        );
        assert_eq!(
            unsafe {
                narwhal_pure_core_divide_equal_chord_params(
                    3,
                    knots.as_ptr(),
                    knots.len(),
                    cvs.as_ptr(),
                    cvs.len() / 4,
                    1,
                    5.0,
                    out_ok.as_mut_ptr(),
                    out_ok.len(),
                    &mut c,
                    ptr::null_mut(),
                )
            },
            DIVIDE_CHORD_ERR_NULL
        );

        // 5. Overlap refusal: out_params aliases knots.
        let mut knots_mut = knots.clone();
        assert_eq!(
            unsafe {
                narwhal_pure_core_divide_equal_chord_params(
                    3,
                    knots_mut.as_ptr(),
                    knots_mut.len(),
                    cvs.as_ptr(),
                    cvs.len() / 4,
                    1,
                    5.0,
                    knots_mut.as_mut_ptr(),
                    knots_mut.len(),
                    &mut c,
                    &mut r,
                )
            },
            DIVIDE_CHORD_ERR_OVERLAP
        );

        // 6. Overlap refusal: out_has_remainder aliases out_count.
        assert_eq!(
            unsafe {
                narwhal_pure_core_divide_equal_chord_params(
                    3,
                    knots.as_ptr(),
                    knots.len(),
                    cvs.as_ptr(),
                    cvs.len() / 4,
                    1,
                    5.0,
                    out_ok.as_mut_ptr(),
                    out_ok.len(),
                    &mut c,
                    (&mut c as *mut usize).cast::<u8>(),
                )
            },
            DIVIDE_CHORD_ERR_OVERLAP
        );
    }
}
