//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! The direction decision of `MatchCrvDir`: does a target curve already run the same way as a
//! reference curve, or must it be reversed?
//!
//! The host samples each curve (`PointAt` across its domain) and calls `Curve.Reverse()` on
//! the curves this module says to reverse; the comparison itself is here.
//!
//! OURS (the reference help does not define "same direction" for curves that are not parallel):
//! - open curves: reverse a target when `dot(target.end - target.start, ref.end - ref.start)`
//!   is negative; when either chord is (nearly) zero, both curves are compared by the tangent
//!   at their mid-parameter instead (a central difference of the samples around the middle);
//! - closed curves: compare orientation, the sign of `dot(area vector of target, area vector of
//!   reference)` (Newell's area vector of the sampled loop); a loop with no usable plane is
//!   refused;
//! - an open curve is never compared with a closed one.
#[cfg(test)]
use crate::detmath::DetMath;

use crate::{checked_slice, raw_span_is_valid};

pub const OK: i32 = 0;
pub const ERR_INVALID: i32 = -1;
/// One curve is open and the other closed.
pub const ERR_KIND_MISMATCH: i32 = -2;
/// The target is closed but its samples span no usable plane (zero area).
pub const ERR_TARGET_NO_PLANE: i32 = -3;
/// The reference is closed but its samples span no usable plane (zero area).
pub const ERR_REFERENCE_NO_PLANE: i32 = -4;
/// An open curve has no direction: its chord and its mid tangent are both zero.
pub const ERR_NO_DIRECTION: i32 = -5;

/// Most samples per curve accepted across the ABI (bounds the work on hostile input).
pub const MAX_SAMPLES: usize = 100_000;

/// A relative size below which a vector counts as zero.
const NEAR_ZERO: f64 = 1e-9;

/// One sampled curve: open curves list their points from start to end (at least three);
/// closed curves list one loop without repeating the first point (at least three).
#[derive(Clone, Copy, Debug)]
pub struct Samples<'a> {
    pub closed: bool,
    pub points: &'a [[f64; 3]],
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn norm(a: [f64; 3]) -> f64 {
    dot(a, a).sqrt()
}

fn polyline_length(points: &[[f64; 3]], closed: bool) -> f64 {
    let open: f64 = points.windows(2).map(|w| norm(sub(w[1], w[0]))).sum();
    match (closed, points.first(), points.last()) {
        (true, Some(&first), Some(&last)) => open + norm(sub(first, last)),
        _ => open,
    }
}

/// Newell's area vector of the sampled loop: half the sum of `p_i x p_{i+1}` (cyclic). It is
/// perpendicular to the loop's plane, its length is the enclosed area and its sign says which
/// way the loop runs about that normal. `None` when the area is negligible for the loop's size.
fn area_vector(points: &[[f64; 3]]) -> Option<[f64; 3]> {
    let n = points.len();
    let mut sum = [0.0; 3];
    for i in 0..n {
        let c = cross(points[i], points[(i + 1) % n]);
        sum = [sum[0] + c[0], sum[1] + c[1], sum[2] + c[2]];
    }
    let area = [0.5 * sum[0], 0.5 * sum[1], 0.5 * sum[2]];
    let length = polyline_length(points, true);
    (norm(area) > NEAR_ZERO * length * length).then_some(area)
}

/// The direction an open curve runs: its chord, or the mid tangent when `use_tangent`.
fn open_direction(points: &[[f64; 3]], use_tangent: bool) -> [f64; 3] {
    if use_tangent {
        let mid = points.len() / 2;
        sub(points[mid + 1], points[mid - 1])
    } else {
        sub(points[points.len() - 1], points[0])
    }
}

/// `Ok(true)` when `target` must be reversed to run the same way as `reference`, `Ok(false)`
/// when it already does, or the refusal code.
pub fn must_reverse(reference: Samples<'_>, target: Samples<'_>) -> Result<bool, i32> {
    for s in [reference, target] {
        if s.points.len() < 3
            || s.points.len() > MAX_SAMPLES
            || s.points.iter().flatten().any(|v| !v.is_finite())
        {
            return Err(ERR_INVALID);
        }
    }
    if reference.closed != target.closed {
        return Err(ERR_KIND_MISMATCH);
    }
    if reference.closed {
        let wanted = area_vector(reference.points).ok_or(ERR_REFERENCE_NO_PLANE)?;
        let have = area_vector(target.points).ok_or(ERR_TARGET_NO_PLANE)?;
        return Ok(dot(have, wanted) < 0.0);
    }
    let chord_is_zero = |s: Samples<'_>| {
        norm(open_direction(s.points, false)) <= NEAR_ZERO * polyline_length(s.points, false)
    };
    let use_tangent = chord_is_zero(reference) || chord_is_zero(target);
    let (wanted, have) = (
        open_direction(reference.points, use_tangent),
        open_direction(target.points, use_tangent),
    );
    if norm(wanted) == 0.0 || norm(have) == 0.0 {
        return Err(ERR_NO_DIRECTION);
    }
    Ok(dot(have, wanted) < 0.0)
}

