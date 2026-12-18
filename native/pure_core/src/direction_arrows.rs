//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! The display half of `Dir`: where its direction arrows sit, what they look like, and which
//! sample the cursor inspects.
//!
//! The host evaluates the EXACT document geometry (curve `PointAt`/`TangentAt`, exact OCCT
//! face normals) at the parameters this module chooses and hands back `(point, direction)`
//! pairs; everything below is decided here. Nothing in this module ever becomes geometry:
//! the arrows are display wires only.
//!
//! OURS (the reference help says only "Arrows show the directions on curves or normal
//! directions on surfaces"):
//! - sample parameters are cell centres `(i + 0.5) / n` of the normalised domain, so an
//!   arrow never sits on an open curve's end or on a face's seam;
//! - an arrow's length is `length_fraction` of the diagonal of the object's sample extent;
//!   its head is a pair of crossed barbs (four strokes, 20% of the length back from the tip,
//!   spread 8% each side), so it reads as an arrow from every view direction;
//! - the inspected sample is the nearest one to the cursor, refused beyond
//!   `reach_fraction` of the extent diagonal.
#[cfg(test)]
use crate::detmath::DetMath;

use crate::{checked_slice, checked_slice_mut, raw_span_is_valid};

pub const OK: i32 = 0;
pub const ERR_INVALID: i32 = -1;
/// Every sample point coincides: the object has no extent to size an arrow from.
pub const ERR_NO_EXTENT: i32 = -2;

/// Most samples / arrows accepted across the ABI (bounds the work on hostile input).
pub const MAX_SAMPLES: usize = 1_000_000;
/// Points in one arrow polyline: base, tip, then four barbs each returning to the tip.
pub const ARROW_POINTS: usize = 10;
/// Index written by the hover pick when no sample is close enough.
pub const NO_SAMPLE: u64 = u64::MAX;

const HEAD_BACK: f64 = 0.20;
const HEAD_SPREAD: f64 = 0.08;
const NEAR_ZERO: f64 = 1e-12;

