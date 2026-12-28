//! SPDX-License-Identifier: GPL-3.0-or-later
//!
//! `PointDeviation`: the colour band of each measured distance and the statistics
//! over the distances that are not ignored. The distances themselves come from the
//! exact closest-point queries (`nearest`, geometry_core `nearest_face_v1`).

use crate::{checked_slice, raw_span_is_valid};

pub const OK: i32 = 0;
pub const ERR_INVALID: i32 = -1;

/// Band of a distance no larger than `good`.
pub const BAND_GOOD: u8 = 0;
/// Band of a distance above `good` and no larger than `bad`.
pub const BAND_FAIR: u8 = 1;
/// Band of a distance above `bad`.
pub const BAND_BAD: u8 = 2;
/// Band of a distance above `ignore`: not drawn and not counted.
pub const BAND_IGNORED: u8 = 3;

pub const MAX_DISTANCES: usize = 1_000_000;

/// Statistics of the counted distances. All zero when `count` is zero.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Stats {
    pub count: usize,
    pub min: f64,
    pub max: f64,
    pub mean: f64,
    pub median: f64,
    /// Population standard deviation (divided by `count`).
    pub std_dev: f64,
}

fn valid_limit(v: f64) -> bool {
    v >= 0.0
}

/// One band per distance, and the statistics. `ignore` may be infinite. Refused: a
/// negative or non-finite distance, a negative or NaN limit, too many distances.
pub fn summarize(
    distances: &[f64],
    good: f64,
    bad: f64,
    ignore: f64,
) -> Result<(Vec<u8>, Stats), i32> {
    if distances.len() > MAX_DISTANCES
        || ![good, bad, ignore].into_iter().all(valid_limit)
        || distances.iter().any(|d| !d.is_finite() || *d < 0.0)
    {
        return Err(ERR_INVALID);
    }
    let bands = distances
        .iter()
        .map(|&d| {
            if d > ignore {
                BAND_IGNORED
            } else if d <= good {
                BAND_GOOD
            } else if d <= bad {
                BAND_FAIR
            } else {
                BAND_BAD
            }
        })
        .collect();
    let mut kept: Vec<f64> = distances.iter().copied().filter(|d| *d <= ignore).collect();
    kept.sort_by(f64::total_cmp);
    let n = kept.len();
    if n == 0 {
        return Ok((bands, Stats::default()));
    }
    let mean = kept.iter().sum::<f64>() / n as f64;
    let variance = kept.iter().map(|d| (d - mean) * (d - mean)).sum::<f64>() / n as f64;
    let stats = Stats {
        count: n,
        min: kept[0],
        max: kept[n - 1],
        mean,
        median: 0.5 * (kept[(n - 1) / 2] + kept[n / 2]),
        std_dev: variance.sqrt(),
    };
    Ok((bands, stats))
}

/// [`summarize`] across the C ABI: `out_bands` receives `count` bytes (`BAND_*`) and
/// `out_stats` receives `[counted, min, max, mean, median, std_dev]`. Returns `0`, or
/// `ERR_INVALID` with both outputs untouched.
///
/// # Safety
/// `distances` must point to `count` readable `f64` values, `out_bands` to `count`
/// writable bytes and `out_stats` to six writable `f64` values, none overlapping.
#[cfg_attr(feature = "c-abi", no_mangle)]
pub unsafe extern "C" fn narwhal_pure_core_point_deviation_v1(
    distances: *const f64,
    count: usize,
    good: f64,
    bad: f64,
    ignore: f64,
    out_bands: *mut u8,
    out_stats: *mut f64,
) -> i32 {
    if count > MAX_DISTANCES
        || !raw_span_is_valid(out_stats.cast_const(), 6)
        || (count != 0 && !raw_span_is_valid(out_bands.cast_const(), count))
    {
        return ERR_INVALID;
    }
    let Some(input) = (unsafe { checked_slice(distances, count) }) else {
        return ERR_INVALID;
    };
    let span = |p: usize, bytes: usize| (p, p.saturating_add(bytes));
    let spans = [
        span(distances as usize, count * 8),
        span(out_bands as usize, count),
        span(out_stats as usize, 6 * 8),
    ];
    let overlap = |a: (usize, usize), b: (usize, usize)| a.0 < b.1 && b.0 < a.1;
    if count != 0
        && (overlap(spans[0], spans[1])
            || overlap(spans[0], spans[2])
            || overlap(spans[1], spans[2]))
    {
        return ERR_INVALID;
    }
    match summarize(input, good, bad, ignore) {
        Ok((bands, s)) => {
            let stats = [s.count as f64, s.min, s.max, s.mean, s.median, s.std_dev];
            unsafe {
                if count != 0 {
                    std::ptr::copy_nonoverlapping(bands.as_ptr(), out_bands, count);
                }
                std::ptr::copy_nonoverlapping(stats.as_ptr(), out_stats, 6);
            }
            OK
        }
        Err(code) => code,
    }
}