fn overlaps(a: *const u8, a_len: usize, b: *const u8, b_len: usize) -> bool {
    let (a0, b0) = (a as usize, b as usize);
    a0 < b0.saturating_add(b_len) && b0 < a0.saturating_add(a_len)
}

/// Decide one target against one reference across the C ABI.
///
/// `ref_points`/`target_points` hold `count` points as `3 * count` doubles each (see
/// [`Samples`]); `*_closed` is 0 or 1. Returns `0` with `*out_reverse` set to 1 (reverse the
/// target) or 0 (already matching), or one of the `ERR_*` codes with `*out_reverse` untouched.
///
/// # Safety
/// `ref_points` and `target_points` must point to `3 * count` readable `f64` values each and
/// `out_reverse` to one writable byte, none overlapping.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_curve_direction_match_v1(
    ref_closed: u8,
    ref_points: *const f64,
    ref_count: usize,
    target_closed: u8,
    target_points: *const f64,
    target_count: usize,
    out_reverse: *mut u8,
) -> i32 {
    if ref_closed > 1
        || target_closed > 1
        || ref_count > MAX_SAMPLES
        || target_count > MAX_SAMPLES
        || out_reverse.is_null()
        || !raw_span_is_valid(out_reverse.cast_const(), 1)
    {
        return ERR_INVALID;
    }
    let (Some(ref_flat), Some(target_flat)) = (
        unsafe { checked_slice(ref_points, ref_count * 3) },
        unsafe { checked_slice(target_points, target_count * 3) },
    ) else {
        return ERR_INVALID;
    };
    let bytes = |len: usize| len * 3 * std::mem::size_of::<f64>();
    if overlaps(out_reverse, 1, ref_points.cast(), bytes(ref_count))
        || overlaps(out_reverse, 1, target_points.cast(), bytes(target_count))
    {
        return ERR_INVALID;
    }
    let rows = |flat: &[f64]| -> Vec<[f64; 3]> {
        flat.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect()
    };
    let (reference, target) = (rows(ref_flat), rows(target_flat));
    match must_reverse(
        Samples {
            closed: ref_closed == 1,
            points: &reference,
        },
        Samples {
            closed: target_closed == 1,
            points: &target,
        },
    ) {
        Ok(reverse) => {
            unsafe { out_reverse.write(u8::from(reverse)) };
            OK
        }
        Err(code) => code,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(from: [f64; 3], to: [f64; 3]) -> Vec<[f64; 3]> {
        (0..=8)
            .map(|i| {
                let t = f64::from(i) / 8.0;
                [
                    from[0] + (to[0] - from[0]) * t,
                    from[1] + (to[1] - from[1]) * t,
                    from[2] + (to[2] - from[2]) * t,
                ]
            })
            .collect()
    }

    fn circle(counter_clockwise: bool, cx: f64, z: f64) -> Vec<[f64; 3]> {
        (0..32)
            .map(|i| {
                let a = std::f64::consts::TAU * f64::from(i) / 32.0;
                let a = if counter_clockwise { a } else { -a };
                [cx + 2.0 * a.dcos(), 2.0 * a.dsin(), z]
            })
            .collect()
    }

    fn open(points: &[[f64; 3]]) -> Samples<'_> {
        Samples {
            closed: false,
            points,
        }
    }

    fn closed(points: &[[f64; 3]]) -> Samples<'_> {
        Samples {
            closed: true,
            points,
        }
    }

    #[test]
    fn open_curves_compare_their_chords() {
        // Reference (0,0,0)->(10,0,0); A (5,1,0)->(0,1,0) opposes, B (0,2,0)->(5,2,0) agrees.
        let reference = line([0.0, 0.0, 0.0], [10.0, 0.0, 0.0]);
        let a = line([5.0, 1.0, 0.0], [0.0, 1.0, 0.0]);
        let b = line([0.0, 2.0, 0.0], [5.0, 2.0, 0.0]);
        assert_eq!(must_reverse(open(&reference), open(&a)), Ok(true));
        assert_eq!(must_reverse(open(&reference), open(&b)), Ok(false));
        // Perpendicular curves are left alone (no opposition to undo).
        let up = line([0.0, 0.0, 0.0], [0.0, 5.0, 0.0]);
        assert_eq!(must_reverse(open(&reference), open(&up)), Ok(false));
        // A slanted target is judged by its chord's component along the reference.
        let slanted = line([9.0, 4.0, 0.0], [1.0, 1.0, 0.0]);
        assert_eq!(must_reverse(open(&reference), open(&slanted)), Ok(true));
    }

    #[test]
    fn near_closed_open_curves_fall_back_to_the_mid_tangent() {
        // An open "C" whose ends nearly meet: chord ~0, so compare mid tangents. The reference
        // runs up through its middle; the target runs down through its middle.
        let c_up: Vec<[f64; 3]> = (0..=16)
            .map(|i| {
                let a = -std::f64::consts::PI + std::f64::consts::TAU * f64::from(i) / 16.0;
                [a.dcos(), a.dsin(), 0.0]
            })
            .collect();
        let c_down: Vec<[f64; 3]> = c_up.iter().rev().copied().collect();
        // Both are counter-clockwise/clockwise full turns whose chord is zero.
        assert_eq!(must_reverse(open(&c_up), open(&c_down)), Ok(true));
        assert_eq!(must_reverse(open(&c_up), open(&c_up)), Ok(false));
        // A straight reference against a looping target uses mid tangents for both.
        let reference = line([-1.0, 1.0, 0.0], [1.0, 1.0, 0.0]);
        assert_eq!(must_reverse(open(&reference), open(&c_up)), Ok(false));
    }

    #[test]
    fn closed_curves_compare_orientation_in_the_reference_plane() {
        let ccw = circle(true, 0.0, 0.0);
        let cw = circle(false, 10.0, 0.0);
        assert_eq!(must_reverse(closed(&ccw), closed(&cw)), Ok(true));
        assert_eq!(
            must_reverse(closed(&ccw), closed(&circle(true, 10.0, 0.0))),
            Ok(false)
        );
        // Orientation is about the reference's plane normal: a circle in the same plane lifted
        // along Z is judged the same way.
        assert_eq!(
            must_reverse(closed(&ccw), closed(&circle(false, 0.0, 5.0))),
            Ok(true)
        );
        // A clockwise reference flips what "matching" means.
        assert_eq!(must_reverse(closed(&cw), closed(&ccw)), Ok(true));
    }

    #[test]
    fn refusals_are_named_by_code() {
        let ccw = circle(true, 0.0, 0.0);
        let reference = line([0.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
        assert_eq!(
            must_reverse(open(&reference), closed(&ccw)),
            Err(ERR_KIND_MISMATCH)
        );
        assert_eq!(
            must_reverse(closed(&ccw), open(&reference)),
            Err(ERR_KIND_MISMATCH)
        );
        // A closed loop that encloses no area (all samples on a line) has no plane.
        let flat: Vec<[f64; 3]> = (0..8).map(|i| [f64::from(i), 0.0, 0.0]).collect();
        assert_eq!(
            must_reverse(closed(&ccw), closed(&flat)),
            Err(ERR_TARGET_NO_PLANE)
        );
        assert_eq!(
            must_reverse(closed(&flat), closed(&ccw)),
            Err(ERR_REFERENCE_NO_PLANE)
        );
        // A curve that is a single repeated point has no direction.
        let dot = vec![[1.0, 1.0, 1.0]; 5];
        assert_eq!(
            must_reverse(open(&reference), open(&dot)),
            Err(ERR_NO_DIRECTION)
        );
        // Too few samples, and non-finite samples.
        assert_eq!(
            must_reverse(open(&reference[..2]), open(&reference)),
            Err(ERR_INVALID)
        );
        let mut bad = reference.clone();
        bad[3][1] = f64::NAN;
        assert_eq!(must_reverse(open(&reference), open(&bad)), Err(ERR_INVALID));
    }

    #[test]
    fn ffi_reports_the_decision_and_rejects_malformed_arguments() {
        let flat = |points: &[[f64; 3]]| -> Vec<f64> { points.iter().flatten().copied().collect() };
        let reference = flat(&line([0.0, 0.0, 0.0], [10.0, 0.0, 0.0]));
        let opposing = flat(&line([5.0, 1.0, 0.0], [0.0, 1.0, 0.0]));
        let mut out = 7u8;
        let rc = unsafe {
            narwhal_pure_core_curve_direction_match_v1(
                0,
                reference.as_ptr(),
                9,
                0,
                opposing.as_ptr(),
                9,
                &mut out,
            )
        };
        assert_eq!((rc, out), (OK, 1));
        // A refusal leaves the output untouched; so does a bad flag or a null output.
        let mut untouched = 7u8;
        let rc = unsafe {
            narwhal_pure_core_curve_direction_match_v1(
                0,
                reference.as_ptr(),
                9,
                1,
                opposing.as_ptr(),
                9,
                &mut untouched,
            )
        };
        assert_eq!((rc, untouched), (ERR_KIND_MISMATCH, 7));
        let rc = unsafe {
            narwhal_pure_core_curve_direction_match_v1(
                2,
                reference.as_ptr(),
                9,
                0,
                opposing.as_ptr(),
                9,
                &mut untouched,
            )
        };
        assert_eq!((rc, untouched), (ERR_INVALID, 7));
        let rc = unsafe {
            narwhal_pure_core_curve_direction_match_v1(
                0,
                reference.as_ptr(),
                9,
                0,
                opposing.as_ptr(),
                9,
                std::ptr::null_mut(),
            )
        };
        assert_eq!(rc, ERR_INVALID);
    }
}