/// `n` cell-centre fractions of a unit domain.
pub fn fractions(n: usize) -> Vec<f64> {
    (0..n).map(|i| (i as f64 + 0.5) / n as f64).collect()
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn add_scaled(a: [f64; 3], d: [f64; 3], s: f64) -> [f64; 3] {
    [a[0] + d[0] * s, a[1] + d[1] * s, a[2] + d[2] * s]
}

fn norm(a: [f64; 3]) -> f64 {
    (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt()
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn unit(a: [f64; 3]) -> Option<[f64; 3]> {
    let n = norm(a);
    (n.is_finite() && n > NEAR_ZERO).then(|| [a[0] / n, a[1] / n, a[2] / n])
}

/// The diagonal of the axis-aligned extent of `points` (0 for none).
pub fn extent_diagonal(points: &[[f64; 3]]) -> f64 {
    let Some(first) = points.first() else {
        return 0.0;
    };
    let (mut lo, mut hi) = (*first, *first);
    for p in points {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    norm(sub(hi, lo))
}

/// One arrow from `base` along `direction`, `length` long; `None` for a zero/non-finite
/// direction (the host's tangent or normal vanished there -- no arrow is drawn).
pub fn arrow(base: [f64; 3], direction: [f64; 3], length: f64) -> Option<[[f64; 3]; ARROW_POINTS]> {
    if !base.iter().all(|c| c.is_finite()) || !length.is_finite() || length <= 0.0 {
        return None;
    }
    let d = unit(direction)?;
    let helper = if d[2].abs() < 0.9 {
        [0.0, 0.0, 1.0]
    } else {
        [1.0, 0.0, 0.0]
    };
    let s1 = unit(cross(d, helper))?;
    let s2 = cross(d, s1);
    let tip = add_scaled(base, d, length);
    let back = add_scaled(tip, d, -HEAD_BACK * length);
    let w = HEAD_SPREAD * length;
    Some([
        base,
        tip,
        add_scaled(back, s1, w),
        tip,
        add_scaled(back, s1, -w),
        tip,
        add_scaled(back, s2, w),
        tip,
        add_scaled(back, s2, -w),
        tip,
    ])
}

/// Arrows for one object: `length_fraction` of the extent of `extent_points`.
/// `Err(ERR_NO_EXTENT)` when the extent is zero.
pub fn arrows(
    points: &[[f64; 3]],
    directions: &[[f64; 3]],
    extent_points: &[[f64; 3]],
    length_fraction: f64,
) -> Result<Vec<Option<[[f64; 3]; ARROW_POINTS]>>, i32> {
    if points.len() != directions.len() || !(length_fraction.is_finite() && length_fraction > 0.0) {
        return Err(ERR_INVALID);
    }
    let diag = extent_diagonal(extent_points);
    if !(diag.is_finite() && diag > NEAR_ZERO) {
        return Err(ERR_NO_EXTENT);
    }
    let length = diag * length_fraction;
    Ok(points
        .iter()
        .zip(directions)
        .map(|(p, d)| arrow(*p, *d, length))
        .collect())
}

/// The sample nearest `cursor`, or `None` when it lies farther than `reach_fraction` of the
/// samples' extent diagonal (a single-point object reaches only exactly).
pub fn nearest_sample(points: &[[f64; 3]], cursor: [f64; 3], reach_fraction: f64) -> Option<usize> {
    if !cursor.iter().all(|c| c.is_finite()) || reach_fraction.is_nan() || reach_fraction < 0.0 {
        return None;
    }
    let reach = reach_fraction * extent_diagonal(points);
    let mut best: Option<(f64, usize)> = None;
    for (i, p) in points.iter().enumerate() {
        let d = norm(sub(*p, cursor));
        if d.is_finite() && best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, i));
        }
    }
    best.and_then(|(d, i)| (d <= reach.max(NEAR_ZERO)).then_some(i))
}

fn rows(flat: &[f64]) -> Vec<[f64; 3]> {
    flat.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect()
}

/// Write `count` cell-centre fractions to `out`.
///
/// # Safety
/// `out` must point to `count` writable `f64` values.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_direction_fractions_v1(
    count: usize,
    out: *mut f64,
) -> i32 {
    if count == 0 || count > MAX_SAMPLES {
        return ERR_INVALID;
    }
    let Some(dst) = (unsafe { checked_slice_mut(out, count) }) else {
        return ERR_INVALID;
    };
    dst.copy_from_slice(&fractions(count));
    OK
}

/// Build `count` arrows. `points`/`directions` hold `3 * count` doubles, `extent` holds
/// `3 * extent_count` doubles (the object's samples, for the size), `out` receives
/// `3 * ARROW_POINTS * count` doubles and `out_valid` one byte per arrow (1 drawn, 0 none).
/// On any error both outputs are untouched.
///
/// # Safety
/// Every pointer must reference the stated number of initialised (inputs) or writable
/// (outputs) values; the outputs must not overlap the inputs or each other.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_direction_arrows_v1(
    points: *const f64,
    directions: *const f64,
    count: usize,
    extent: *const f64,
    extent_count: usize,
    length_fraction: f64,
    out: *mut f64,
    out_valid: *mut u8,
) -> i32 {
    if count == 0 || count > MAX_SAMPLES || extent_count == 0 || extent_count > MAX_SAMPLES {
        return ERR_INVALID;
    }
    let out_len = count * 3 * ARROW_POINTS;
    if !raw_span_is_valid(out.cast_const(), out_len)
        || !raw_span_is_valid(out_valid.cast_const(), count)
    {
        return ERR_INVALID;
    }
    let span = |p: *const u8, bytes: usize| (p as usize, (p as usize).saturating_add(bytes));
    let f = std::mem::size_of::<f64>();
    let spans = [
        span(points.cast(), count * 3 * f),
        span(directions.cast(), count * 3 * f),
        span(extent.cast(), extent_count * 3 * f),
    ];
    let outs = [
        span(out.cast_const().cast(), out_len * f),
        span(out_valid.cast_const(), count),
    ];
    let overlap = |a: (usize, usize), b: (usize, usize)| a.0 < b.1 && b.0 < a.1;
    if outs.iter().any(|o| spans.iter().any(|s| overlap(*o, *s))) || overlap(outs[0], outs[1]) {
        return ERR_INVALID;
    }
    let (Some(p), Some(d), Some(e)) = (
        unsafe { checked_slice(points, count * 3) },
        unsafe { checked_slice(directions, count * 3) },
        unsafe { checked_slice(extent, extent_count * 3) },
    ) else {
        return ERR_INVALID;
    };
    let built = match arrows(&rows(p), &rows(d), &rows(e), length_fraction) {
        Ok(built) => built,
        Err(code) => return code,
    };
    let (Some(dst), Some(valid)) = (unsafe { checked_slice_mut(out, out_len) }, unsafe {
        checked_slice_mut(out_valid, count)
    }) else {
        return ERR_INVALID;
    };
    for (i, a) in built.iter().enumerate() {
        let chunk = &mut dst[i * 3 * ARROW_POINTS..(i + 1) * 3 * ARROW_POINTS];
        match a {
            Some(pts) => {
                for (j, q) in pts.iter().enumerate() {
                    chunk[j * 3..j * 3 + 3].copy_from_slice(q);
                }
                valid[i] = 1;
            }
            None => {
                chunk.fill(0.0);
                valid[i] = 0;
            }
        }
    }
    OK
}

/// The sample of `points` (`3 * count` doubles) nearest `cursor` (3 doubles), written to
/// `out_index`, or [`NO_SAMPLE`] when none is within `reach_fraction` of the extent.
///
/// # Safety
/// `points` must hold `3 * count` doubles, `cursor` 3, `out_index` one writable `u64`.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_direction_hover_v1(
    points: *const f64,
    count: usize,
    cursor: *const f64,
    reach_fraction: f64,
    out_index: *mut u64,
) -> i32 {
    if count == 0
        || count > MAX_SAMPLES
        || !raw_span_is_valid(out_index.cast_const(), 1)
        || out_index.is_null()
    {
        return ERR_INVALID;
    }
    let (Some(p), Some(c)) = (unsafe { checked_slice(points, count * 3) }, unsafe {
        checked_slice(cursor, 3)
    }) else {
        return ERR_INVALID;
    };
    if !(reach_fraction.is_finite() && reach_fraction >= 0.0) {
        return ERR_INVALID;
    }
    let pick = nearest_sample(&rows(p), [c[0], c[1], c[2]], reach_fraction);
    unsafe { *out_index = pick.map_or(NO_SAMPLE, |i| i as u64) };
    OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fractions_are_cell_centres_never_the_ends() {
        assert_eq!(fractions(4), vec![0.125, 0.375, 0.625, 0.875]);
        let mut out = [9.0; 2];
        assert_eq!(
            unsafe { narwhal_pure_core_direction_fractions_v1(2, out.as_mut_ptr()) },
            OK
        );
        assert_eq!(out, [0.25, 0.75]);
        assert_eq!(
            unsafe { narwhal_pure_core_direction_fractions_v1(0, out.as_mut_ptr()) },
            ERR_INVALID
        );
    }

    #[test]
    fn arrow_points_along_the_direction_with_head_at_the_tip() {
        let a = arrow([1.0, 2.0, 3.0], [0.0, 2.0, 0.0], 10.0).unwrap();
        assert_eq!(a[0], [1.0, 2.0, 3.0]);
        assert_eq!(a[1], [1.0, 12.0, 3.0]);
        for k in [3, 5, 7, 9] {
            assert_eq!(a[k], a[1]);
        }
        // Every barb sits behind the tip (toward the base) by 20% of the length.
        for k in [2, 4, 6, 8] {
            assert!((a[k][1] - 10.0).abs() < 1e-12, "{:?}", a[k]);
            let off = ((a[k][0] - 1.0).dpowi(2) + (a[k][2] - 3.0).dpowi(2)).sqrt();
            assert!((off - 0.8).abs() < 1e-12);
        }
        // Reversed direction -> tip on the other side (a flip must show).
        let r = arrow([1.0, 2.0, 3.0], [0.0, -1.0, 0.0], 10.0).unwrap();
        assert_eq!(r[1], [1.0, -8.0, 3.0]);
        assert!(arrow([0.0; 3], [0.0; 3], 1.0).is_none());
        assert!(arrow([0.0; 3], [0.0, 0.0, 1.0], 0.0).is_none());
        // Along +Z the helper switches axis and the head still spreads.
        let z = arrow([0.0; 3], [0.0, 0.0, 1.0], 1.0).unwrap();
        assert!(norm(sub(z[2], z[4])) > 0.1 && norm(sub(z[6], z[8])) > 0.1);
    }

    #[test]
    fn arrows_are_sized_from_the_object_extent() {
        let ext = [[0.0, 0.0, 0.0], [3.0, 4.0, 0.0]];
        let out = arrows(&[[0.0; 3]], &[[1.0, 0.0, 0.0]], &ext, 0.1).unwrap();
        assert_eq!(out[0].unwrap()[1], [0.5, 0.0, 0.0]);
        assert_eq!(
            arrows(&[[0.0; 3]], &[[1.0, 0.0, 0.0]], &[[1.0; 3]], 0.1),
            Err(ERR_NO_EXTENT)
        );
        assert_eq!(arrows(&[[0.0; 3]], &[], &ext, 0.1), Err(ERR_INVALID));
    }

    #[test]
    fn abi_arrows_flags_zero_directions_and_leaves_outputs_on_error() {
        let pts = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0];
        let dirs = [1.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        let ext = [0.0, 0.0, 0.0, 10.0, 0.0, 0.0];
        let mut out = [7.0; 60];
        let mut valid = [5u8; 2];
        let rc = unsafe {
            narwhal_pure_core_direction_arrows_v1(
                pts.as_ptr(),
                dirs.as_ptr(),
                2,
                ext.as_ptr(),
                2,
                0.1,
                out.as_mut_ptr(),
                valid.as_mut_ptr(),
            )
        };
        assert_eq!((rc, valid), (OK, [1, 0]));
        assert_eq!(&out[3..6], &[1.0, 0.0, 0.0]);
        let mut untouched = [7.0; 60];
        let mut v2 = [5u8; 2];
        let rc = unsafe {
            narwhal_pure_core_direction_arrows_v1(
                pts.as_ptr(),
                dirs.as_ptr(),
                2,
                pts.as_ptr(),
                1,
                0.1,
                untouched.as_mut_ptr(),
                v2.as_mut_ptr(),
            )
        };
        assert_eq!((rc, v2[0], untouched[0]), (ERR_NO_EXTENT, 5, 7.0));
        let rc = unsafe {
            narwhal_pure_core_direction_arrows_v1(
                pts.as_ptr(),
                dirs.as_ptr(),
                2,
                ext.as_ptr(),
                2,
                0.1,
                std::ptr::null_mut(),
                v2.as_mut_ptr(),
            )
        };
        assert_eq!(rc, ERR_INVALID);
    }

    #[test]
    fn hover_takes_the_nearest_sample_within_reach() {
        let pts = [[0.0, 0.0, 0.0], [5.0, 0.0, 0.0], [10.0, 0.0, 0.0]];
        assert_eq!(nearest_sample(&pts, [5.5, 0.3, 0.0], 0.1), Some(1));
        assert_eq!(nearest_sample(&pts, [6.0, 5.0, 0.0], 0.1), None);
        let flat: Vec<f64> = pts.iter().flatten().copied().collect();
        let mut idx = 3u64;
        let cur = [9.0, 0.0, 0.0];
        assert_eq!(
            unsafe {
                narwhal_pure_core_direction_hover_v1(flat.as_ptr(), 3, cur.as_ptr(), 0.1, &mut idx)
            },
            OK
        );
        assert_eq!(idx, 2);
        let far = [50.0, 0.0, 0.0];
        assert_eq!(
            unsafe {
                narwhal_pure_core_direction_hover_v1(flat.as_ptr(), 3, far.as_ptr(), 0.1, &mut idx)
            },
            OK
        );
        assert_eq!(idx, NO_SAMPLE);
    }
}
